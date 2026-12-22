//! Read-only text displays whose contents can be selected and copied.
//!
//! iced has no read-only text widget: a plain `text` cannot be selected, and
//! `text_editor` is an editor. This wrapper keeps the editor's `Content` in
//! state, refreshes it only when the source text actually changes, and drops
//! edit actions in `perform` so typing cannot modify what is shown.

use std::ops::Range;

use iced::advanced::text::highlighter::{Format, Highlighter};
use iced::widget::{text_editor, text_input};
use iced::{Background, Border, Color, Element, Font, Length, Padding};
use iced_core::text::Wrapping;

use crate::ui::components::field;
use crate::ui::theme::{MONO, SPACE_LG, SPACE_MD, Tokens, line as line_metric, line_sm, text_sm};
use crate::ui::widgets::shortcut_guard::{editor_binding, guard_input};

/// One read-only editor buffer. The source is retained so an unchanged page
/// keeps its selection and caret across frames.
pub struct SelectableText {
    content: text_editor::Content,
    source: String,
}

impl Default for SelectableText {
    fn default() -> Self {
        Self {
            content: text_editor::Content::new(),
            source: String::new(),
        }
    }
}

impl SelectableText {
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the text when it changed. Rebuilding always resets selection,
    /// so identical content is left alone.
    pub fn set(&mut self, text: impl Into<String>) {
        let text = text.into();
        if self.source == text {
            return;
        }
        self.source = text;
        self.content = text_editor::Content::with_text(&self.source);
    }

    /// The current text, for the page's Copy action.
    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn content(&self) -> &text_editor::Content {
        &self.content
    }

    /// Apply non-edit actions (selection, scrolling, movement); drop edits so
    /// the view stays read-only.
    pub fn perform(&mut self, action: text_editor::Action) {
        if !action.is_edit() {
            self.content.perform(action);
        }
    }
}

/// What a report's lines mean, so the highlighter can tint them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ReportKind {
    #[default]
    Plain,
    Headers,
    Tests,
    Performance,
}

/// A full-height monospace read-only page.
pub fn view<'a, M: Clone + 'a>(
    text: &'a SelectableText,
    kind: ReportKind,
    on_action: impl Fn(text_editor::Action) -> M + 'a,
    t: &'a Tokens,
) -> Element<'a, M> {
    view_with_height(text, kind, on_action, t, Length::Fill)
}

/// The same editor at a fixed height, for cards that grow with their text.
pub fn view_with_height<'a, M: Clone + 'a>(
    text: &'a SelectableText,
    kind: ReportKind,
    on_action: impl Fn(text_editor::Action) -> M + 'a,
    t: &'a Tokens,
    height: Length,
) -> Element<'a, M> {
    text_editor(text.content())
        .key_binding(editor_binding)
        .on_action(on_action)
        .font(MONO)
        .size(text_sm())
        .line_height(line_metric(line_sm()))
        .height(height)
        .padding(Padding {
            top: SPACE_MD,
            bottom: SPACE_MD,
            left: SPACE_LG,
            right: SPACE_LG,
        })
        .wrapping(Wrapping::WordOrGlyph)
        .style(move |_, _| text_editor::Style {
            background: Background::Color(t.canvas),
            border: Border::default(),
            placeholder: t.text_subtle,
            value: t.text,
            selection: field::selection(t),
        })
        .highlight_with::<Report>(
            ReportColors {
                kind,
                accent: t.accent_text,
                bar: t.status.success,
                empty_bar: Color {
                    a: 0.35,
                    ..t.status.success
                },
                success: t.status.success,
                error: t.status.error,
            },
            |color, _theme| Format {
                color: Some(*color),
                font: None,
            },
        )
        .into()
}

/// Highlights the few marks the reports use to stay readable in monochrome:
/// test pass/fail marks and the performance bars.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ReportColors {
    kind: ReportKind,
    accent: Color,
    bar: Color,
    empty_bar: Color,
    success: Color,
    error: Color,
}

struct Report {
    colors: ReportColors,
}

impl Highlighter for Report {
    type Settings = ReportColors;
    type Highlight = Color;
    type Iterator<'a> = std::vec::IntoIter<(Range<usize>, Color)>;

    fn new(settings: &Self::Settings) -> Self {
        Self { colors: *settings }
    }

    fn update(&mut self, settings: &Self::Settings) {
        self.colors = *settings;
    }

    fn change_line(&mut self, _line: usize) {}

    fn highlight_line(&mut self, line: &str) -> Self::Iterator<'_> {
        let mut out = Vec::new();
        match self.colors.kind {
            ReportKind::Headers => {
                if let Some(colon) = line.find(": ") {
                    out.push((0..colon, self.colors.accent));
                }
            }
            ReportKind::Tests => {
                if let Some(first) = line.chars().next()
                    && matches!(first, '✓' | '✗')
                {
                    out.push((
                        0..first.len_utf8(),
                        if first == '✓' {
                            self.colors.success
                        } else {
                            self.colors.error
                        },
                    ));
                }
            }
            ReportKind::Performance | ReportKind::Plain => {}
        }
        let mut chars = line.char_indices().peekable();
        while let Some((start, ch)) = chars.next() {
            if ch != '█' && ch != '░' {
                continue;
            }
            let fill = ch == '█';
            let mut end = start + ch.len_utf8();
            while let Some(&(next, next_ch)) = chars.peek() {
                if next_ch != ch {
                    break;
                }
                end = next + next_ch.len_utf8();
                chars.next();
            }
            out.push((
                start..end,
                if fill {
                    self.colors.bar
                } else {
                    self.colors.empty_bar
                },
            ));
        }
        out.into_iter()
    }

    fn current_line(&self) -> usize {
        0
    }
}

/// One selectable, non-editable line in a richer card (cookie names, values
/// and metadata). Typing publishes a no-op message and the displayed value
/// stays fixed; selection and Cmd/Ctrl+C work like any text input.
pub fn line<'a, M: Clone + 'a>(
    value: &str,
    font: Font,
    size: f32,
    color: Color,
    t: &'a Tokens,
    noop: M,
) -> Element<'a, M> {
    guard_input(
        text_input("", value)
            .on_input(move |_| noop.clone())
            .font(font)
            .size(size)
            .padding(0)
            .width(Length::Fill)
            .style(move |_, _| text_input::Style {
                background: Background::Color(Color::TRANSPARENT),
                border: Border::default(),
                icon: t.text_muted,
                placeholder: t.text_subtle,
                value: color,
                selection: field::selection(t),
            }),
    )
}
