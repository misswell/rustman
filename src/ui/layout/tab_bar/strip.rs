//! Keep the preview in the widget tree. Only a press and an actual reorder
//! reach the reducer, so moving a pointer never rebuilds the editors.
use std::collections::HashMap;

use iced::advanced::widget::{Operation, Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::{Alignment, Element, Event, Length, Padding, Rectangle, Size, Vector, window};

use crate::message::{Message, RequestMsg};
use crate::state::tabs::{RequestTabState, TabManager};
use crate::ui::theme::{TAB_STRIP_HEIGHT, Tokens};
use crate::ui::widgets::motion::Motion;

const THRESHOLD: f32 = 4.0;

pub(super) fn view<'a>(
    tabs: &'a TabManager,
    menu: Option<&str>,
    t: &'a Tokens,
) -> Element<'a, Message> {
    Element::new(Strip {
        tabs: &tabs.tabs,
        children: tabs
            .tabs
            .iter()
            .enumerate()
            .map(|(i, tab)| super::tab_view(tab, i == tabs.active, menu, t))
            .collect(),
        active: tabs.active,
        t,
    })
}

struct Strip<'a> {
    tabs: &'a [RequestTabState],
    children: Vec<Element<'a, Message>>,
    active: usize,
    t: &'a Tokens,
}

struct Slot {
    id: String,
    left: f32,
    width: f32,
    x: Motion,
}

struct Drag {
    source: usize,
    target: usize,
    press: f32,
    grab: f32,
    moving: bool,
}

#[derive(Default)]
struct State {
    slots: Vec<Slot>,
    drag: Option<Drag>,
    front: Option<usize>,
    animating: bool,
}

impl State {
    fn dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.moving)
    }

    // Keep each tab's current visual position across insertion, close and drop.
    fn sync(&mut self, tabs: &[RequestTabState], children: &mut Vec<Tree>) {
        let changed = !self
            .slots
            .iter()
            .map(|s| &s.id)
            .eq(tabs.iter().map(|t| &t.id));
        if changed {
            self.drag = None;
            self.front = None;
            let initial = self.slots.is_empty();
            self.animating = !initial;
            // Reuse shaped labels and keep the selected marker on the
            // dragged tab, even as its index changes on release.
            let mut old: HashMap<_, _> = self
                .slots
                .drain(..)
                .zip(children.drain(..))
                .map(|(s, tree)| (s.id, (s.x, tree)))
                .collect();
            let mut left = 0.0;
            for tab in tabs {
                let width = tab.strip_label.width;
                let mut x = if let Some((x, tree)) = old.remove(&tab.id) {
                    children.push(tree);
                    x
                } else if initial {
                    Motion::at(left)
                } else {
                    children.push(Tree::empty());
                    Motion::at(left + 8.0)
                };
                x.towards(left);
                self.slots.push(Slot {
                    id: tab.id.clone(),
                    left,
                    width,
                    x,
                });
                left += width;
            }
        } else {
            // Typing into a URL can change widths on every keystroke. Never
            // start a stream of animations for these ordinary layout changes.
            let mut left = 0.0;
            for (slot, tab) in self.slots.iter_mut().zip(tabs) {
                if left != slot.left {
                    slot.x = Motion::at(left);
                    slot.left = left;
                }
                slot.width = tab.strip_label.width;
                left += slot.width;
            }
        }
    }

    fn press(&mut self, source: usize, x: f32) {
        if let Some(slot) = self.slots.get(source) {
            self.drag = Some(Drag {
                source,
                target: source,
                press: x,
                grab: x - slot.x.value,
                moving: false,
            });
        }
    }

    fn slide(&mut self, x: f32) -> bool {
        let Some(d) = &mut self.drag else {
            return false;
        };
        if !d.moving && (x - d.press).abs() <= THRESHOLD {
            return false;
        }
        let Some(last) = self.slots.last() else {
            return false;
        };
        let end = last.left + last.width;
        let Some(held) = self.slots.get_mut(d.source) else {
            return false;
        };
        let width = held.width;
        let home = held.left;
        let left = (x - d.grab).clamp(0.0, (end - width).max(0.0));
        if d.moving && left == held.x.value {
            return false;
        }
        held.x = Motion::at(left);
        d.moving = true;
        self.front = Some(d.source);
        // Test the leading edge against stationary midpoints. Testing the
        // animated positions would oscillate when tab widths differ.
        let target = if left < home {
            self.slots
                .partition_point(|s| s.left + s.width * 0.5 <= left)
        } else {
            self.slots
                .partition_point(|s| s.left + s.width * 0.5 < left + width)
                .saturating_sub(1)
        };
        if target != d.target {
            // Work only on neighbours crossed since the previous event.
            let range = target.min(d.target)..=target.max(d.target);
            if let Some(crossed) = self.slots.get_mut(range.clone()) {
                for (i, slot) in range.zip(crossed) {
                    if i == d.source {
                        continue;
                    }
                    let shift = if (target..d.source).contains(&i) {
                        width
                    } else if d.source < i && i <= target {
                        -width
                    } else {
                        0.0
                    };
                    slot.x.towards(slot.left + shift);
                }
            }
            d.target = target;
            self.animating = true;
        }
        true
    }

    fn finish(&mut self, commit: bool, shell: &mut Shell<'_, Message>) {
        let Some(d) = self.drag.take().filter(|d| d.moving) else {
            return;
        };
        if commit
            && d.target != d.source
            && let Some(slot) = self.slots.get(d.source)
        {
            shell.publish(Message::Request(RequestMsg::TabDropped {
                id: slot.id.clone(),
                to: d.target,
            }));
        } else {
            self.animating = true;
            for slot in &mut self.slots {
                slot.x.towards(slot.left);
            }
        }
        shell.request_redraw();
    }
}

impl Widget<Message, iced::Theme, iced::Renderer> for Strip<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        let mut state = State::default();
        state.sync(self.tabs, &mut Vec::new());
        tree::State::new(state)
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_mut::<State>();
        state.sync(self.tabs, &mut tree.children);
        if state.drag.as_ref().is_some_and(|d| d.source != self.active) {
            state.drag = None;
            state.animating = true;
            for slot in &mut state.slots {
                slot.x.towards(slot.left);
            }
        }
        if state.slots.get(self.active).is_some_and(|s| s.x.moving()) {
            state.front = Some(self.active);
        }
        tree.diff_children(&self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Fixed(TAB_STRIP_HEIGHT))
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::flex::resolve(
            layout::flex::Axis::Horizontal,
            renderer,
            limits,
            Length::Shrink,
            Length::Fixed(TAB_STRIP_HEIGHT),
            Padding::ZERO,
            0.0,
            Alignment::Center,
            &mut self.children,
            &mut tree.children,
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |op| {
            for ((child, tree), layout) in self
                .children
                .iter_mut()
                .zip(&mut tree.children)
                .zip(layout.children())
            {
                child.as_widget_mut().operate(tree, layout, renderer, op);
            }
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let origin = layout.position().x;
        match event {
            Event::Mouse(mouse::Event::CursorMoved { .. }) if state.drag.is_some() => {
                if let Some(p) = cursor.land().position()
                    && state.slide(p.x - origin)
                {
                    shell.request_redraw();
                }
                if state.dragging() {
                    shell.capture_event();
                    return;
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                state.finish(true, shell)
            }
            Event::Window(window::Event::Unfocused) => state.finish(false, shell),
            Event::Window(window::Event::RedrawRequested(now)) => {
                if state.dragging()
                    && let Some(p) = cursor.land().position()
                {
                    state.slide(p.x - origin);
                }
                if state.animating {
                    state.animating = false;
                    for slot in &mut state.slots {
                        slot.x.frame(*now, shell);
                        state.animating |= slot.x.moving();
                    }
                }
                if !state.dragging()
                    && !state
                        .front
                        .and_then(|i| state.slots.get(i))
                        .is_some_and(|s| s.x.moving())
                {
                    state.front = None;
                }
            }
            _ => {}
        }
        let cursor = if state.dragging() {
            mouse::Cursor::Unavailable
        } else {
            cursor
        };
        for (i, (((child, tree), layout), slot)) in self
            .children
            .iter_mut()
            .zip(&mut tree.children)
            .zip(layout.children())
            .zip(&state.slots)
            .enumerate()
        {
            let adjusted = cursor - Vector::new(slot.x.value - slot.left, 0.0);
            child.as_widget_mut().update(
                tree, event, layout, adjusted, renderer, clipboard, shell, viewport,
            );
            // Give the close button first refusal on presses.
            if matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                    | Event::Touch(iced::touch::Event::FingerPressed { .. })
            ) && adjusted.is_over(layout.bounds())
                && let Some(p) = cursor.position()
            {
                if !shell.is_event_captured() {
                    if matches!(event, Event::Mouse(_)) {
                        state.press(i, p.x - origin);
                    }
                    shell.publish(Message::Request(RequestMsg::TabPressed(i)));
                    shell.capture_event();
                }
                return;
            }
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();
        if state.dragging() {
            return mouse::Interaction::Grabbing;
        }
        self.children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .zip(&state.slots)
            .map(|(((child, tree), layout), slot)| {
                child.as_widget().mouse_interaction(
                    tree,
                    layout,
                    cursor - Vector::new(slot.x.value - slot.left, 0.0),
                    viewport,
                    renderer,
                )
            })
            .max()
            .unwrap_or_default()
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
        use iced::advanced::Renderer as _;
        let state = tree.state.downcast_ref::<State>();
        let cursor = if state.dragging() {
            mouse::Cursor::Unavailable
        } else {
            cursor
        };
        let mut front = None;
        let mut draw =
            |(child, tree, layout, slot): (&Element<'_, Message>, &Tree, Layout<'_>, &Slot),
             is_front: bool| {
                let delta = Vector::new(slot.x.value - slot.left, 0.0);
                let bounds = layout.bounds();
                if !(bounds + delta).intersects(viewport) {
                    return;
                }
                let paint = |renderer: &mut iced::Renderer| {
                    if is_front && state.dragging() {
                        renderer.fill_quad(
                            renderer::Quad {
                                bounds,
                                shadow: iced::Shadow {
                                    color: iced::Color::BLACK.scale_alpha(0.20),
                                    offset: Vector::new(0.0, 1.0),
                                    blur_radius: 5.0,
                                },
                                ..Default::default()
                            },
                            self.t.canvas,
                        );
                    }
                    child.as_widget().draw(
                        tree,
                        renderer,
                        theme,
                        style,
                        layout,
                        cursor - delta,
                        &(*viewport - delta),
                    );
                };
                // Text can be batched above all backgrounds in one layer.
                // Isolate the front tab to keep other labels behind it.
                if is_front {
                    renderer.with_layer(*viewport, |r| r.with_translation(delta, paint));
                } else if delta.x != 0.0 {
                    renderer.with_translation(delta, paint);
                } else {
                    paint(renderer);
                }
            };
        for (i, (((child, tree), layout), slot)) in self
            .children
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .zip(&state.slots)
            .enumerate()
        {
            let item = (child, tree, layout, slot);
            if state.front == Some(i) {
                front = Some(item);
            } else {
                draw(item, false);
            }
        }
        if let Some(item) = front {
            draw(item, true);
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        if tree.state.downcast_ref::<State>().dragging() {
            return None;
        }
        overlay::from_children(
            &mut self.children,
            tree,
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::time::{Duration, Instant};

    fn strip() -> State {
        let mut tabs = [
            RequestTabState::new(),
            RequestTabState::new(),
            RequestTabState::new(),
        ];
        for (tab, width) in tabs.iter_mut().zip([100.0, 180.0, 120.0]) {
            tab.strip_label.width = width;
        }
        let mut state = State::default();
        state.sync(&tabs, &mut Vec::new());
        state
    }

    #[test]
    fn drag_tracks_the_press_before_crossing_and_can_reverse() {
        let mut state = strip();
        state.press(1, 130.0);
        assert!(!state.slide(134.0));
        assert!(state.slide(144.0));
        assert_eq!(state.slots[1].x.value, 114.0);
        assert_eq!(state.drag.as_ref().unwrap().target, 1);
        assert!(state.slide(191.0));
        assert_eq!(state.drag.as_ref().unwrap().target, 2);
        assert!(state.slots[2].x.moving());
        assert!(state.slide(-200.0));
        assert_eq!(state.drag.as_ref().unwrap().target, 0);
        assert_eq!(state.slots[1].x.value, 0.0);
        assert!(state.slide(5000.0));
        assert_eq!(state.slots[1].x.value, 220.0);
        assert_eq!(state.drag.as_ref().unwrap().target, 2);
        assert!(!state.slide(5001.0));
    }

    #[test]
    fn cancelled_drag_returns_every_slot_and_stops_redrawing() {
        let mut state = strip();
        state.press(0, 50.0);
        state.slide(300.0);
        let mut messages = Vec::new();
        state.finish(false, &mut Shell::new(&mut messages));
        assert!(!state.dragging());
        let mut shell = Shell::new(&mut messages);
        for slot in &mut state.slots {
            slot.x
                .frame(Instant::now() + Duration::from_secs(1), &mut shell);
            assert_eq!(slot.x.value, slot.left);
        }
        assert_eq!(shell.redraw_request(), window::RedrawRequest::Wait);
        assert!(shell.is_empty());
    }
}
