//! Read-only, selectable text buffers for the response tabs and previews.

use crate::message::ResponsePage;
use crate::ui::components::selectable_text::SelectableText;

/// Every selectable response page, kept in the tab so selection survives
/// redraws until the underlying text changes.
pub struct ResponseTexts {
    pub headers: SelectableText,
    pub request: SelectableText,
    pub cookies: SelectableText,
    pub tests: SelectableText,
    pub performance: SelectableText,
    pub failure: SelectableText,
    pub html: SelectableText,
    pub spreadsheet: SelectableText,
}

impl Default for ResponseTexts {
    fn default() -> Self {
        Self {
            headers: SelectableText::new(),
            request: SelectableText::new(),
            cookies: SelectableText::new(),
            tests: SelectableText::new(),
            performance: SelectableText::new(),
            failure: SelectableText::new(),
            html: SelectableText::new(),
            spreadsheet: SelectableText::new(),
        }
    }
}

impl ResponseTexts {
    pub fn page_mut(&mut self, page: ResponsePage) -> Option<&mut SelectableText> {
        Some(match page {
            ResponsePage::Request => &mut self.request,
            ResponsePage::Headers => &mut self.headers,
            ResponsePage::Tests => &mut self.tests,
            ResponsePage::Performance => &mut self.performance,
            ResponsePage::Failure => &mut self.failure,
            ResponsePage::Html => &mut self.html,
            ResponsePage::Spreadsheet => &mut self.spreadsheet,
        })
    }
}
