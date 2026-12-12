//! Small text helpers shared by the app, the CLI and the formats.

use quick_xml::escape::escape;
use quick_xml::events::Event;
use quick_xml::{Reader, Writer};

/// The longest prefix of `text` that fits in `max_bytes` and ends on a char
/// boundary. Slicing a `str` mid-character panics, and release builds abort
/// on panic, so every byte-budget cut goes through this.
pub fn head_capped(text: &str, max_bytes: usize) -> &str {
    let mut end = max_bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Whether `text` parses as a JSON object or array: the shape of a JSON body.
pub fn is_json_document(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with(['{', '['])
        && serde_json::from_str::<serde::de::IgnoredAny>(trimmed).is_ok()
}

/// `text` re-indented as JSON, or `None` when it isn't JSON.
pub fn pretty_json(text: &str, use_tabs: bool) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(text).ok()?;
    Some(pretty_value(&value, use_tabs))
}

/// `value` printed one member per line, indented by two spaces or a tab.
pub fn pretty_value(value: &serde_json::Value, use_tabs: bool) -> String {
    if !use_tabs {
        return serde_json::to_string_pretty(value).expect("a JSON value always serializes");
    }
    let mut buf = Vec::new();
    let formatter = serde_json::ser::PrettyFormatter::with_indent(b"\t");
    serde::Serialize::serialize(
        value,
        &mut serde_json::Serializer::with_formatter(&mut buf, formatter),
    )
    .expect("a JSON value always serializes");
    String::from_utf8(buf).expect("serde_json writes UTF-8")
}

/// `text` re-indented as XML, or `None` when it is not well-formed.
///
/// Element-only content is laid out one child per line. Mixed content stays
/// inline at the text level, because inserting whitespace there changes what
/// applications receive.
pub fn pretty_xml(text: &str, use_tabs: bool) -> Option<String> {
    let roots = parse_xml(text)?;
    let mut lines = Vec::new();
    for node in roots {
        let rendered = render_xml_node(&node, 0, use_tabs, 0)?;
        if !rendered.trim().is_empty() {
            lines.push(rendered);
        }
    }
    let formatted = lines.join("\n");
    (!formatted.is_empty()).then_some(formatted)
}

const MAX_XML_FORMAT_DEPTH: usize = 128;

enum XmlNode {
    Element(XmlElement),
    Text(String),
    Entity(String),
    Markup(String),
    CData(String),
}

struct XmlElement {
    name: Vec<u8>,
    start: String,
    end: String,
    children: Vec<XmlNode>,
}

fn parse_xml(text: &str) -> Option<Vec<XmlNode>> {
    let mut reader = Reader::from_str(text);
    let mut roots = Vec::new();
    let mut stack: Vec<XmlElement> = Vec::new();
    loop {
        match reader.read_event().ok()? {
            Event::Start(start) => {
                if stack.len() >= MAX_XML_FORMAT_DEPTH {
                    return None;
                }
                let name = start.name().as_ref().to_vec();
                stack.push(XmlElement {
                    name,
                    start: serialize_event(Event::Start(start))?,
                    end: String::new(),
                    children: Vec::new(),
                });
            }
            Event::End(end) => {
                let element = stack.pop()?;
                if element.name != end.name().as_ref() {
                    return None;
                }
                let node = XmlNode::Element(XmlElement {
                    end: serialize_event(Event::End(end))?,
                    ..element
                });
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::Empty(element) => {
                let node = XmlNode::Element(XmlElement {
                    name: element.name().as_ref().to_vec(),
                    start: serialize_event(Event::Empty(element))?,
                    end: String::new(),
                    children: Vec::new(),
                });
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::Text(text) => {
                let node = XmlNode::Text(text.xml_content().ok()?.into_owned());
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::CData(data) => {
                let node = XmlNode::CData(serialize_event(Event::CData(data))?);
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::GeneralRef(entity) => {
                let name = entity.decode().ok()?;
                let node = XmlNode::Entity(format!("&{name};"));
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::Comment(comment) => {
                let node = XmlNode::Markup(serialize_event(Event::Comment(comment))?);
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::Decl(declaration) => {
                let node = XmlNode::Markup(serialize_event(Event::Decl(declaration))?);
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::PI(instruction) => {
                let node = XmlNode::Markup(serialize_event(Event::PI(instruction))?);
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::DocType(doctype) => {
                let node = XmlNode::Markup(serialize_event(Event::DocType(doctype))?);
                append_xml_node(&mut stack, &mut roots, node);
            }
            Event::Eof => break,
        }
    }
    if !stack.is_empty() {
        return None;
    }
    (!roots.is_empty()).then_some(roots)
}

fn serialize_event(event: Event<'_>) -> Option<String> {
    let mut writer = Writer::new(Vec::new());
    writer.write_event(event).ok()?;
    String::from_utf8(writer.into_inner()).ok()
}

fn append_xml_node(stack: &mut [XmlElement], roots: &mut Vec<XmlNode>, node: XmlNode) {
    if let Some(parent) = stack.last_mut() {
        parent.children.push(node);
    } else {
        roots.push(node);
    }
}

fn render_xml_node(
    node: &XmlNode,
    depth: usize,
    use_tabs: bool,
    render_depth: usize,
) -> Option<String> {
    if render_depth > MAX_XML_FORMAT_DEPTH {
        return None;
    }
    match node {
        XmlNode::Text(text) => Some(escape(text).into_owned()),
        XmlNode::Entity(entity) | XmlNode::Markup(entity) | XmlNode::CData(entity) => {
            Some(entity.clone())
        }
        XmlNode::Element(element) => render_xml_element(element, depth, use_tabs, render_depth),
    }
}

fn render_xml_element(
    element: &XmlElement,
    depth: usize,
    use_tabs: bool,
    render_depth: usize,
) -> Option<String> {
    let mut out = element.start.clone();
    if element.children.is_empty() {
        out.push_str(&element.end);
        return Some(out);
    }

    let inline = element.children.iter().any(|child| match child {
        XmlNode::Text(text) => !text.trim().is_empty(),
        XmlNode::Entity(_) | XmlNode::CData(_) => true,
        XmlNode::Element(_) | XmlNode::Markup(_) => false,
    });
    if inline || !element.end.is_empty() && element.children.iter().all(is_xml_whitespace) {
        for child in &element.children {
            out.push_str(&render_xml_node(child, depth, use_tabs, render_depth + 1)?);
        }
    } else {
        for child in &element.children {
            if is_xml_whitespace(child) {
                continue;
            }
            out.push('\n');
            out.push_str(&xml_indent(depth + 1, use_tabs));
            out.push_str(&render_xml_node(
                child,
                depth + 1,
                use_tabs,
                render_depth + 1,
            )?);
        }
        if !element.end.is_empty() {
            out.push('\n');
            out.push_str(&xml_indent(depth, use_tabs));
        }
    }
    out.push_str(&element.end);
    Some(out)
}

fn is_xml_whitespace(node: &XmlNode) -> bool {
    matches!(node, XmlNode::Text(text) if text.trim().is_empty())
}

fn xml_indent(depth: usize, use_tabs: bool) -> String {
    if use_tabs {
        "\t".repeat(depth)
    } else {
        "  ".repeat(depth)
    }
}

/// A byte count for display: `512 B`, `1.5 KB`, `5.0 MB`.
pub fn human_size(bytes: usize) -> String {
    const KB: usize = 1024;
    const MB: usize = 1024 * KB;
    if bytes < KB {
        format!("{bytes} B")
    } else if bytes < MB {
        format!("{:.1} KB", bytes as f64 / KB as f64)
    } else {
        format!("{:.1} MB", bytes as f64 / MB as f64)
    }
}

/// The first `shown` of `items` joined with `; `, then how many are left
/// out: `a; b; c; and 2 more`.
pub fn listed(items: &[String], shown: usize) -> String {
    let mut out = items
        .iter()
        .take(shown)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("; ");
    if items.len() > shown {
        out.push_str(&format!("; and {} more", items.len() - shown));
    }
    out
}

/// Whether Windows reserves `stem` for a device (`con`, `nul`, `com1`, …), in
/// which case no file can be named `stem` or `stem.<anything>`.
pub fn is_windows_device_name(stem: &str) -> bool {
    let lower = stem.to_ascii_lowercase();
    matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(
            lower.as_bytes(),
            [b'c', b'o', b'm', d] | [b'l', b'p', b't', d] if d.is_ascii_digit()
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_documents_are_objects_or_arrays_that_parse() {
        assert!(is_json_document(" {\"a\": [1, 2]}"));
        assert!(is_json_document("[]"));
        assert!(!is_json_document("{oops"));
        assert!(!is_json_document("\"just a string\""));
        assert!(!is_json_document("42"));
    }

    #[test]
    fn json_is_re_indented_with_spaces_or_tabs() {
        assert_eq!(
            pretty_json("{\"a\":[1]}", false).unwrap(),
            "{\n  \"a\": [\n    1\n  ]\n}"
        );
        assert_eq!(pretty_json("{\"a\":1}", true).unwrap(), "{\n\t\"a\": 1\n}");
        assert_eq!(pretty_json("not json", false), None);
    }

    #[test]
    fn xml_is_re_indented_without_changing_mixed_content() {
        assert_eq!(
            pretty_xml("<root><a>1</a><b><c/></b></root>", false).unwrap(),
            "<root>\n  <a>1</a>\n  <b>\n    <c/>\n  </b>\n</root>"
        );
        assert_eq!(
            pretty_xml("<p>Hello <b>world</b>!</p>", false).unwrap(),
            "<p>Hello <b>world</b>!</p>"
        );
        assert_eq!(
            pretty_xml("<root>\n<a/>\n<b>&amp;</b>\n</root>", true).unwrap(),
            "<root>\n\t<a/>\n\t<b>&amp;</b>\n</root>"
        );
    }

    #[test]
    fn malformed_and_deeply_nested_xml_are_not_reformatted() {
        assert_eq!(pretty_xml("<root><a></root>", false), None);
        let deep = format!("{}{}", "<a>".repeat(129), "</a>".repeat(129));
        assert_eq!(pretty_xml(&deep, false), None);
    }

    #[test]
    fn xml_declarations_attributes_entities_and_cdata_survive_formatting() {
        assert_eq!(
            pretty_xml(
                r#"<?xml version="1.0"?><root id="a&amp;b"><note>5 &lt; 6</note><raw><![CDATA[x < y]]></raw></root>"#,
                false,
            )
            .unwrap(),
            "<?xml version=\"1.0\"?>\n<root id=\"a&amp;b\">\n  <note>5 &lt; 6</note>\n  <raw><![CDATA[x < y]]></raw>\n</root>"
        );
    }

    #[test]
    fn human_size_picks_the_unit() {
        assert_eq!(human_size(0), "0 B");
        assert_eq!(human_size(1023), "1023 B");
        assert_eq!(human_size(1536), "1.5 KB");
        assert_eq!(human_size(5_242_880), "5.0 MB");
    }

    #[test]
    fn a_list_names_the_first_few_and_counts_the_rest() {
        let items: Vec<String> = (1..=5).map(|i| format!("w{i}")).collect();
        assert_eq!(listed(&items[..1], 3), "w1");
        assert_eq!(listed(&items[..3], 3), "w1; w2; w3");
        assert_eq!(listed(&items, 3), "w1; w2; w3; and 2 more");
    }

    #[test]
    fn windows_device_names_are_recognised_in_any_case() {
        for name in ["con", "CON", "Nul", "aux", "prn", "com1", "LPT9"] {
            assert!(is_windows_device_name(name), "{name}");
        }
        for name in ["console", "com", "com10", "lpt", "nul1", "api"] {
            assert!(!is_windows_device_name(name), "{name}");
        }
    }
}
