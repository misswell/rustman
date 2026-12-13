//! Publishes when the text editor it wraps gains or loses focus.
//!
//! The URL bar grows into a wrapped textarea while it is being edited and
//! collapses back to one line afterwards. iced keeps that focus in the text
//! editor's own tree state, where a view cannot see it, so this wrapper reads
//! it on every event and reports each change as a message.

use iced::advanced::text::highlighter::PlainText;
use iced::advanced::widget::{Tree, tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::widget::text_editor;
use iced::{Element, Event, Length, Rectangle, Size, Vector};

/// The focus this wrapper last saw, so a message is published only when it
/// actually changes.
#[derive(Debug, Default)]
struct Watched {
    focused: Option<bool>,
}

pub struct FocusWatch<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
    /// Sent when the editor takes the focus.
    on_focus: Message,
    /// Sent when it gives it up.
    on_blur: Message,
}

pub fn focus_watch<'a, Message, Theme, Renderer>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    on_focus: Message,
    on_blur: Message,
) -> FocusWatch<'a, Message, Theme, Renderer>
where
    Renderer: iced::advanced::Renderer,
{
    FocusWatch {
        content: content.into(),
        on_focus,
        on_blur,
    }
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for FocusWatch<'_, Message, Theme, Renderer>
where
    Message: Clone,
    Renderer: renderer::Renderer,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Watched>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Watched::default())
    }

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
        renderer: &Renderer,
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
        renderer: &Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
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
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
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

        // The editor takes and gives up the focus while handling this same
        // event, so reading it afterwards is what reports the click that
        // started the edit.
        // This wrapper only ever holds the URL bar's text editor, whose state
        // this is; the child outlives neither the tab nor the diff.
        let focused = tree.children.first().map(|child| {
            child
                .state
                .downcast_ref::<text_editor::State<PlainText>>()
                .is_focused()
        });
        let watched = tree.state.downcast_mut::<Watched>();
        if let Some(focused) = focused
            && watched.focused != Some(focused)
        {
            watched.focused = Some(focused);
            shell.publish(if focused {
                self.on_focus.clone()
            } else {
                self.on_blur.clone()
            });
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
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
        renderer: &mut Renderer,
        theme: &Theme,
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
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message, Theme, Renderer> From<FocusWatch<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Message: 'a + Clone,
    Theme: 'a,
    Renderer: 'a + renderer::Renderer,
{
    fn from(watch: FocusWatch<'a, Message, Theme, Renderer>) -> Self {
        Self::new(watch)
    }
}
