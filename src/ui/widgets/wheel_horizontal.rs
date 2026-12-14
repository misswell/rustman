//! Lets a vertical mouse wheel scroll a horizontal strip: iced's
//! horizontal-only scrollable ignores the wheel's vertical delta.

use iced::advanced::widget::{Id, Operation, Tree, operation, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::{Element, Event, Length, Point, Rectangle, Size, Vector, window};

const EDGE_STEP: f32 = 12.0;
const EDGE_DISTANCE: f32 = 8.0;
const SCROLL_INTERVAL: std::time::Duration = std::time::Duration::from_millis(16);

/// A wheel step as horizontal movement: a mostly vertical step turns
/// sideways, a trackpad's horizontal step passes through.
pub fn horizontal_delta(delta: mouse::ScrollDelta) -> mouse::ScrollDelta {
    match delta {
        mouse::ScrollDelta::Lines { x, y } if y.abs() > x.abs() => {
            mouse::ScrollDelta::Lines { x: y, y: 0.0 }
        }
        mouse::ScrollDelta::Pixels { x, y } if y.abs() > x.abs() => {
            mouse::ScrollDelta::Pixels { x: y, y: 0.0 }
        }
        other => other,
    }
}

pub fn wheel_horizontal<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(WheelHorizontal {
        content: content.into(),
        editor_scroll_id: None,
        horizontal_scroll: true,
    })
}

/// Scrolls a single-line editor horizontally, or passes wheel and selection
/// events straight to a wrapped editor. Both modes keep the same widget tree,
/// so changing modes never resets the editor's focus or selection.
pub fn editor_scroller<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    id: Id,
    horizontal_scroll: bool,
) -> Element<'a, M> {
    Element::new(WheelHorizontal {
        content: content.into(),
        editor_scroll_id: Some(id),
        horizontal_scroll,
    })
}

struct WheelHorizontal<'a, M> {
    content: Element<'a, M>,
    editor_scroll_id: Option<Id>,
    horizontal_scroll: bool,
}

struct ScrollState {
    editor_id: Option<Id>,
    horizontal_scroll: bool,
    dragging: bool,
}

impl<M> Widget<M, iced::Theme, iced::Renderer> for WheelHorizontal<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ScrollState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ScrollState {
            editor_id: self.editor_scroll_id.clone(),
            horizontal_scroll: self.horizontal_scroll,
            dragging: false,
        })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<ScrollState>();
        if state.editor_id != self.editor_scroll_id {
            *tree = Tree::new(self as &dyn Widget<M, iced::Theme, iced::Renderer>);
        } else {
            state.horizontal_scroll = self.horizontal_scroll;
            tree.diff_children(std::slice::from_ref(&self.content));
        }
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let mapped;
        let mut cursor = cursor;
        let event = if let Some(id) = &self.editor_scroll_id {
            let bounds = layout.bounds();
            let state = tree.state.downcast_mut::<ScrollState>();
            if !state.horizontal_scroll {
                state.dragging = false;
                event
            } else {
                let mut scroll = |x| {
                    self.content.as_widget_mut().operate(
                        &mut tree.children[0],
                        layout,
                        renderer,
                        &mut operation::scrollable::scroll_by::<()>(
                            id.clone(),
                            operation::scrollable::AbsoluteOffset { x, y: 0.0 },
                        ),
                    );
                };
                match event {
                    Event::Mouse(mouse::Event::WheelScrolled { delta })
                        if cursor.is_over(bounds) =>
                    {
                        let x = match horizontal_delta(*delta) {
                            mouse::ScrollDelta::Lines { x, .. } => x * 60.0,
                            mouse::ScrollDelta::Pixels { x, .. } => x,
                        };
                        scroll(-x);
                        shell.request_redraw();
                        shell.capture_event();
                        return;
                    }
                    Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                        // The bottom of the viewport belongs to the scrollbar,
                        // not text selection.
                        state.dragging = cursor.is_over(Rectangle {
                            height: (bounds.height - EDGE_DISTANCE).max(0.0),
                            ..bounds
                        });
                        event
                    }
                    Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
                    | Event::Window(window::Event::Unfocused) => {
                        state.dragging = false;
                        event
                    }
                    Event::Mouse(mouse::Event::CursorMoved { .. })
                    | Event::Window(window::Event::RedrawRequested(_))
                        if state.dragging
                            && let Some(position) = cursor.position()
                            && let Some(step) = edge_scroll_step(position, bounds) =>
                    {
                        scroll(step);
                        // The editor accepts a selection drag only within its
                        // visible bounds.
                        let position = Point::new(
                            position.x.clamp(bounds.x, bounds.x + bounds.width - 1.0),
                            position.y,
                        );
                        cursor = mouse::Cursor::Available(position);
                        mapped = Event::Mouse(mouse::Event::CursorMoved { position });
                        shell.request_redraw_at(std::time::Instant::now() + SCROLL_INTERVAL);
                        &mapped
                    }
                    _ => event,
                }
            }
        } else {
            match event {
                Event::Mouse(mouse::Event::WheelScrolled { delta })
                    if cursor.is_over(layout.bounds()) =>
                {
                    mapped = Event::Mouse(mouse::Event::WheelScrolled {
                        delta: horizontal_delta(*delta),
                    });
                    &mapped
                }
                other => other,
            }
        };
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

fn edge_scroll_step(position: Point, bounds: Rectangle) -> Option<f32> {
    if bounds.width <= 2.0 * EDGE_DISTANCE
        || !(bounds.y..bounds.y + bounds.height - EDGE_DISTANCE).contains(&position.y)
    {
        return None;
    }
    if position.x < bounds.x + EDGE_DISTANCE {
        Some(-EDGE_STEP)
    } else if position.x > bounds.x + bounds.width - EDGE_DISTANCE {
        Some(EDGE_STEP)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mouse::ScrollDelta;

    #[test]
    fn a_vertical_wheel_scrolls_sideways_and_trackpads_pass_through() {
        assert_eq!(
            horizontal_delta(ScrollDelta::Lines { x: 0.0, y: -1.0 }),
            ScrollDelta::Lines { x: -1.0, y: 0.0 }
        );
        assert_eq!(
            horizontal_delta(ScrollDelta::Pixels { x: 0.0, y: 12.0 }),
            ScrollDelta::Pixels { x: 12.0, y: 0.0 }
        );
        let sideways = ScrollDelta::Pixels { x: 30.0, y: 2.0 };
        assert_eq!(horizontal_delta(sideways), sideways);
    }
}
