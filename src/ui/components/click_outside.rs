//! Publishes a message when the pointer presses anywhere outside the
//! wrapped content.
//!
//! iced has no focus/blur callback: clicking away from a `text_input`
//! leaves the app's own state untouched, so an inline editor that commits
//! on click-outside (an inline rename) never learns the click happened.
//! The wrapper answers in an overlay: overlays see events before the
//! widget tree and know both the cursor and the bounds (the outside
//! presses themselves stay unhandled, so the click still does its usual
//! work under it).

use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::{Element, Event, Length, Rectangle, Size, Vector};

/// Wraps `content`; a press outside it publishes `on_outside`.
pub fn click_outside<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    on_outside: M,
) -> Element<'a, M> {
    Element::new(ClickOutside {
        content: content.into(),
        on_outside,
    })
}

struct ClickOutside<'a, M> {
    content: Element<'a, M>,
    on_outside: M,
}

impl<M: Clone> Widget<M, iced::Theme, iced::Renderer> for ClickOutside<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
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
        let inner = self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        );
        let guard = overlay::Element::new(Box::new(OutsideGuard {
            content: layout.bounds() + translation,
            on_outside: self.on_outside.clone(),
        }));
        Some(match inner {
            Some(inner) => overlay::Group::with_children(vec![inner, guard]).overlay(),
            None => guard,
        })
    }
}

/// A window-sized invisible layer: it draws nothing and captures nothing,
/// so the press it reports still reaches the widgets under it.
struct OutsideGuard<M> {
    /// The wrapped content, in window coordinates.
    content: Rectangle,
    on_outside: M,
}

impl<M: Clone> overlay::Overlay<M, iced::Theme, iced::Renderer> for OutsideGuard<M> {
    fn layout(&mut self, _renderer: &iced::Renderer, bounds: Size) -> layout::Node {
        layout::Node::new(bounds)
    }

    fn draw(
        &self,
        _renderer: &mut iced::Renderer,
        _theme: &iced::Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
    ) {
    }

    fn update(
        &mut self,
        event: &Event,
        _layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
    ) {
        if presses_outside(self.content, cursor, event) {
            shell.publish(self.on_outside.clone());
        }
    }

    fn mouse_interaction(
        &self,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        mouse::Interaction::None
    }
}

/// Whether `event` is a press that lands outside `content`.
fn presses_outside(content: Rectangle, cursor: mouse::Cursor, event: &Event) -> bool {
    // Any button, like the popovers: a right press opens a menu, which
    // must not leave an editor open behind it.
    let pressed = matches!(
        event,
        Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Touch(iced::touch::Event::FingerPressed { .. })
    );
    pressed && !cursor.is_over(content)
}

#[cfg(test)]
mod tests {
    use iced::Point;

    use super::*;

    const FIELD: Rectangle = Rectangle {
        x: 20.0,
        y: 40.0,
        width: 200.0,
        height: 24.0,
    };

    fn press() -> Event {
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
    }

    #[test]
    fn presses_inside_the_field_are_not_outside() {
        assert!(!presses_outside(
            FIELD,
            mouse::Cursor::Available(Point::new(120.0, 52.0)),
            &press()
        ));
    }

    #[test]
    fn presses_anywhere_else_are_outside() {
        for at in [
            Point::new(5.0, 52.0),
            Point::new(230.0, 52.0),
            Point::new(120.0, 30.0),
            Point::new(120.0, 80.0),
            Point::new(1_000.0, 700.0),
        ] {
            assert!(
                presses_outside(FIELD, mouse::Cursor::Available(at), &press()),
                "{at:?}"
            );
        }
    }

    #[test]
    fn a_lost_cursor_counts_as_outside() {
        assert!(presses_outside(FIELD, mouse::Cursor::Unavailable, &press()));
    }

    #[test]
    fn only_presses_report() {
        let moves = Event::Mouse(mouse::Event::CursorMoved {
            position: Point::new(1_000.0, 700.0),
        });
        let release = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
        let at = mouse::Cursor::Available(Point::new(1_000.0, 700.0));
        assert!(
            !presses_outside(FIELD, at, &moves),
            "hovering does not commit"
        );
        assert!(!presses_outside(FIELD, at, &release));
        for button in [
            mouse::Button::Left,
            mouse::Button::Right,
            mouse::Button::Middle,
        ] {
            let press = Event::Mouse(mouse::Event::ButtonPressed(button));
            assert!(
                presses_outside(FIELD, at, &press),
                "{button:?} outside the field"
            );
        }
    }
}
