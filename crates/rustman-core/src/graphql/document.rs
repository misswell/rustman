use serde::Deserialize;

use super::{Field, Schema};

/// A one-based line and column in a GraphQL document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct Position {
    /// One-based line number.
    pub line: usize,
    /// One-based Unicode character column.
    pub column: usize,
}

/// A simple document problem and its source location.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diagnostic {
    /// Human-readable problem.
    pub message: String,
    /// Where the problem begins.
    pub position: Position,
}

/// The kind of completion candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandidateKind {
    /// A field in the current selection set.
    Field,
    /// An argument of the current field.
    Argument,
}

/// A schema-derived completion candidate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// Name to insert.
    pub name: String,
    /// Whether this is a field or argument.
    pub kind: CandidateKind,
    /// Introspection description, when available.
    pub description: Option<String>,
    /// Name of the innermost type, when available.
    pub type_name: Option<String>,
}

#[derive(Clone, Copy)]
struct Token<'a> {
    text: &'a str,
    start: usize,
    name: bool,
}

fn tokens(source: &str) -> Vec<Token<'_>> {
    let mut result = Vec::new();
    let mut iter = source.char_indices().peekable();
    while let Some((start, ch)) = iter.next() {
        if ch.is_whitespace() {
            continue;
        }
        if ch == '#' {
            while iter.peek().is_some_and(|(_, c)| *c != '\n') {
                iter.next();
            }
            continue;
        }
        if ch == '"' {
            let mut escaped = false;
            for (_, c) in iter.by_ref() {
                if c == '"' && !escaped {
                    break;
                }
                escaped = c == '\\' && !escaped;
            }
            continue;
        }
        let name = ch == '_' || ch.is_ascii_alphabetic();
        if name {
            while iter
                .peek()
                .is_some_and(|(_, c)| *c == '_' || c.is_ascii_alphanumeric())
            {
                iter.next();
            }
        }
        let end = iter.peek().map_or(source.len(), |(index, _)| *index);
        if let Some(text) = source.get(start..end) {
            result.push(Token { text, start, name });
        }
    }
    result
}

fn position(source: &str, offset: usize) -> Position {
    let prefix = source.get(..offset).unwrap_or(source);
    Position {
        line: prefix.chars().filter(|c| *c == '\n').count() + 1,
        column: prefix.rsplit('\n').next().unwrap_or("").chars().count() + 1,
    }
}

struct Scope<'a> {
    type_name: Option<&'a str>,
    opening: usize,
}

struct Analysis<'a> {
    scopes: Vec<Scope<'a>>,
    pending: Option<&'a Field>,
    arguments: bool,
    expecting_argument: bool,
    diagnostics: Vec<Diagnostic>,
}

fn analyze<'a>(schema: Option<&'a Schema>, source: &str) -> Analysis<'a> {
    let ts = tokens(source);
    let mut out = Analysis {
        scopes: Vec::new(),
        pending: None,
        arguments: false,
        expecting_argument: false,
        diagnostics: Vec::new(),
    };
    let mut root = schema.map(|s| s.query_type.as_str());
    let mut parens = 0usize;
    let mut brackets = 0usize;
    let mut i = 0usize;
    while let Some(token) = ts.get(i).copied() {
        if parens > 0 {
            match token.text {
                "(" => parens += 1,
                ")" => {
                    parens -= 1;
                    if parens == 0 {
                        out.arguments = false;
                    }
                }
                "[" | "{" => brackets += 1,
                "]" | "}" => brackets = brackets.saturating_sub(1),
                "," if parens == 1 && brackets == 0 && out.arguments => {
                    out.expecting_argument = true;
                }
                ":" if parens == 1 && brackets == 0 && out.arguments => {
                    out.expecting_argument = false;
                }
                _ => {}
            }
            i += 1;
            continue;
        }
        match token.text {
            "query" | "mutation" | "subscription" if out.scopes.is_empty() => {
                root = schema.and_then(|s| match token.text {
                    "mutation" => s.mutation_type.as_deref(),
                    "subscription" => s.subscription_type.as_deref(),
                    _ => Some(s.query_type.as_str()),
                });
            }
            "(" => {
                parens = 1;
                out.arguments = !out.scopes.is_empty() && out.pending.is_some();
                out.expecting_argument = out.arguments;
            }
            "{" => {
                let type_name = if out.scopes.is_empty() {
                    root
                } else {
                    out.pending.and_then(|f| f.type_ref.named_type())
                };
                out.scopes.push(Scope {
                    type_name,
                    opening: token.start,
                });
                out.pending = None;
            }
            "}" => {
                if out.scopes.pop().is_none() {
                    out.diagnostics.push(Diagnostic {
                        message: "Unexpected closing brace".into(),
                        position: position(source, token.start),
                    });
                }
                out.pending = None;
            }
            _ if token.name && !out.scopes.is_empty() => {
                // An alias is followed by a colon; the following name is the schema field.
                if ts.get(i + 1).is_some_and(|next| next.text == ":") {
                    i += 2;
                    continue;
                }
                check_field(&mut out, schema, source, token);
            }
            _ => {}
        }
        i += 1;
    }
    for scope in &out.scopes {
        out.diagnostics.push(Diagnostic {
            message: "Unclosed selection set".into(),
            position: position(source, scope.opening),
        });
    }
    out
}

fn check_field<'a>(
    out: &mut Analysis<'a>,
    schema: Option<&'a Schema>,
    source: &str,
    token: Token<'_>,
) {
    let type_name = out.scopes.last().and_then(|scope| scope.type_name);
    out.pending = schema
        .zip(type_name)
        .and_then(|(s, ty)| s.field(ty, token.text));
    if token.text != "__typename"
        && out.pending.is_none()
        && schema
            .zip(type_name)
            .is_some_and(|(s, ty)| s.types.contains_key(ty))
    {
        out.diagnostics.push(Diagnostic {
            message: format!(
                "Unknown field '{}' on '{}'",
                token.text,
                type_name.unwrap_or_default()
            ),
            position: position(source, token.start),
        });
    }
}

/// Return fields or arguments matching the name before the UTF-8 byte cursor.
/// An out-of-range or non-character-boundary cursor returns no candidates.
pub fn complete(schema: &Schema, document: &str, cursor: usize) -> Vec<Candidate> {
    let Some(before) = document.get(..cursor) else {
        return Vec::new();
    };
    let prefix_start = before
        .char_indices()
        .rev()
        .take_while(|(_, c)| *c == '_' || c.is_ascii_alphanumeric())
        .last()
        .map_or(cursor, |(index, _)| index);
    let Some(prefix) = before.get(prefix_start..) else {
        return Vec::new();
    };
    let Some(context) = before.get(..prefix_start) else {
        return Vec::new();
    };
    let analysis = analyze(Some(schema), context);
    if analysis.arguments {
        if !analysis.expecting_argument {
            return Vec::new();
        }
        return analysis
            .pending
            .into_iter()
            .flat_map(|field| &field.args)
            .filter(|arg| arg.name.starts_with(prefix))
            .map(|arg| Candidate {
                name: arg.name.clone(),
                kind: CandidateKind::Argument,
                description: arg.description.clone(),
                type_name: arg.type_ref.named_type().map(str::to_owned),
            })
            .collect();
    }
    analysis
        .scopes
        .last()
        .and_then(|scope| scope.type_name)
        .and_then(|name| schema.types.get(name))
        .and_then(|ty| ty.fields.as_ref())
        .into_iter()
        .flatten()
        .filter(|field| field.name.starts_with(prefix))
        .map(|field| Candidate {
            name: field.name.clone(),
            kind: CandidateKind::Field,
            description: field.description.clone(),
            type_name: field.type_ref.named_type().map(str::to_owned),
        })
        .collect()
}

/// Find documentation for a field or argument visible at the cursor.
/// The cursor may be anywhere inside the name or immediately after it.
pub fn documentation(schema: &Schema, document: &str, cursor: usize) -> Option<Candidate> {
    if !document.is_char_boundary(cursor) || cursor > document.len() {
        return None;
    }
    let token = tokens(document)
        .into_iter()
        .find(|t| t.name && t.start <= cursor && cursor <= t.start + t.text.len())?;
    let end = token.start + token.text.len();
    complete(schema, document, end)
        .into_iter()
        .find(|candidate| candidate.name == token.text)
}

/// Diagnose unclosed selection sets and, when a schema is supplied, unknown fields.
pub fn diagnose(schema: Option<&Schema>, document: &str) -> Vec<Diagnostic> {
    analyze(schema, document).diagnostics
}
