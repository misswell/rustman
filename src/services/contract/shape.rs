//! Shape inference, synthesis and validation. Called on blocking workers only.
use crate::state::workbench::models::{Field, Format, Kind, MAX_ROWS, Model, Source, TEXT_LIMIT};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value as V, json};
use std::collections::BTreeMap;

pub const MAX_BODY: usize = 512 * 1024;
const DEPTH: usize = 24;

pub fn parse(s: &str, format: Format) -> Result<V, String> {
    if s.len() > MAX_BODY {
        return Err("512 KiB · body limit".into());
    }
    match format {
        Format::Xml => {
            let doc = roxmltree::Document::parse_with_options(
                s,
                roxmltree::ParsingOptions {
                    allow_dtd: false,
                    nodes_limit: 8192,
                },
            )
            .map_err(|e| format!("XML · {}", e.pos()))?;
            let root = doc.root_element();
            let mut map = serde_json::Map::new();
            map.insert(root.tag_name().name().into(), xml(root, 0)?);
            Ok(V::Object(map))
        }
        Format::Text | Format::Html => Ok(V::String(s.into())),
        Format::Binary => {
            STANDARD.decode(s.trim()).map_err(|_| "Base64")?;
            Ok(V::String(s.into()))
        }
        _ => serde_json::from_str(s).map_err(|e| format!("JSON · {}:{}", e.line(), e.column())),
    }
}
fn xml(node: roxmltree::Node<'_, '_>, depth: usize) -> Result<V, String> {
    if depth > DEPTH {
        return Err("XML · depth > 24".into());
    }
    let mut out = serde_json::Map::<String, V>::new();
    for a in node.attributes() {
        out.insert(format!("@{}", a.name()), V::String(a.value().into()));
    }
    for n in node.children().filter(|n| n.is_element()) {
        let key = n.tag_name().name();
        let value = xml(n, depth + 1)?;
        if let Some(previous) = out.get_mut(key) {
            if let V::Array(items) = previous {
                items.push(value)
            } else {
                *previous = V::Array(vec![previous.take(), value]);
            }
        } else {
            out.insert(key.into(), value);
        }
    }
    let text = node.text().unwrap_or_default().trim();
    if out.is_empty() {
        return Ok(V::String(text.into()));
    }
    if !text.is_empty() {
        out.insert("#text".into(), V::String(text.into()));
    }
    Ok(V::Object(out))
}
fn kind(v: &V) -> Kind {
    match v {
        V::Object(_) => Kind::Object,
        V::Array(_) => Kind::Array,
        V::Null => Kind::Null,
        V::String(_) => Kind::String,
        V::Bool(_) => Kind::Boolean,
        V::Number(n) if n.is_i64() || n.is_u64() => Kind::Integer,
        V::Number(_) => Kind::Number,
    }
}
fn walk(v: &V, path: &str, out: &mut BTreeMap<String, Field>, depth: usize) -> Result<(), String> {
    if depth > DEPTH || path.len() > 256 {
        return Err("JSON · path limit".into());
    }
    let k = kind(v);
    if let Some(f) = out.get_mut(path) {
        if f.kind != k {
            f.kind = if matches!(
                (k, f.kind),
                (Kind::Integer, Kind::Number) | (Kind::Number, Kind::Integer)
            ) {
                Kind::Number
            } else {
                Kind::Any
            };
        }
    } else {
        if out.len() >= MAX_ROWS {
            return Err("128 fields · limit".into());
        }
        out.insert(
            path.to_owned(),
            Field {
                source: Source::Body,
                key: path.to_owned(),
                kind: k,
                required: true,
                ..Default::default()
            },
        );
    }
    match v {
        V::Object(obj) => {
            for (name, child) in obj {
                if name.is_empty() || name == "*" {
                    return Err("JSON · empty or wildcard key".into());
                }
                let name = name.replace('~', "~0").replace('/', "~1");
                walk(child, &format!("{path}/{name}"), out, depth + 1)?;
            }
        }
        V::Array(items) => {
            for item in items.iter().take(16) {
                walk(item, &format!("{path}/*"), out, depth + 1)?;
            }
        }
        _ => (),
    }
    Ok(())
}

pub fn infer(v: &V) -> Result<Vec<Field>, String> {
    let mut fields = BTreeMap::new();
    walk(v, "$", &mut fields, 0)?;
    let mut fields: Vec<_> = fields.into_values().collect();
    for f in &mut fields {
        if !matches_path(v, f, &[])? {
            f.required = false;
        }
    }
    Ok(fields)
}

// Support JSON pointers (including escaped keys), $.items[].id and indexed paths.
pub(super) fn tokens(path: &str) -> Result<Vec<String>, String> {
    let path = path.trim();
    if path.is_empty() || path.len() > 256 {
        return Err("JSON · path".into());
    }
    if path == "$" {
        return Ok(Vec::new());
    }
    let path = path.strip_prefix('$').unwrap_or(path);
    let keys: Vec<String> = if let Some(pointer) = path.strip_prefix('/') {
        pointer
            .split('/')
            .map(|s| s.replace("~1", "/").replace("~0", "~"))
            .collect()
    } else {
        path.trim_start_matches('.')
            .replace("[]", ".*")
            .replace('[', ".")
            .replace(']', "")
            .trim_start_matches('.')
            .split('.')
            .map(str::to_owned)
            .collect()
    };
    if keys.len() > DEPTH || keys.iter().any(String::is_empty) {
        return Err("JSON · path".into());
    }
    Ok(keys)
}
pub(super) fn child<'a>(v: &'a V, key: &str) -> Option<&'a V> {
    match v {
        V::Array(a) => a.get(key.parse::<usize>().ok()?),
        V::Object(o) => o.get(key),
        _ => None,
    }
}
fn matches_path(v: &V, f: &Field, optional: &[Vec<String>]) -> Result<bool, String> {
    // A required child is only required inside an existing optional parent.
    fn go(v: &V, keys: &[String], f: &Field, missing_ok: u32) -> bool {
        let Some((head, tail)) = keys.split_first() else {
            return f.kind == Kind::Any
                || kind(v) == f.kind
                || (f.kind == Kind::Number && kind(v) == Kind::Integer);
        };
        if head == "*" {
            return v
                .as_array()
                .is_some_and(|items| items.iter().all(|item| go(item, tail, f, missing_ok >> 1)));
        }
        child(v, head).map_or(!f.required || missing_ok & 1 != 0, |v| {
            go(v, tail, f, missing_ok >> 1)
        })
    }
    let keys = tokens(&f.key)?;
    let mut missing_ok = 0;
    for path in optional {
        if !path.is_empty() && keys.starts_with(path) {
            missing_ok |= 1u32 << (path.len() - 1);
        }
    }
    Ok(go(v, &keys, f, missing_ok))
}

pub fn scalar(s: &str, k: Kind) -> bool {
    match k {
        Kind::String | Kind::Any => true,
        Kind::Integer => s.parse::<i64>().is_ok() || s.parse::<u64>().is_ok(),
        Kind::Number => s.parse::<f64>().is_ok_and(f64::is_finite),
        Kind::Boolean => matches!(s, "true" | "false"),
        Kind::Null => s == "null",
        Kind::Object | Kind::Array => {
            s.len() <= TEXT_LIMIT && serde_json::from_str::<V>(s).is_ok_and(|v| kind(&v) == k)
        }
    }
}

fn valid_schema(v: &V, depth: usize) -> bool {
    if depth > 32 {
        return false;
    }
    match v {
        // Inline schemas only. Do not allow recursive references or external retrieval.
        V::Object(m) => m.iter().all(|(key, v)| {
            !matches!(key.as_str(), "$ref" | "$dynamicRef" | "$recursiveRef")
                && valid_schema(v, depth + 1)
        }),
        V::Array(a) => a.iter().all(|x| valid_schema(x, depth + 1)),
        _ => true,
    }
}
pub fn schema(raw: &str) -> Result<V, String> {
    if raw.len() > TEXT_LIMIT {
        return Err("Schema · 32 KiB".into());
    }
    let s = parse(raw, Format::Json)?;
    if !valid_schema(&s, 0) {
        return Err("Schema · inline only · depth ≤ 32".into());
    }
    Ok(s)
}
pub fn check(model: &Model, body: &str) -> Result<(), String> {
    let has_schema = !model.schema.trim().is_empty();
    let mut fields = model
        .params
        .iter()
        .filter(|f| f.source == Source::Body)
        .peekable();
    if !has_schema && fields.peek().is_none() && model.format == Format::Auto {
        return Ok(());
    }
    let value = parse(body, model.format)?;
    let mut errors = Vec::new();
    let optional = fields
        .clone()
        .filter(|f| !f.required)
        .map(|f| tokens(&f.key))
        .collect::<Result<Vec<_>, _>>()?;
    for f in fields {
        if !matches_path(&value, f, &optional)? {
            errors.push(format!("{} · {}", f.key, f.kind.name()));
        }
        if errors.len() >= 5 {
            break;
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("  /  "));
    }
    if has_schema {
        let raw = schema(&model.schema)?;
        let compiled = jsonschema::options()
            .should_validate_formats(true)
            .with_pattern_options(
                jsonschema::PatternOptions::regex()
                    .size_limit(256 * 1024)
                    .dfa_size_limit(512 * 1024),
            )
            .build(&raw)
            .map_err(|e| format!("Schema · {}", e.instance_path))?;
        if let Err(e) = compiled.validate(&value) {
            // Validator display strings include the offending value. Report paths only.
            return Err(format!(
                "Body {} · Schema {}",
                e.instance_path, e.schema_path
            ));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Node<'a> {
    field: Option<&'a Field>,
    children: BTreeMap<String, Node<'a>>,
}
impl Node<'_> {
    fn build(&self) -> Result<V, String> {
        let array = self.children.contains_key("*");
        let k = self.field.map_or(Kind::Any, |f| f.kind);
        let mut schema = json!({});
        if k != Kind::Any {
            schema["type"] = json!(k.name());
        }
        if let Some(field) = self.field {
            if !field.note.is_empty() {
                schema["description"] = json!(field.note);
            }
            if !field.example.is_empty() {
                let ex = if k == Kind::String {
                    V::String(field.example.clone())
                } else {
                    serde_json::from_str(&field.example)
                        .map_err(|_| format!("{} · {}", field.key, k.name()))?
                };
                if k != Kind::Any
                    && kind(&ex) != k
                    && !(k == Kind::Number && kind(&ex) == Kind::Integer)
                {
                    return Err(field.key.clone());
                }
                schema["examples"] = json!([ex]);
            }
        }
        if self.children.is_empty() {
            return Ok(schema);
        }
        if array {
            if self.children.len() != 1 || !matches!(k, Kind::Array | Kind::Any) {
                return Err("Array · []".into());
            }
            schema["type"] = json!("array");
            if let Some(items) = self.children.get("*") {
                schema["items"] = items.build()?;
            }
        } else {
            if !matches!(k, Kind::Object | Kind::Any) {
                return Err("Object · conflicting fields".into());
            }
            schema["type"] = json!("object");
            let mut properties = serde_json::Map::new();
            let mut required = Vec::new();
            for (key, node) in &self.children {
                if node.field.is_none_or(|f| f.required) {
                    required.push(key);
                }
                properties.insert(key.clone(), node.build()?);
            }
            schema["properties"] = V::Object(properties);
            if !required.is_empty() {
                schema["required"] = json!(required);
            }
        }
        Ok(schema)
    }
}
pub fn build(model: &Model) -> Result<V, String> {
    let mut root = Node::default();
    for f in model.params.iter().filter(|f| f.source == Source::Body) {
        let mut at = &mut root;
        for part in tokens(&f.key)? {
            at = at.children.entry(part).or_default();
        }
        if at.field.replace(f).is_some() {
            return Err(format!("{} · duplicate", f.key));
        }
    }
    if root.field.is_none() && root.children.is_empty() {
        return Err("Body · add fields first / 请先添加正文字段".into());
    }
    root.build()
}
fn sample(s: &V) -> V {
    if let Some(v) = s
        .get("const")
        .or_else(|| s.get("examples")?.get(0))
        .or_else(|| s.get("default"))
        .or_else(|| s.get("enum")?.get(0))
    {
        return v.clone();
    }
    let t = s
        .get("type")
        .and_then(V::as_str)
        .or_else(|| s.get("properties").map(|_| "object"))
        .or_else(|| s.get("items").map(|_| "array"));
    match t {
        Some("object") => V::Object(
            s.get("properties")
                .and_then(V::as_object)
                .into_iter()
                .flatten()
                .map(|(k, s)| (k.clone(), sample(s)))
                .collect(),
        ),
        Some("array") => V::Array(s.get("items").map(sample).into_iter().collect()),
        Some("number" | "integer") => s.get("minimum").cloned().unwrap_or(json!(1)),
        Some("boolean") => json!(true),
        Some("null") => V::Null,
        _ => json!("example"),
    }
}
pub fn render(v: &V) -> Result<String, String> {
    let s = serde_json::to_string_pretty(v).map_err(|_| "JSON")?;
    if s.len() > TEXT_LIMIT {
        return Err("32 KiB · limit".into());
    }
    Ok(s)
}
pub fn generate(model: &Model) -> Result<String, String> {
    let s = if model.schema.trim().is_empty() {
        build(model)?
    } else {
        schema(&model.schema)?
    };
    let v = sample(&s);
    let output = match model.format {
        Format::Xml => {
            let obj = v
                .as_object()
                .filter(|o| o.len() == 1)
                .ok_or("XML · one root")?;
            let mut xml = String::new();
            for (key, v) in obj {
                write_xml(&mut xml, key, v)?
            }
            xml
        }
        Format::Html | Format::Text | Format::Binary => v.as_str().ok_or("string")?.to_owned(),
        _ => render(&v)?,
    };
    if output.len() > TEXT_LIMIT {
        return Err("32 KiB · limit".into());
    }
    check(model, &output)?;
    Ok(output)
}
fn write_xml(out: &mut String, key: &str, v: &V) -> Result<(), String> {
    let escape = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
    };
    let valid =
        |k: &str| !k.is_empty() && k.chars().all(|c| c.is_alphanumeric() || "_-.".contains(c));
    if !valid(key) {
        return Err("XML · name".into());
    }
    if out.len() > TEXT_LIMIT {
        return Err("XML · 32 KiB".into());
    }
    if let Some(items) = v.as_array() {
        let start = out.len();
        for item in items {
            write_xml(out, key, item)?;
        }
        // A single XML sibling reads back as a scalar. Duplicate the already
        // rendered bytes once, staying within the output budget.
        if items.len() == 1 && out.len() <= TEXT_LIMIT {
            let copy = out[start..].to_owned();
            out.push_str(&copy);
        }
        return Ok(());
    }
    out.push_str(&format!("<{key}"));
    if let Some(fields) = v.as_object() {
        for (k, item) in fields {
            if let Some(attr) = k.strip_prefix('@') {
                if !valid(attr) {
                    return Err("XML · attribute".into());
                }
                out.push_str(&format!(
                    " {attr}=\"{}\"",
                    escape(item.as_str().unwrap_or_default())
                ));
            }
        }
        out.push('>');
        for (k, item) in fields {
            if k == "#text" {
                out.push_str(&escape(item.as_str().unwrap_or_default()))
            } else if !k.starts_with('@') {
                write_xml(out, k, item)?;
            }
        }
    } else {
        out.push('>');
        out.push_str(&escape(v.as_str().unwrap_or_default()));
    }
    out.push_str(&format!("</{key}>"));
    Ok(())
}
