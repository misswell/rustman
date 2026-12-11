//! RFC 7616 request authentication with SHA-256 or MD5, qop=auth or legacy
//! no-qop, and ASCII credentials. Session algorithms, SHA-512-256, auth-int,
//! userhash, and extended usernames are outside this subset. It signs
//! origin-form targets, with no proxy authentication or nonce cache.
//! Authentication-Info is left to the caller.

use std::collections::BTreeMap;

use md5::Md5;
use reqwest::Request;
use reqwest::header::{HeaderMap, HeaderValue, WWW_AUTHENTICATE};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Algorithm {
    Md5,
    Sha256,
}

impl Algorithm {
    fn parse(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("MD5") {
            Some(Self::Md5)
        } else if value.eq_ignore_ascii_case("SHA-256") {
            Some(Self::Sha256)
        } else {
            None
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Md5 => "MD5",
            Self::Sha256 => "SHA-256",
        }
    }

    fn hash(self, input: &str) -> String {
        match self {
            Self::Md5 => hex::encode(Md5::digest(input)),
            Self::Sha256 => hex::encode(Sha256::digest(input)),
        }
    }
}

type Params = BTreeMap<String, String>;

struct Challenge {
    algorithm: Algorithm,
    realm: String,
    nonce: String,
    opaque: Option<String>,
    qop_auth: bool,
}

impl Challenge {
    fn from_params(mut params: Params) -> Option<Self> {
        if params
            .get("charset")
            .is_some_and(|value| !value.eq_ignore_ascii_case("UTF-8"))
            || params
                .get("userhash")
                .is_some_and(|value| !value.eq_ignore_ascii_case("false"))
        {
            return None;
        }
        let algorithm = Algorithm::parse(params.get("algorithm").map_or("MD5", String::as_str))?;
        let nonce = params.remove("nonce").filter(|value| !value.is_empty())?;
        let qop_auth = if let Some(qop) = params.get("qop") {
            let mut auth = false;
            for value in qop.split(',').map(trim_ows) {
                if value.is_empty() || token_end(value) != value.len() {
                    return None;
                }
                auth |= value.eq_ignore_ascii_case("auth");
            }
            if !auth {
                return None;
            }
            true
        } else {
            false
        };
        Some(Self {
            algorithm,
            realm: params.remove("realm")?,
            nonce,
            opaque: params.remove("opaque"),
            qop_auth,
        })
    }

    fn strength(&self) -> (Algorithm, bool) {
        (self.algorithm, self.qop_auth)
    }
}

/// An unusable challenge leaves the 401 intact and produces no diagnostic
/// containing server-supplied values or credentials.
pub(crate) fn authorization(
    headers: &HeaderMap,
    request: &Request,
    user: &str,
    pass: &str,
) -> Option<HeaderValue> {
    if !user.is_ascii() || !pass.is_ascii() || user.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let challenge = headers
        .get_all(WWW_AUTHENTICATE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(best_challenge)
        .max_by_key(Challenge::strength)?;
    let url = request.url();
    // The origin-form target is the encoded path and query, excluding the fragment.
    let mut uri = url.path().to_owned();
    if let Some(query) = url.query() {
        uri.push('?');
        uri.push_str(query);
    }
    let Challenge {
        algorithm,
        realm,
        nonce,
        opaque,
        qop_auth,
    } = challenge;
    let ha1 = algorithm.hash(&format!("{user}:{realm}:{pass}"));
    let ha2 = algorithm.hash(&format!("{}:{uri}", request.method()));
    let mut header = format!(
        "Digest username={}, realm={}, nonce={}, uri={}, algorithm={}",
        quote(user),
        quote(&realm),
        quote(&nonce),
        quote(&uri),
        algorithm.name(),
    );
    if let Some(opaque) = opaque {
        header.push_str(&format!(", opaque={}", quote(&opaque)));
    }
    let response = if qop_auth {
        const NC: &str = "00000001";
        let cnonce = Uuid::new_v4().simple();
        header.push_str(&format!(", qop=auth, nc={NC}, cnonce=\"{cnonce}\""));
        algorithm.hash(&format!("{ha1}:{nonce}:{NC}:{cnonce}:auth:{ha2}"))
    } else {
        algorithm.hash(&format!("{ha1}:{nonce}:{ha2}"))
    };
    header.push_str(&format!(", response=\"{response}\""));
    let mut value = HeaderValue::try_from(header).ok()?;
    value.set_sensitive(true);
    Some(value)
}

fn best_challenge(header: &str) -> Option<Challenge> {
    // A comma outside quotes can start a parameter or a new challenge. The
    // equals sign after the first token distinguishes the two (RFC 9110).
    let (mut quoted, mut escaped) = (false, false);
    let parts = header.split(|c| {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == ',' && !quoted {
            return true;
        }
        false
    });
    let mut params = None;
    let mut best = None;
    for part in parts.map(trim_ows).filter(|part| !part.is_empty()) {
        let (name, rest) = part.split_at(token_end(part));
        if name.is_empty() {
            params = None;
        } else if trim_ows(rest).starts_with('=') {
            if let Some(current) = &mut params
                && insert_param(current, part).is_none()
            {
                params = None;
            }
        } else {
            prefer(&mut best, params.take());
            if name.eq_ignore_ascii_case("Digest") && rest.starts_with(' ') {
                let mut current = Params::new();
                if insert_param(&mut current, trim_ows(rest)).is_some() {
                    params = Some(current);
                }
            }
        }
    }
    prefer(&mut best, params);
    best
}

fn prefer(best: &mut Option<Challenge>, params: Option<Params>) {
    if let Some(challenge) = params.and_then(Challenge::from_params)
        && best
            .as_ref()
            .is_none_or(|best| challenge.strength() > best.strength())
    {
        *best = Some(challenge);
    }
}

fn insert_param(params: &mut Params, field: &str) -> Option<()> {
    let (name, rest) = field.split_at(token_end(field));
    if name.is_empty() {
        return None;
    }
    let raw = trim_ows(trim_ows(rest).strip_prefix('=')?);
    let value = if let Some(raw) = raw.strip_prefix('"') {
        unquote(raw)?
    } else if !raw.is_empty() && token_end(raw) == raw.len() {
        raw.to_owned()
    } else {
        return None;
    };
    params
        .insert(name.to_ascii_lowercase(), value)
        .is_none()
        .then_some(())
}

fn trim_ows(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

fn token_end(s: &str) -> usize {
    s.bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_|~\x60".contains(b))
        .count()
}

// The input starts after the opening quote. Undo quoted-pair escaping
// before hashing or echoing, and reject incomplete quotes or trailing junk.
fn unquote(raw: &str) -> Option<String> {
    let mut raw = raw.chars();
    let mut value = String::new();
    while let Some(c) = raw.next() {
        match c {
            '"' => return raw.as_str().is_empty().then_some(value),
            '\\' => value.push(raw.next()?),
            _ => value.push(c),
        }
    }
    None
}

fn quote(value: &str) -> String {
    let mut quoted = String::from("\"");
    for c in value.chars() {
        if matches!(c, '"' | '\\') {
            quoted.push('\\');
        }
        quoted.push(c);
    }
    quoted.push('"');
    quoted
}
