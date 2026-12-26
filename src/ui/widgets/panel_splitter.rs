//! The request/response splitter: an overlay across the whole pane area
//! that takes no layout space. The hairline itself is part of the layout;
//! this grabs presses within `GRAB` px of it, shows the resize cursor,
//! draws an accent line while hovered or dragged, and reports the request
//! pane's new size in px.

use iced::advanced::widget::{self, Tree, Widget};
use iced::advanced::{Clipboard, Layout, Shell, layout, mouse, renderer};
use iced::{Background, Color, Element, Event, Length, Point, Rectangle, Size};

use crate::ui::theme::{HAIRLINE, MIN_PANE, TAB_INDICATOR, Tokens};

/// How far from the hairline, either side, a press still grabs it.
const GRAB: f32 = 3.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Orientation {
    /// Request on the left, response on the right.
    SideBySide,
    /// Request above, response below.
    Stacked,
}

impl Orientation {
    pub fn preferred(side_by_side: bool, width: f32) -> Self {
        if side_by_side && width >= crate::ui::theme::scaled_px(820.0) {
            Self::SideBySide
        } else {
            Self::Stacked
        }
    }

    fn clamp(self, px: f32, total: f32) -> f32 {
        let minimum = match self {
            Self::SideBySide => crate::ui::theme::scaled_px(360.0),
            Self::Stacked => MIN_PANE,
        }
        .min(total / 2.0);
        px.clamp(minimum, total - minimum)
    }

    pub fn extent(self, saved: Option<f32>, total: f32) -> f32 {
        let auto = match self {
            Self::SideBySide => (total * 0.48).min(640.0),
            Self::Stacked => total * 0.42,
        };
        self.clamp(saved.unwrap_or_else(|| auto.round()), total)
    }
}

pub fn panel_splitter<'a, M: Clone + 'a>(
    t: &'a Tokens,
    extent: f32,
    orientation: Orientation,
    on_resize: fn(f32) -> M,
) -> Element<'a, M> {
    Element::new(PanelSplitter {
        tokens: t,
        extent,
        orientation,
        on_resize,
    })
}

struct PanelSplitter<'a, M> {
    tokens: &'a Tokens,
    extent: f32,
    orientation: Orientation,
    on_resize: fn(f32) -> M,
}

#[derive(Default)]
struct State {
    dragging: bool,
    hovered: bool,
}

impl<M> PanelSplitter<'_, M> {
    /// Distance of `point` from the area's origin along the split.
    fn along(&self, area: Rectangle, point: Point) -> f32 {
        match self.orientation {
            Orientation::SideBySide => point.x - area.x,
            Orientation::Stacked => point.y - area.y,
        }
    }

    fn total(&self, area: Rectangle) -> f32 {
        match self.orientation {
            Orientation::SideBySide => area.width,
            Orientation::Stacked => area.height,
        }
    }

    fn near_line(&self, area: Rectangle, cursor: mouse::Cursor) -> bool {
        cursor.position_over(area).is_some_and(|p| {
            let line = self.extent - HAIRLINE;
            (self.along(area, p) - line).abs() <= GRAB
        })
    }

    /// The accent line drawn over the hairline while active.
    fn indicator(&self, area: Rectangle) -> Rectangle {
        let start = self.extent - HAIRLINE - (TAB_INDICATOR - HAIRLINE) / 2.0;
        match self.orientation {
            Orientation::SideBySide => Rectangle {
                x: (area.x + start).round(),
                width: TAB_INDICATOR,
                ..area
            },
            Orientation::Stacked => Rectangle {
                y: (area.y + start).round(),
                height: TAB_INDICATOR,
                ..area
            },
        }
    }
}

impl<M: Clone, Theme, Renderer: renderer::Renderer> Widget<M, Theme, Renderer>
    for PanelSplitter<'_, M>
{
    fn tag(&self) -> widget::tree::Tag {
        widget::tree::Tag::of::<State>()
    }

    fn state(&self) -> widget::tree::State {
        widget::tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::atomic(limits, Length::Fill, Length::Fill)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        if !(state.hovered || state.dragging) {
            return;
        }
        let alpha = if state.dragging { 0.9 } else { 0.6 };
        renderer.fill_quad(
            renderer::Quad {
                bounds: self.indicator(layout.bounds()),
                ..Default::default()
            },
            Background::Color(Color {
                a: alpha,
                ..self.tokens.accent
            }),
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if !(state.dragging || self.near_line(layout.bounds(), cursor)) {
            return mouse::Interaction::None;
        }
        match self.orientation {
            Orientation::SideBySide => mouse::Interaction::ResizingColumn,
            Orientation::Stacked => mouse::Interaction::ResizingRow,
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let area = layout.bounds();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if self.near_line(area, cursor) =>
            {
                state.dragging = true;
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::CursorMoved { position }) if state.dragging => {
                let extent = self
                    .orientation
                    .clamp(self.along(area, *position) + HAIRLINE, self.total(area));
                if (extent - self.extent).abs() >= 1.0 {
                    self.extent = extent;
                    shell.publish((self.on_resize)(extent));
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) if state.dragging => {
                state.dragging = false;
                shell.request_redraw();
            }
            _ => {}
        }
        let hovered = self.near_line(area, cursor);
        if hovered != state.hovered {
            state.hovered = hovered;
            shell.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_workspaces_stack_without_changing_the_preference() {
        use Orientation::*;
        assert_eq!(Orientation::preferred(true, 747.0), Stacked);
        assert_eq!(Orientation::preferred(true, 997.0), SideBySide);
        assert_eq!(Orientation::preferred(false, 1200.0), Stacked);
        assert_eq!(Stacked.extent(None, 500.0), 210.0);
        assert_eq!(SideBySide.extent(None, 1000.0), 480.0);
        assert_eq!(SideBySide.extent(Some(570.0), 1000.0), 570.0);
    }

    #[test]
    fn drag_and_restore_respect_both_minimums() {
        use Orientation::*;
        assert_eq!(SideBySide.extent(Some(50.0), 1000.0), 360.0);
        assert_eq!(SideBySide.extent(Some(900.0), 1000.0), 640.0);
        assert_eq!(Stacked.extent(Some(800.0), 480.0), 320.0);
        assert_eq!(Stacked.extent(Some(400.0), 200.0), 100.0);
    }
}
