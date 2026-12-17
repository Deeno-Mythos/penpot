//! Cognitect Transit JSON-verbose codec <-> typed `Tv` values.
//!
//! Penpot's frontend sends and expects Transit JSON in *verbose* form:
//!   maps      -> ["^ ", "~:key", value, ...]
//!   keywords  -> "~:name"
//!   uuids     -> "~u<uuid>"
//!   instants  -> "~m<epoch-millis>"
//!   sets      -> ["~#set", [items...]]
//!   strings starting with `~`, `^` or `` ` `` are escaped with a leading `~`.
//!
//! Values are kept in a typed enum so keywords, uuids and instants do not
//! collapse into plain strings and round-trip exactly like the JVM backend.

use serde_json::{Map as JsonMap, Number as JsonNumber, Value as Json};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TransitError {
    #[error("invalid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid transit payload: {0}")]
    Invalid(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tv {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Kw(String),
    Uuid(String),
    Inst(i64),
    Sym(String),
    Arr(Vec<Tv>),
    Set(Vec<Tv>),
    /// Insertion-ordered map. Keys can be keywords, strings, uuids, instants...
    Map(Vec<(Tv, Tv)>),
    Tagged(String, Box<Tv>),
}

impl Tv {
    pub fn kw(name: &str) -> Tv {
        Tv::Kw(name.to_string())
    }
    pub fn s(text: &str) -> Tv {
        Tv::Str(text.to_string())
    }
    pub fn uuid(id: &str) -> Tv {
        Tv::Uuid(id.to_string())
    }
    pub fn inst(ms: i64) -> Tv {
        Tv::Inst(ms)
    }
    pub fn arr(items: Vec<Tv>) -> Tv {
        Tv::Arr(items)
    }
    pub fn set_of(items: Vec<Tv>) -> Tv {
        Tv::Set(items)
    }
    /// Build a map with keyword keys from `(&str, Tv)` pairs.
    pub fn obj(pairs: Vec<(&str, Tv)>) -> Tv {
        Tv::Map(pairs.into_iter().map(|(k, v)| (Tv::Kw(k.to_string()), v)).collect())
    }
    pub fn is_null(&self) -> bool {
        matches!(self, Tv::Null)
    }

    fn key_matches(key: &Tv, name: &str) -> bool {
        match key {
            Tv::Kw(k) | Tv::Str(k) => k == name,
            _ => false,
        }
    }

    /// Look up a keyword/string key by name.
    pub fn get(&self, name: &str) -> Option<&Tv> {
        match self {
            Tv::Map(entries) => entries.iter().find(|(k, _)| Self::key_matches(k, name)).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut Tv> {
        match self {
            Tv::Map(entries) => entries
                .iter_mut()
                .find(|(k, _)| Self::key_matches(k, name))
                .map(|(_, v)| v),
            _ => None,
        }
    }

    /// Set a keyword key, replacing an existing entry with the same name.
    pub fn set(&mut self, name: &str, value: Tv) {
        if let Tv::Map(entries) = self {
            if let Some((_, v)) = entries.iter_mut().find(|(k, _)| Self::key_matches(k, name)) {
                *v = value;
            } else {
                entries.push((Tv::Kw(name.to_string()), value));
            }
        }
    }

    pub fn remove(&mut self, name: &str) -> Option<Tv> {
        if let Tv::Map(entries) = self {
            if let Some(pos) = entries.iter().position(|(k, _)| Self::key_matches(k, name)) {
                return Some(entries.remove(pos).1);
            }
        }
        None
    }

    /// Look up a map entry by exact key (used for uuid-keyed maps).
    pub fn get_any(&self, key: &Tv) -> Option<&Tv> {
        match self {
            Tv::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn get_any_mut(&mut self, key: &Tv) -> Option<&mut Tv> {
        match self {
            Tv::Map(entries) => entries.iter_mut().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn set_any(&mut self, key: Tv, value: Tv) {
        if let Tv::Map(entries) = self {
            if let Some((_, v)) = entries.iter_mut().find(|(k, _)| *k == key) {
                *v = value;
            } else {
                entries.push((key, value));
            }
        }
    }

    pub fn remove_any(&mut self, key: &Tv) -> Option<Tv> {
        if let Tv::Map(entries) = self {
            if let Some(pos) = entries.iter().position(|(k, _)| k == key) {
                return Some(entries.remove(pos).1);
            }
        }
        None
    }

    /// Text of a string or keyword value.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tv::Str(s) | Tv::Kw(s) | Tv::Uuid(s) | Tv::Sym(s) => Some(s),
            _ => None,
        }
    }

    /// Text of a uuid value (or a plain string that holds a uuid).
    pub fn as_uuid(&self) -> Option<&str> {
        match self {
            Tv::Uuid(s) | Tv::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Tv::Int(i) => Some(*i),
            Tv::Float(f) if f.fract() == 0.0 => Some(*f as i64),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Tv::Int(i) => Some(*i as f64),
            Tv::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Tv::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_arr(&self) -> Option<&Vec<Tv>> {
        match self {
            Tv::Arr(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_arr_mut(&mut self) -> Option<&mut Vec<Tv>> {
        match self {
            Tv::Arr(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_tagged(&self) -> Option<(&str, &Tv)> {
        match self {
            Tv::Tagged(tag, inner) => Some((tag.as_str(), inner)),
            _ => None,
        }
    }

    pub fn as_map(&self) -> Option<&Vec<(Tv, Tv)>> {
        match self {
            Tv::Map(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn as_map_mut(&mut self) -> Option<&mut Vec<(Tv, Tv)>> {
        match self {
            Tv::Map(entries) => Some(entries),
            _ => None,
        }
    }
}

// ---------------------------------------------------------------------------
// Decoding
// ---------------------------------------------------------------------------

fn decode_scalar_string(s: &str) -> Tv {
    if let Some(rest) = s.strip_prefix('~') {
        let mut chars = rest.chars();
        match chars.next() {
            Some('~') | Some('^') | Some('`') => Tv::Str(rest.to_string()),
            Some(':') => Tv::Kw(rest[1..].to_string()),
            Some('u') => Tv::Uuid(rest[1..].to_string()),
            Some('m') => match rest[1..].parse::<i64>() {
                Ok(ms) => Tv::Inst(ms),
                Err(_) => Tv::Str(rest[1..].to_string()),
            },
            Some('i') => match rest[1..].parse::<i64>() {
                Ok(i) => Tv::Int(i),
                Err(_) => Tv::Str(rest[1..].to_string()),
            },
            Some('n') | Some('d') => match rest[1..].parse::<f64>() {
                Ok(f) => Tv::Float(f),
                Err(_) => Tv::Str(rest[1..].to_string()),
            },
            Some('$') => Tv::Sym(rest[1..].to_string()),
            Some('z') => match &rest[1..] {
                "NaN" => Tv::Float(f64::NAN),
                "INF" => Tv::Float(f64::INFINITY),
                "-INF" => Tv::Float(f64::NEG_INFINITY),
                _ => Tv::Str(rest[1..].to_string()),
            },
            Some('f') => match &rest[1..] {
                "NaN" => Tv::Float(f64::NAN),
                "INF" => Tv::Float(f64::INFINITY),
                "-INF" => Tv::Float(f64::NEG_INFINITY),
                _ => Tv::Str(rest[1..].to_string()),
            },
            _ => Tv::Str(s.to_string()),
        }
    } else {
        Tv::Str(s.to_string())
    }
}

/// Transit cache code: `^` + one or two characters (base 44, offset 48).
fn cache_code_index(s: &str) -> Option<usize> {
    if s.len() < 2 || s.len() > 3 || !s.starts_with('^') || s == "^ " {
        return None;
    }
    let bytes = s.as_bytes();
    let a = bytes[1].checked_sub(48)? as usize;
    if bytes.len() == 2 {
        Some(a)
    } else {
        let b = bytes[2].checked_sub(48)? as usize;
        Some(a * 44 + b)
    }
}

/// `WriteCache.isCacheable`: strings of length >= 4, either as map keys or
/// when they are keywords, symbols or tags.
fn is_cacheable(s: &str, as_map_key: bool) -> bool {
    if s.len() < 4 {
        return false;
    }
    as_map_key || s.starts_with("~:") || s.starts_with("~$") || s.starts_with("~#")
}

fn decode_string(s: &str, cache: &mut Vec<Tv>, as_map_key: bool) -> Result<Tv, TransitError> {
    if let Some(idx) = cache_code_index(s) {
        return cache
            .get(idx)
            .cloned()
            .ok_or_else(|| TransitError::Invalid(format!("invalid cache code `{}`", s)));
    }
    let tv = decode_scalar_string(s);
    if is_cacheable(s, as_map_key) {
        cache.push(tv.clone());
    }
    Ok(tv)
}

/// Transit encoders may write a tagged value as a map with a single string key
/// `~#tag` (e.g. `{"~#shape": {...}}`). Turn that into [`Tv::Tagged`]. If
/// the map also has other keys, merge them into the tagged map value.
fn tagged_map_or_plain(entries: Vec<(Tv, Tv)>) -> Tv {
    let pos = entries.iter().position(|(k, _)| match k {
        Tv::Str(s) => s.starts_with("~#") && s.len() > 2,
        _ => false,
    });
    let Some(pos) = pos else {
        return Tv::Map(entries);
    };
    let (key, value) = entries[pos].clone();
    let tag = match key {
        Tv::Str(s) => s[2..].to_string(),
        _ => return Tv::Map(entries),
    };
    let rest: Vec<(Tv, Tv)> = entries.into_iter().enumerate().filter(|(i, _)| *i != pos).map(|(_, e)| e).collect();
    if rest.is_empty() {
        return Tv::Tagged(tag, Box::new(value));
    }
    let merged = match value {
        Tv::Map(mut inner) => {
            inner.extend(rest);
            Tv::Map(inner)
        }
        other => {
            let mut inner = vec![(Tv::Str("~#value".to_string()), other)];
            inner.extend(rest);
            Tv::Map(inner)
        }
    };
    Tv::Tagged(tag, Box::new(merged))
}

fn decode_key(v: &Json, cache: &mut Vec<Tv>) -> Result<Tv, TransitError> {
    match v {
        Json::String(s) => decode_string(s, cache, true),
        Json::Number(n) => Ok(number_to_tv(n)),
        _ => Ok(decode_json_ctx(v, cache)?),
    }
}

fn number_to_tv(n: &JsonNumber) -> Tv {
    if let Some(i) = n.as_i64() {
        Tv::Int(i)
    } else if let Some(u) = n.as_u64() {
        Tv::Int(u as i64)
    } else {
        Tv::Float(n.as_f64().unwrap_or(0.0))
    }
}

pub fn decode_json(json: &Json) -> Result<Tv, TransitError> {
    let mut cache = Vec::new();
    decode_json_ctx(json, &mut cache)
}

fn decode_json_ctx(json: &Json, cache: &mut Vec<Tv>) -> Result<Tv, TransitError> {
    Ok(match json {
        Json::Null => Tv::Null,
        Json::Bool(b) => Tv::Bool(*b),
        Json::Number(n) => number_to_tv(n),
        Json::String(s) => decode_string(s, cache, false)?,
        Json::Array(items) => {
            // Resolve the array head through the cache; a cached tag may be
            // referenced as `["^N", value]`.
            let head = match items.first() {
                Some(Json::String(s)) => Some(decode_string(s, cache, false)?),
                _ => None,
            };
            match &head {
                Some(Tv::Str(tag)) if tag == "^ " || tag == "~#set" || tag == "~#list" || tag.starts_with("~#") => {
                    match tag.as_str() {
                        "^ " => {
                            if (items.len() - 1) % 2 != 0 {
                                return Err(TransitError::Invalid("odd number of map entries".into()));
                            }
                            let mut entries = Vec::with_capacity((items.len() - 1) / 2);
                            let mut i = 1;
                            while i + 1 < items.len() {
                                entries.push((decode_key(&items[i], cache)?, decode_json_ctx(&items[i + 1], cache)?));
                                i += 2;
                            }
                            tagged_map_or_plain(entries)
                        }
                        "~#set" => {
                            let inner = items.get(1).map(|v| decode_json_ctx(v, cache)).transpose()?.unwrap_or(Tv::Arr(vec![]));
                            match inner {
                                Tv::Arr(v) => Tv::Set(v),
                                other => Tv::Set(vec![other]),
                            }
                        }
                        "~#list" => {
                            let inner = items.get(1).map(|v| decode_json_ctx(v, cache)).transpose()?.unwrap_or(Tv::Arr(vec![]));
                            match inner {
                                Tv::Arr(v) => Tv::Arr(v),
                                other => Tv::Arr(vec![other]),
                            }
                        }
                        tag => {
                            let inner = items.get(1).map(|v| decode_json_ctx(v, cache)).transpose()?.unwrap_or(Tv::Null);
                            Tv::Tagged(tag[2..].to_string(), Box::new(inner))
                        }
                    }
                }
                _ => {
                    // Plain array. The head (if it was a string) was already
                    // decoded and cached above; decode the rest in order.
                    let mut out = Vec::with_capacity(items.len());
                    match head {
                        Some(tv) => out.push(tv),
                        None => {
                            if let Some(first) = items.first() {
                                out.push(decode_json_ctx(first, cache)?);
                            }
                        }
                    }
                    for item in items.iter().skip(1) {
                        out.push(decode_json_ctx(item, cache)?);
                    }
                    Tv::Arr(out)
                }
            }
        }
        Json::Object(obj) => {
            let mut entries = Vec::with_capacity(obj.len());
            for (k, v) in obj {
                entries.push((decode_scalar_string(k), decode_json_ctx(v, cache)?));
            }
            tagged_map_or_plain(entries)
        }
    })
}

pub fn decode_str(text: &str) -> Result<Tv, TransitError> {
    let json: Json = serde_json::from_str(text)?;
    decode_json(&json)
}

// ---------------------------------------------------------------------------
// Encoding
// ---------------------------------------------------------------------------

fn escape_string(s: &str) -> String {
    match s.chars().next() {
        Some('~') | Some('^') | Some('`') => format!("~{}", s),
        _ => s.to_string(),
    }
}

fn encode_scalar(tv: &Tv) -> Json {
    match tv {
        Tv::Null => Json::Null,
        Tv::Bool(b) => Json::Bool(*b),
        Tv::Int(i) => Json::Number(JsonNumber::from(*i)),
        Tv::Float(f) => {
            if f.is_nan() {
                Json::String("~zNaN".into())
            } else if f.is_infinite() {
                Json::String(if *f > 0.0 { "~zINF".into() } else { "~z-INF".into() })
            } else {
                JsonNumber::from_f64(*f).map(Json::Number).unwrap_or(Json::Null)
            }
        }
        Tv::Str(s) => Json::String(escape_string(s)),
        Tv::Kw(k) => Json::String(format!("~:{}", k)),
        Tv::Uuid(u) => Json::String(format!("~u{}", u)),
        Tv::Inst(ms) => Json::String(format!("~m{}", ms)),
        Tv::Sym(s) => Json::String(format!("~${}", s)),
        other => encode_json(other),
    }
}

pub fn encode_json(tv: &Tv) -> Json {
    match tv {
        Tv::Null | Tv::Bool(_) | Tv::Int(_) | Tv::Float(_) | Tv::Str(_) | Tv::Kw(_) | Tv::Uuid(_)
        | Tv::Inst(_) | Tv::Sym(_) => encode_scalar(tv),
        Tv::Arr(items) => Json::Array(items.iter().map(encode_json).collect()),
        Tv::Set(items) => Json::Array(vec![
            Json::String("~#set".into()),
            Json::Array(items.iter().map(encode_json).collect()),
        ]),
        Tv::Map(entries) => {
            let mut out = Vec::with_capacity(entries.len() * 2 + 1);
            out.push(Json::String("^ ".into()));
            for (k, v) in entries {
                out.push(encode_scalar(k));
                out.push(encode_json(v));
            }
            Json::Array(out)
        }
        Tv::Tagged(tag, inner) => Json::Array(vec![
            Json::String(format!("~#{}", tag)),
            encode_json(inner),
        ]),
    }
}

pub fn encode_str(tv: &Tv) -> String {
    serde_json::to_string(&encode_json(tv)).unwrap_or_else(|_| "null".to_string())
}

/// Plain JSON encoding (no `~:` / `~u` / `~m` prefixes), used when a client
/// sends `application/json` instead of `application/transit+json`.
pub fn encode_plain_json(tv: &Tv) -> Json {
    match tv {
        Tv::Null => Json::Null,
        Tv::Bool(b) => Json::Bool(*b),
        Tv::Int(i) => Json::Number(JsonNumber::from(*i)),
        Tv::Float(f) => JsonNumber::from_f64(*f).map(Json::Number).unwrap_or(Json::Null),
        Tv::Str(s) | Tv::Kw(s) | Tv::Uuid(s) | Tv::Sym(s) => Json::String(s.clone()),
        Tv::Inst(ms) => Json::Number(JsonNumber::from(*ms)),
        Tv::Arr(items) | Tv::Set(items) => Json::Array(items.iter().map(encode_plain_json).collect()),
        Tv::Map(entries) => {
            let mut obj = JsonMap::new();
            for (k, v) in entries {
                let key = match k {
                    Tv::Str(s) | Tv::Kw(s) | Tv::Uuid(s) | Tv::Sym(s) => s.clone(),
                    Tv::Int(i) => i.to_string(),
                    Tv::Inst(ms) => ms.to_string(),
                    other => encode_str(other),
                };
                obj.insert(key, encode_plain_json(v));
            }
            Json::Object(obj)
        }
        Tv::Tagged(_, inner) => encode_plain_json(inner),
    }
}

// ---------------------------------------------------------------------------
// Error envelope (matches the JVM error shape the frontend renders)
// ---------------------------------------------------------------------------

/// `{:type :validation :code :weak-password :hint "..."}` plus extra keys.
pub fn error_with(kind: &str, code: &str, hint: &str, extra: Vec<(&str, Tv)>) -> Tv {
    let mut pairs = vec![
        ("type", Tv::kw(kind)),
        ("code", Tv::kw(code)),
        ("hint", Tv::s(hint)),
    ];
    pairs.extend(extra);
    Tv::obj(pairs)
}

pub fn error(kind: &str, code: &str, hint: &str) -> Tv {
    error_with(kind, code, hint, vec![])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_scalars() {
        let payload = r#"{"~:fullname":"Ana","~:email":"ana@example.com","~:id":"~u0b3c2a1e-1111-4222-8333-444455556666","~:created-at":"~m1797000000000","~:n":3,"~:f":0.01,"~:ok":true,"~:none":null}"#;
        let tv = decode_str(payload).unwrap();
        assert_eq!(tv.get("fullname").unwrap().as_str(), Some("Ana"));
        assert_eq!(tv.get("id").unwrap(), &Tv::Uuid("0b3c2a1e-1111-4222-8333-444455556666".into()));
        assert_eq!(tv.get("created-at").unwrap(), &Tv::Inst(1797000000000));
        assert_eq!(tv.get("n").unwrap(), &Tv::Int(3));
        assert_eq!(tv.get("f").unwrap(), &Tv::Float(0.01));
        assert_eq!(tv.get("ok").unwrap(), &Tv::Bool(true));
        assert_eq!(tv.get("none").unwrap(), &Tv::Null);

        let encoded = encode_str(&tv);
        let again = decode_str(&encoded).unwrap();
        assert_eq!(tv, again);
        assert!(encoded.starts_with(r#"["^ ","#));
        assert!(encoded.contains(r#""~:fullname""#));
        assert!(encoded.contains(r#""~u0b3c2a1e-1111-4222-8333-444455556666""#));
        assert!(encoded.contains(r#""~m1797000000000""#));
    }

    #[test]
    fn array_map_and_set() {
        let payload = r#"["^ ","~:pages",["~u00000000-0000-0000-0000-000000000000"],"~:features",["~#set",["components/v2","layout/grid"]],"~:options",["^ ","~:components-v2",true]]"#;
        let tv = decode_str(payload).unwrap();
        assert_eq!(tv.get("pages").unwrap().as_arr().unwrap().len(), 1);
        assert_eq!(
            tv.get("features").unwrap(),
            &Tv::Set(vec![Tv::s("components/v2"), Tv::s("layout/grid")])
        );
        assert_eq!(tv.get("options").unwrap().get("components-v2").unwrap(), &Tv::Bool(true));
        let encoded = encode_str(&tv);
        assert!(encoded.contains(r#"["~#set",["components/v2","layout/grid"]]"#));
        assert_eq!(decode_str(&encoded).unwrap(), tv);
    }

    #[test]
    fn uuid_keys_and_escaped_strings() {
        let mut data = Tv::obj(vec![("pages-index", Tv::Map(vec![]))]);
        let mut index = Tv::Map(vec![]);
        index.set_any(Tv::uuid("11111111-1111-4111-8111-111111111111"), Tv::obj(vec![("name", Tv::s("Page 1"))]));
        data.set("pages-index", index);
        data.set("weird", Tv::s("~not-a-keyword"));
        let encoded = encode_str(&data);
        assert!(encoded.contains(r#""~u11111111-1111-4111-8111-111111111111""#));
        assert!(encoded.contains(r#""~~not-a-keyword""#));
        let again = decode_str(&encoded).unwrap();
        assert_eq!(again.get("weird").unwrap().as_str(), Some("~not-a-keyword"));
        assert_eq!(
            again.get("pages-index").unwrap().get_any(&Tv::uuid("11111111-1111-4111-8111-111111111111")).unwrap().get("name").unwrap().as_str(),
            Some("Page 1")
        );
    }

    #[test]
    fn plain_json_is_accepted() {
        let tv = decode_str(r#"{"name":"x","count":2}"#).unwrap();
        assert_eq!(tv.get("name").unwrap().as_str(), Some("x"));
        assert_eq!(tv.get("count").unwrap(), &Tv::Int(2));
    }

    #[test]
    fn decodes_cache_codes() {
        // JVM verbose transit caches keywords/tags/keys of length >= 4:
        // "~#shape"=0, "~:first"=1, "~:name"=2, "~:second"=3.
        let payload = r#"["^ ","~:a",["~#shape",["^ ","~:x",1]],"~:b",["^0",["^ ","~:x",2]],"~:first","~:name","~:second","^2"]"#;
        let tv = decode_str(payload).unwrap();
        assert_eq!(tv.get("second").unwrap(), &Tv::Kw("name".into()));
        assert!(matches!(tv.get("a"), Some(Tv::Tagged(t, _)) if t == "shape"));
        assert!(matches!(tv.get("b"), Some(Tv::Tagged(t, _)) if t == "shape"));
        assert_eq!(tv.get("b").unwrap().as_tagged().unwrap().1.get("x").unwrap(), &Tv::Int(2));
    }

    #[test]
    fn error_envelope_shape() {
        let e = error("validation", "weak-password", "password too weak");
        let encoded = encode_str(&e);
        assert!(encoded.contains(r#""~:type","~:validation""#));
        assert!(encoded.contains(r#""~:code","~:weak-password""#));
        assert!(encoded.contains(r#""~:hint","password too weak""#));
    }
}
