//! Keeps shortcut chords from typing their letter into a focused input.
//!
//! iced's `text_input` has no key-binding hook and inserts the event's text
//! without checking command/control modifiers. `text_editor` behaves the same
//! way through `Binding::from_key_press`, unless a custom key binding stops
//! the fallback. So a Ctrl/Cmd+S, +W, +P… chord that reaches a field types its
//! letter instead of doing nothing (or running the shortcut).
//!
//! `guard_input` wraps a plain `text_input` and drops those character chords
//! before the field sees them; `editor_binding` and `guard_editor_binding`
//! do the same for `text_editor` key bindings. Copy, cut, paste, select-all
//! and AltGr/Option text keep working.

use iced::advanced::widget::{Operation, Tree};
use iced::advanced::{Clipboard, Layout, Shell, Widget, layout, mouse, overlay, renderer};
use iced::keyboard::key::Physical;
use iced::widget::text_editor;
use iced::{Element, Event, Length, Rectangle, Size, Vector, keyboard};

/// A command/control chord, excluding Option/AltGr so special-character
/// input on macOS and international layouts still types.
pub fn command_chord(modifiers: keyboard::Modifiers) -> bool {
    (modifiers.command() || modifiers.control() || modifiers.logo()) && !modifiers.alt()
}

/// True when a key press is a shortcut chord that would otherwise insert the
/// event's printable text into a plain text input.
pub fn shortcut_text_chord(
    key: &keyboard::Key,
    physical: Physical,
    modifiers: keyboard::Modifiers,
    text: Option<&str>,
) -> bool {
    if !command_chord(modifiers) {
        return false;
    }
    let Some(text) = text else {
        return false;
    };
    if !text.chars().any(|c| !c.is_control()) {
        return false;
    }
    // Copy/cut/paste/select-all are handled by the input itself before it
    // falls through to inserting the event text.
    let editing_chord = modifiers.command()
        && matches!(
            key.to_latin(physical).map(|c| c.to_ascii_lowercase()),
            Some('c' | 'x' | 'v' | 'a')
        );
    !editing_chord
}

/// Default key binding for an iced `text_editor`: keeps its usual bindings,
/// but a command chord never falls through to `Insert`.
pub fn editor_binding<Message>(
    key: text_editor::KeyPress,
) -> Option<text_editor::Binding<Message>> {
    let chord = command_chord(key.modifiers);
    guard_editor_binding(chord, text_editor::Binding::from_key_press(key))
}

/// Guards a binding already built from `key` (for editors with their own
/// history or dialog bindings). Pass `command_chord(key.modifiers)` captured
/// before moving `key`.
pub fn guard_editor_binding<Message>(
    chord: bool,
    binding: Option<text_editor::Binding<Message>>,
) -> Option<text_editor::Binding<Message>> {
    match binding {
        Some(text_editor::Binding::Insert(_)) if chord => None,
        binding => binding,
    }
}

pub struct InputGuard<'a, Message, Theme, Renderer> {
    content: Element<'a, Message, Theme, Renderer>,
}

/// Wraps a plain text input so shortcut chords never type into it.
pub fn guard_input<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    InputGuard {
        content: content.into(),
    }
    .into()
}

impl<Message, Theme, Renderer> Widget<Message, Theme, Renderer>
    for InputGuard<'_, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer,
{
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
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Keyboard(keyboard::Event::KeyPressed {
            key,
            physical_key,
            modifiers,
            text,
            ..
        }) = event
            && !shell.is_event_captured()
            && shortcut_text_chord(key, *physical_key, *modifiers, text.as_deref())
        {
            // Leave the shell uncaptured so app-level listeners (KeyGuard's
            // shortcuts, global keys) can still act on the chord; only the
            // field's insertion is skipped. TypingScope captures it instead
            // while a sidebar field is focused.
            return;
        }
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

impl<'a, Message: 'a, Theme: 'a, Renderer: 'a> From<InputGuard<'a, Message, Theme, Renderer>>
    for Element<'a, Message, Theme, Renderer>
where
    Renderer: renderer::Renderer + 'a,
{
    fn from(guard: InputGuard<'a, Message, Theme, Renderer>) -> Self {
        Element::new(guard)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use iced::keyboard::{Key, Modifiers, key};

    fn press_key(
        letter: &str,
        code: key::Code,
        modifiers: Modifiers,
        text: Option<&str>,
    ) -> text_editor::KeyPress {
        text_editor::KeyPress {
            key: Key::Character(letter.into()),
            modified_key: Key::Character(letter.into()),
            physical_key: key::Physical::Code(code),
            modifiers,
            text: text.map(Into::into),
            status: text_editor::Status::Focused { is_hovered: false },
        }
    }

    #[test]
    fn shortcut_chords_with_text_are_suppressed() {
        for (letter, code) in [
            ("s", key::Code::KeyS),
            ("w", key::Code::KeyW),
            ("p", key::Code::KeyP),
            ("z", key::Code::KeyZ),
            ("b", key::Code::KeyB),
        ] {
            let key = Key::Character(letter.into());
            let physical = key::Physical::Code(code);
            assert!(
                shortcut_text_chord(&key, physical, Modifiers::CTRL, Some(letter)),
                "ctrl+{letter}"
            );
            assert!(
                shortcut_text_chord(&key, physical, Modifiers::LOGO, Some(letter)),
                "cmd+{letter}"
            );
        }
        assert!(command_chord(Modifiers::CTRL | Modifiers::SHIFT));
    }

    #[test]
    fn plain_text_alt_gr_and_editing_chords_pass() {
        let s = Key::Character("s".into());
        let physical = key::Physical::Code(key::Code::KeyS);
        assert!(!shortcut_text_chord(
            &s,
            physical,
            Modifiers::empty(),
            Some("s")
        ));
        assert!(!shortcut_text_chord(
            &s,
            physical,
            Modifiers::CTRL | Modifiers::ALT,
            Some("ß")
        ));
        assert!(!shortcut_text_chord(
            &s,
            physical,
            Modifiers::ALT,
            Some("ß")
        ));
        for (letter, code) in [
            ("c", key::Code::KeyC),
            ("x", key::Code::KeyX),
            ("v", key::Code::KeyV),
            ("a", key::Code::KeyA),
        ] {
            let key = Key::Character(letter.into());
            let chord = if cfg!(target_os = "macos") {
                Modifiers::LOGO
            } else {
                Modifiers::CTRL
            };
            assert!(
                !shortcut_text_chord(&key, key::Physical::Code(code), chord, Some(letter)),
                "command+{letter} is the input's own binding"
            );
        }
        let arrow = Key::Named(key::Named::ArrowLeft);
        assert!(!shortcut_text_chord(
            &arrow,
            key::Physical::Code(key::Code::ArrowLeft),
            Modifiers::LOGO,
            None
        ));
    }

    #[test]
    fn editor_bindings_never_insert_shortcut_letters() {
        let ctrl_s = press_key("s", key::Code::KeyS, Modifiers::CTRL, Some("s"));
        assert!(editor_binding::<()>(ctrl_s).is_none());
        let cmd_w = press_key("w", key::Code::KeyW, Modifiers::LOGO, Some("w"));
        assert!(editor_binding::<()>(cmd_w).is_none());
        let plain_s = press_key("s", key::Code::KeyS, Modifiers::empty(), Some("s"));
        assert!(matches!(
            editor_binding::<()>(plain_s),
            Some(text_editor::Binding::Insert('s'))
        ));
        let command = if cfg!(target_os = "macos") {
            Modifiers::LOGO
        } else {
            Modifiers::CTRL
        };
        let paste = press_key("v", key::Code::KeyV, command, Some("v"));
        assert!(matches!(
            editor_binding::<()>(paste),
            Some(text_editor::Binding::Paste)
        ));
        let alt_text = press_key("z", key::Code::KeyZ, Modifiers::ALT, Some("Ω"));
        assert!(matches!(
            editor_binding::<()>(alt_text),
            Some(text_editor::Binding::Insert('Ω'))
        ));
    }

    #[derive(Debug, Clone, PartialEq)]
    enum Msg {
        Typed(String),
    }

    fn typed_on_shortcut(modifiers: Modifiers, letter: &str, code: key::Code) -> Vec<Msg> {
        use iced::advanced::renderer::Headless;
        use iced::advanced::widget::{operation, operation::focusable};
        use iced::keyboard::Location;
        use iced::{Pixels, mouse};
        use iced_runtime::user_interface::{Cache, UserInterface};

        let id = iced::widget::Id::new("shortcut-guard-input");
        let value = String::new();
        let input = guard_input(
            iced::widget::text_input("", &value)
                .id(id.clone())
                .on_input(Msg::Typed),
        );
        let mut renderer = iced::futures::executor::block_on(<iced::Renderer as Headless>::new(
            iced::Font::DEFAULT,
            Pixels(16.0),
            Some("tiny-skia"),
        ))
        .expect("software renderer");
        let mut ui = UserInterface::build(
            input,
            iced::Size::new(240.0, 32.0),
            Cache::default(),
            &mut renderer,
        );
        ui.operate(&renderer, &mut focusable::focus(id.into()));
        let mut probe = focusable::is_focused(iced::widget::Id::new("shortcut-guard-input"));
        ui.operate(&renderer, &mut operation::black_box(&mut probe));
        assert!(matches!(probe.finish(), operation::Outcome::Some(true)));
        let event = Event::Keyboard(iced::keyboard::Event::KeyPressed {
            key: Key::Character(letter.into()),
            modified_key: Key::Character(letter.into()),
            physical_key: key::Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: Some(letter.into()),
            repeat: false,
        });
        let mut messages = Vec::new();
        let _ = ui.update(
            &[event],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut iced::advanced::clipboard::Null,
            &mut messages,
        );
        messages
    }

    #[test]
    fn a_plain_input_does_not_type_shortcut_chords() {
        assert_eq!(
            typed_on_shortcut(Modifiers::empty(), "s", key::Code::KeyS),
            vec![Msg::Typed("s".to_owned())]
        );
        for (modifiers, letter, code) in [
            (Modifiers::CTRL, "s", key::Code::KeyS),
            (Modifiers::LOGO, "s", key::Code::KeyS),
            (Modifiers::CTRL, "p", key::Code::KeyP),
            (Modifiers::LOGO, "w", key::Code::KeyW),
            (Modifiers::CTRL, "z", key::Code::KeyZ),
        ] {
            assert!(
                typed_on_shortcut(modifiers, letter, code).is_empty(),
                "{modifiers:?}+{letter} must not type"
            );
        }
    }
}
