//! The request title being edited in the meta row under the tab strip.
//!
//! Titles apply per keystroke, like the sidebar rename: every linked tab and
//! the saved request pick up the text at once, so the tree and the strip stay
//! in step while typing.

use iced::widget::text_editor::{Content, Cursor, Position};

use crate::state::sidebar::RenameEdit;

pub const TITLE_EDITOR_ID: &str = "request-title";

/// The original name is kept for Escape to restore; the caret edits (undo)
/// are shared with the sidebar rename state.
#[derive(Debug, Clone)]
pub struct TitleEdit {
    pub tab_id: String,
    pub original: String,
    pub editor: Option<Content>,
    pub undo: Vec<RenameEdit>,
    pub redo: Vec<RenameEdit>,
}

impl TitleEdit {
    pub fn new(tab_id: String, original: String, seed: &str) -> Self {
        // A title is one line, whatever an older session or import left in it.
        let seed = seed.replace("\r\n", " ").replace(['\r', '\n'], " ");
        let mut editor = Content::with_text(&seed);
        editor.move_to(Cursor {
            position: Position {
                line: 0,
                column: seed.len(),
            },
            selection: None,
        });
        Self {
            tab_id,
            original,
            editor: Some(editor),
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }
}
