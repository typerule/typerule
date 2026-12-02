//! What a transaction keeps to explain itself (docs/reference/storage.md, "Why a value is
//! what it is"): who wrote each field (`Store::origins`), what was asked without its values
//! (`Interp::request`), the seed of the values drawn and the code that ran. Its summary goes in
//! the commit, in its hash; the values asked stay beside it, out of the hash, until the record
//! they were about is erased.

use super::*;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// A fingerprint of a project's code: the SHA-256 of its sources (path and text, in order of
/// path), 12 hexadecimal digits. Two transactions with the same one ran the same code.
pub fn code_fingerprint<'a>(sources: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut files: Vec<(&str, &str)> = sources.into_iter().collect();
    files.sort();
    let mut h = Sha256::new();
    for (path, text) in files {
        h.update(path.as_bytes());
        h.update([0]);
        h.update(text.as_bytes());
        h.update([0]);
    }
    h.finalize()[..6]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

impl<'m> Interp<'m> {
    /// The seed of the transaction starting: from the engine's secret, its number and its clock.
    pub(super) fn next_seed(&self) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(self.seed_key);
        h.update(self.store.tx.to_be_bytes());
        h.update(self.clock.and_utc().timestamp().to_be_bytes());
        h.finalize().into()
    }

    /// What the commit keeps to explain the transaction: `{"origins": …, "request": …,
    /// "params": "<sha256>", "seed": "<hex>", "code": "<fingerprint>"}`, the keys there are.
    /// Origins: `{"all": "<origin>"}` when one cause wrote everything, else origin → the
    /// fields it wrote (`"12.total"`).
    pub(crate) fn summary(&self) -> String {
        let mut by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        for ((id, field), origin) in &self.store.origins {
            by.entry(origin).or_default().push(format!("{id}.{field}"));
        }
        let mut out = serde_json::Map::new();
        if by.len() == 1 {
            let only = by.keys().next().copied().unwrap_or_default(); // fallback: never, one key
            out.insert("origins".into(), serde_json::json!({ "all": only }));
        } else if !by.is_empty() {
            let mut m = serde_json::Map::new();
            for (origin, mut fields) in by {
                fields.sort_by(|a, b| natural(a).cmp(&natural(b)));
                m.insert(origin.to_string(), serde_json::json!(fields));
            }
            out.insert("origins".into(), serde_json::Value::Object(m));
        }
        if let Some(r) = &self.request {
            out.insert("request".into(), r.shape.clone());
            let digest: String = Sha256::digest(r.params.to_string().as_bytes())
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            out.insert("params".into(), serde_json::json!(digest));
        }
        if self.draws > 0 {
            let seed: String = self.seed.iter().map(|b| format!("{b:02x}")).collect();
            out.insert("seed".into(), serde_json::json!(seed));
        }
        if let Some(c) = &self.code {
            out.insert("code".into(), serde_json::json!(c.to_string()));
        }
        serde_json::Value::Object(out).to_string()
    }
}

/// `"12.total"` in order of record, then field.
fn natural(s: &str) -> (u64, &str) {
    match s.split_once('.') {
        Some((id, f)) => (id.parse().unwrap_or(u64::MAX), f), // fallback: never, ids are numbers
        None => (u64::MAX, s),
    }
}

/// What a transaction did, step by step, while it runs (`Interp::recorder`): the actions and
/// reactions with what each wrote (old → new), the automatic transitions and the conditions
/// that turned true, the events emitted, and how it ended. Nothing is kept when there is none.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub struct Recorder {
    pub steps: Vec<Step>,
    #[serde(skip)]
    depth: usize,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Step {
    pub depth: usize,
    /// transaction, action, reaction, automatic, becomes, emit, default, writes, ok, error
    pub kind: &'static str,
    pub text: String,
    /// the fields it wrote: `Order#12.total: 10.00 EUR → 12.00 EUR`
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<String>,
    /// the cause it ran as (its writes are those of this origin)
    #[serde(skip)]
    origin: Option<String>,
}

impl Recorder {
    /// The steps as an indented tree.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for s in &self.steps {
            let pad = "  ".repeat(s.depth);
            let mark = match s.kind {
                "error" => "✕ ",
                "ok" => "✓ ",
                "becomes" | "automatic" => "↳ ",
                "emit" => "→ ",
                _ => "",
            };
            out.push_str(&format!("{pad}{mark}{}\n", s.text));
            for w in &s.writes {
                out.push_str(&format!("{pad}    {w}\n"));
            }
        }
        out
    }
}

fn kind_of(desc: &str) -> &'static str {
    if desc.starts_with("on ") || desc.starts_with("before ") {
        "reaction"
    } else if desc.ends_with("(automatic)") {
        "automatic"
    } else if desc.starts_with("default ") {
        "default"
    } else if desc.contains('.') && !desc.contains(' ') {
        "action"
    } else {
        "transaction"
    }
}

impl<'m> Interp<'m> {
    /// A step, when recording.
    pub(crate) fn record(&mut self, kind: &'static str, text: impl FnOnce(&mut Self) -> String) {
        if self.recorder.is_none() {
            return;
        }
        let text = text(self);
        if let Some(r) = &mut self.recorder {
            r.steps.push(Step {
                depth: r.depth,
                kind,
                text,
                writes: Vec::new(),
                origin: None,
            });
        }
    }

    /// The code of `desc` starts running (`with_cause`): a step, and what it does under it.
    pub(super) fn record_enter(&mut self, desc: &str) {
        if let Some(r) = &mut self.recorder {
            let kind = kind_of(desc);
            let text = if kind == "action" {
                format!("{desc}()")
            } else {
                desc.to_string()
            };
            r.steps.push(Step {
                depth: r.depth,
                kind,
                text,
                writes: Vec::new(),
                origin: Some(desc.to_string()),
            });
            r.depth += 1;
        }
    }

    pub(super) fn record_leave(&mut self) {
        if let Some(r) = &mut self.recorder {
            r.depth = r.depth.saturating_sub(1);
        }
    }

    /// The transaction ends: its writes under the step that made each, and how it ended.
    pub(super) fn record_end(&mut self, error: Option<&str>) {
        if self.recorder.is_none() {
            return;
        }
        let tx = self.store.tx;
        let mut writes: Vec<(String, Id, String, String)> = Vec::new();
        let mut keys: Vec<(Id, Rc<str>)> = self.store.origins.keys().cloned().collect();
        keys.sort();
        for (id, field) in keys {
            let origin = self.store.origins[&(id, field.clone())].to_string();
            let ent = self.ent_of(id).to_string();
            let (old, new) = match self.store.records.get(&id) {
                Some(r) => {
                    let old = r
                        .history
                        .iter()
                        .rev()
                        .find(|(t, f, _)| *t < tx && **f == *field)
                        .map(|(_, _, v)| v.to_string());
                    let created = r.created_tx == tx;
                    (
                        if created { None } else { old },
                        r.fields.get(&*field).map(|v| v.to_string()),
                    )
                }
                None => (None, None),
            };
            let line = match old {
                Some(o) => format!(
                    "{ent}#{id}.{field}: {o} → {}",
                    new.unwrap_or_else(|| "none".into())
                ),
                None => format!(
                    "{ent}#{id}.{field} = {}",
                    new.unwrap_or_else(|| "none".into())
                ),
            };
            writes.push((origin, id, field.to_string(), line));
        }
        let Some(r) = &mut self.recorder else { return };
        let start = r
            .steps
            .iter()
            .rposition(|s| s.kind == "transaction")
            .unwrap_or(0); // fallback: a recording that began inside a transaction attaches from its start
                           // the data a test starts from (seeds, fixtures) is not what it explains
        let what = r.steps.get(start).map_or("", |s| s.text.as_str());
        if what == "setup" || what.starts_with("fixture ") || what.starts_with("seed") {
            r.steps.truncate(start);
            r.depth = 0;
            return;
        }
        for (origin, _, _, line) in writes {
            // the defaults of the records made, together
            let origin = if origin.starts_with("default ") {
                "defaults".to_string()
            } else {
                origin
            };
            match r.steps[start..]
                .iter_mut()
                .rev()
                .find(|s| s.origin.as_deref() == Some(origin.as_str()))
            {
                Some(s) => s.writes.push(line),
                None => r.steps.push(Step {
                    depth: 1,
                    kind: "writes",
                    text: origin.clone(),
                    writes: vec![line],
                    origin: Some(origin),
                }),
            }
        }
        r.steps.push(Step {
            depth: 1,
            kind: if error.is_some() { "error" } else { "ok" },
            text: match error {
                Some(e) => e.to_string(),
                None => "committed".into(),
            },
            writes: Vec::new(),
            origin: None,
        });
        r.depth = 0;
    }
}

impl Step {
    pub(super) fn transaction(what: String) -> Step {
        Step {
            depth: 0,
            kind: "transaction",
            text: what.clone(),
            writes: Vec::new(),
            origin: Some(what),
        }
    }
}
