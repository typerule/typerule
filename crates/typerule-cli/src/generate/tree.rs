//! The documents a generator reads (an OpenAPI spec, a GraphQL introspection result), JSON or
//! YAML, as a tree that keeps the order of the keys: the generated fields follow the spec.

use serde::de::{Deserialize, Deserializer, MapAccess, SeqAccess, Visitor};
use sha2::{Digest, Sha256};
use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Null,
    Bool(bool),
    /// a number as written: its text
    Num(String),
    Str(String),
    Arr(Vec<Node>),
    Obj(Vec<(String, Node)>),
}

pub static NULL: Node = Node::Null;

impl Node {
    pub fn get(&self, key: &str) -> Option<&Node> {
        match self {
            Node::Obj(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value of a key, `null` when there is none.
    pub fn at(&self, key: &str) -> &Node {
        self.get(key).unwrap_or(&NULL)
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Node::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_true(&self) -> bool {
        matches!(self, Node::Bool(true))
    }

    pub fn items(&self) -> &[Node] {
        match self {
            Node::Arr(a) => a,
            _ => &[],
        }
    }

    pub fn entries(&self) -> &[(String, Node)] {
        match self {
            Node::Obj(m) => m,
            _ => &[],
        }
    }

    /// The node at a JSON pointer (`/components/schemas/x`), `~1` and `~0` unescaped.
    pub fn pointer(&self, p: &str) -> Option<&Node> {
        if p.is_empty() {
            return Some(self);
        }
        let mut cur = self;
        for raw in p.strip_prefix('/')?.split('/') {
            let k = raw.replace("~1", "/").replace("~0", "~");
            cur = match cur {
                Node::Obj(_) => cur.get(&k)?,
                Node::Arr(a) => a.get(k.parse::<usize>().ok()?)?, // fallback: a key that is not an index is not in a list
                _ => return None,
            };
        }
        Some(cur)
    }

    /// The value as text, for a comment: a string as it is, anything else as written.
    pub fn text(&self) -> String {
        match self {
            Node::Null => "null".into(),
            Node::Bool(b) => b.to_string(),
            Node::Num(n) => n.clone(),
            Node::Str(s) => s.clone(),
            Node::Arr(_) | Node::Obj(_) => "…".into(),
        }
    }
}

struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }
    fn visit_unit<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_none<E>(self) -> Result<Node, E> {
        Ok(Node::Null)
    }
    fn visit_bool<E>(self, b: bool) -> Result<Node, E> {
        Ok(Node::Bool(b))
    }
    fn visit_i64<E>(self, n: i64) -> Result<Node, E> {
        Ok(Node::Num(n.to_string()))
    }
    fn visit_u64<E>(self, n: u64) -> Result<Node, E> {
        Ok(Node::Num(n.to_string()))
    }
    fn visit_f64<E>(self, n: f64) -> Result<Node, E> {
        Ok(Node::Num(n.to_string()))
    }
    fn visit_str<E>(self, s: &str) -> Result<Node, E> {
        Ok(Node::Str(s.to_string()))
    }
    fn visit_string<E>(self, s: String) -> Result<Node, E> {
        Ok(Node::Str(s))
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Node, A::Error> {
        let mut out = Vec::new();
        while let Some(v) = seq.next_element::<Node>()? {
            out.push(v);
        }
        Ok(Node::Arr(out))
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let mut out: Vec<(String, Node)> = Vec::new();
        while let Some(k) = map.next_key::<Key>()? {
            let v = map.next_value::<Node>()?;
            // a key written twice: the last one, as JSON readers do
            if let Some(i) = out.iter().position(|(x, _)| *x == k.0) {
                out.remove(i);
            }
            out.push((k.0, v));
        }
        Ok(Node::Obj(out))
    }
}

impl<'de> Deserialize<'de> for Node {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Node, D::Error> {
        d.deserialize_any(NodeVisitor)
    }
}

/// A key of a mapping: YAML's may be numbers or booleans (`200:` of the responses).
struct Key(String);

impl<'de> Deserialize<'de> for Key {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Key, D::Error> {
        match Node::deserialize(d)? {
            Node::Str(s) | Node::Num(s) => Ok(Key(s)),
            Node::Bool(b) => Ok(Key(b.to_string())),
            Node::Null => Ok(Key("null".into())),
            _ => Err(serde::de::Error::custom(
                "a key that is a list or a mapping",
            )),
        }
    }
}

/// A document read from its text: JSON when it starts with `{` or `[`, YAML otherwise.
pub fn parse(text: &str, what: &str) -> Result<Node, String> {
    let t = text.trim_start_matches('\u{feff}').trim_start();
    if t.starts_with('{') || t.starts_with('[') {
        serde_json::from_str(t).map_err(|e| format!("{what}: not JSON: {e}"))
    } else {
        serde_yaml::from_str(t).map_err(|e| format!("{what}: not YAML: {e}"))
    }
}

/// The bytes of a file or of an `https://` address.
pub fn fetch(source: &str) -> Result<Vec<u8>, String> {
    if source.starts_with("https://") || source.starts_with("http://") {
        crate::http::get_bytes(source)
    } else {
        std::fs::read(source).map_err(|e| format!("{source}: {e}"))
    }
}

pub fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A reference relative to the document it is in: a path next to a file, an address next to
/// an address.
pub fn relative(base: &str, file: &str) -> String {
    if file.starts_with("https://") || file.starts_with("http://") || file.starts_with('/') {
        return file.to_string();
    }
    match base.rfind('/') {
        Some(i) => format!("{}/{file}", &base[..i]),
        None => file.to_string(),
    }
}
