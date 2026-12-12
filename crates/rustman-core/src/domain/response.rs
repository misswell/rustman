use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// What came back for a sent request, or why nothing did.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct HttpResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: HashMap<String, String>,
    pub body: String,
    /// Decoded bytes read.
    pub body_size: usize,
    /// Body bytes read off the wire, before `Content-Encoding` was decoded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wire_size: Option<u64>,
    /// The body was too large to keep whole; `body` holds only a prefix.
    pub body_stored: bool,
    #[serde(default)]
    pub is_binary: bool,
    /// Raw bytes of a binary body, for the live response's preview only.
    /// Never persisted, so history and collections don't fill with blobs.
    #[serde(skip)]
    pub binary_data: Option<Vec<u8>>,
    pub duration_ms: u64,
    pub error: Option<String>,
    /// The redirects followed to get here, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub redirects: Vec<Redirect>,
}

/// A redirect that was followed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Redirect {
    pub status: u16,
    /// Where it led.
    pub to: String,
}

/// The rich preview a binary response's content type calls for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryPreviewKind {
    Spreadsheet,
    /// A binary type with no richer preview than "Binary response".
    Other,
}

impl HttpResponse {
    fn content_type(&self) -> &str {
        self.headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
            .map(|(_, value)| value.as_str())
            .unwrap_or_default()
    }

    /// Which preview `binary_data` should be rendered with, from Content-Type.
    pub fn binary_preview_kind(&self) -> BinaryPreviewKind {
        let content_type = self.content_type().to_ascii_lowercase();

        if content_type.contains("spreadsheet")
            || content_type.contains("ms-excel")
            || content_type.contains("opendocument.spreadsheet")
        {
            BinaryPreviewKind::Spreadsheet
        } else {
            BinaryPreviewKind::Other
        }
    }

    /// Whether the Content-Type is HTML.
    pub fn is_html(&self) -> bool {
        self.content_type()
            .to_ascii_lowercase()
            .contains("text/html")
    }

    /// Whether the Content-Type is XML, including SOAP, Atom and XHTML.
    pub fn is_xml(&self) -> bool {
        self.content_type().to_ascii_lowercase().contains("xml")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with_content_type(value: &str) -> HttpResponse {
        HttpResponse {
            headers: HashMap::from([("Content-Type".to_owned(), value.to_owned())]),
            ..HttpResponse::default()
        }
    }

    #[test]
    fn content_type_checks_are_case_insensitive_and_distinguish_xml_types() {
        let xml = with_content_type("Application/SOAP+XML; charset=utf-8");
        assert!(xml.is_xml());
        assert!(!xml.is_html());

        let xhtml = with_content_type("application/xhtml+xml");
        assert!(xhtml.is_xml());
        assert!(!xhtml.is_html());

        let html = with_content_type("Text/HTML; charset=utf-8");
        assert!(html.is_html());
        assert!(!html.is_xml());
    }
}
