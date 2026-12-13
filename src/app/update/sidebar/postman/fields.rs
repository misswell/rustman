use iced::widget::text_editor::Content;
use rustman_formats::import::postman;
use serde_json::Value;

use crate::state::postman::{Draft, Field, Template};
use crate::ui::theme::Tokens;

// Bound the work sent through iced's text layout. An oversized section
// remains untouched and doesn't prevent editing its siblings.
pub(super) const LIMIT: usize = 256 * 1024;

fn display(field: Field, raw: Option<&Value>) -> Option<String> {
    if field.plain() {
        let s = raw
            .and_then(|v| v.as_str().or_else(|| v.get("content")?.as_str()))
            .unwrap_or_default();
        return (s.len() <= LIMIT).then(|| s.to_owned());
    }
    let Some(raw) = raw else {
        return Some(if field == Field::Auth {
            String::new()
        } else {
            "[]".to_owned()
        });
    };
    let mut buf = vec![0; LIMIT];
    let mut writer = std::io::Cursor::new(buf.as_mut_slice());
    serde_json::to_writer_pretty(&mut writer, raw).ok()?;
    let len = usize::try_from(writer.position()).ok()?;
    buf.truncate(len);
    String::from_utf8(buf).ok()
}

fn bounded(v: &Value, depth: usize) -> bool {
    depth > 0
        && match v {
            Value::Array(rows) => rows.iter().all(|v| bounded(v, depth - 1)),
            Value::Object(fields) => fields.values().all(|v| bounded(v, depth - 1)),
            _ => true,
        }
}

fn valid_row(field: Field, row: &Value) -> bool {
    match field {
        Field::Scripts => {
            row.get("listen")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty())
                && row.get("script").is_some_and(|s| {
                    s.is_object()
                        && s.get("exec").is_none_or(|v| {
                            v.is_string()
                                || v.as_array().is_some_and(|a| a.iter().all(Value::is_string))
                        })
                })
        }
        Field::Variables => row
            .get("key")
            .or_else(|| row.get("id"))
            .and_then(Value::as_str)
            .is_some_and(|k| !k.trim().is_empty()),
        Field::Examples => row.is_object(),
        _ => false,
    }
}

pub(super) fn reveal(d: &mut Draft, t: &Tokens) -> Result<(), &'static str> {
    if d.content.is_none() {
        let s = display(d.field, d.original.as_ref()).ok_or_else(|| too_large(t))?;
        d.content = Some(Content::with_text(&s));
    }
    Ok(())
}

pub(super) fn insert(d: &mut Draft, template: Template, t: &Tokens) -> Result<(), &'static str> {
    let Some(content) = d.content.as_ref() else {
        return Ok(());
    };
    let mut value = template.value();
    if d.field != Field::Auth {
        let text = content.text();
        let mut rows = if text.trim().is_empty() {
            Vec::new()
        } else {
            serde_json::from_str::<Vec<Value>>(&text).map_err(|_| invalid(t))?
        };
        rows.push(value);
        value = Value::Array(rows);
    }
    let text = display(d.field, Some(&value)).ok_or_else(|| too_large(t))?;
    d.content = Some(Content::with_text(&text));
    d.dirty = true;
    Ok(())
}

pub(super) fn parse(d: &Draft, t: &Tokens) -> Result<Option<Value>, &'static str> {
    let text = d.content.as_ref().ok_or_else(|| invalid(t))?.text();
    if text.len() > LIMIT {
        return Err(too_large(t));
    }
    if d.field.plain() {
        if let Some(Value::Object(old)) = &d.original {
            let mut object = old.clone();
            object.insert("content".to_owned(), Value::String(text));
            return Ok(Some(Value::Object(object)));
        }
        return Ok((!text.is_empty()).then_some(Value::String(text)));
    }
    if text.trim().is_empty() {
        return Ok(None);
    }
    let raw: Value = serde_json::from_str(&text).map_err(|_| invalid(t))?;
    // Reserve room for the native request, session and enclosing items.
    if !bounded(&raw, 48) {
        return Err(invalid(t));
    }
    if d.field == Field::Auth {
        if raw.is_null() {
            return Ok(None);
        }
        if !postman::valid_auth(&raw) {
            return Err(t.tr(
                "Invalid or unsupported auth settings.",
                "认证格式无效或暂不支持。",
            ));
        }
    } else if !raw
        .as_array()
        .is_some_and(|rows| rows.iter().all(|row| valid_row(d.field, row)))
    {
        return Err(invalid(t));
    }
    Ok(Some(raw))
}

pub(super) fn too_large(t: &Tokens) -> &'static str {
    t.tr(
        "This section exceeds the 256 KiB editor limit.",
        "此部分超过编辑器的 256 KiB 限制。",
    )
}

fn invalid(t: &Tokens) -> &'static str {
    t.tr(
        "Check the JSON and required fields.",
        "请检查 JSON 格式与必填字段。",
    )
}
