//! An OpenAPI spec loaded with the files its `$ref`s name (relative paths or addresses), and a
//! Swagger 2.0 spec made the shape of OpenAPI 3 first (definitions as `components/schemas`,
//! body and form parameters as `requestBody`, a response's `schema` as its content), so the
//! generator reads one shape.

use super::tree::{self, Node};

pub struct Doc {
    pub loc: String,
    pub root: Node,
}

pub struct Spec {
    pub docs: Vec<Doc>,
    pub sha: String,
}

fn refs<'n>(n: &'n Node, out: &mut Vec<&'n str>) {
    match n {
        Node::Obj(m) => {
            for (k, v) in m {
                match (k.as_str(), v) {
                    ("$ref", Node::Str(s)) => out.push(s),
                    _ => refs(v, out),
                }
            }
        }
        Node::Arr(a) => a.iter().for_each(|x| refs(x, out)),
        _ => {}
    }
}

impl Spec {
    pub fn load(source: &str) -> Result<Spec, String> {
        let bytes = tree::fetch(source)?;
        let sha = tree::sha256(&bytes);
        let text = String::from_utf8(bytes).map_err(|_| format!("{source}: not UTF-8 text"))?;
        let mut root = tree::parse(&text, source)?;
        if root.get("swagger").is_some() {
            root = swagger(&root);
        } else if root.get("openapi").is_none() {
            return Err(format!(
                "{source}: neither `openapi` nor `swagger` at its top: not an OpenAPI spec"
            ));
        }
        let mut spec = Spec {
            docs: vec![Doc {
                loc: source.to_string(),
                root,
            }],
            sha,
        };
        // the files the references name, and theirs, each once
        let mut i = 0;
        while i < spec.docs.len() {
            let mut found = Vec::new();
            refs(&spec.docs[i].root, &mut found);
            let files: Vec<String> = found
                .iter()
                .filter_map(|r| r.split('#').next().filter(|f| !f.is_empty()))
                .map(|f| tree::relative(&spec.docs[i].loc, f))
                .collect();
            for f in files {
                if spec.docs.iter().any(|d| d.loc == f) {
                    continue;
                }
                let bytes = tree::fetch(&f)?;
                let text = String::from_utf8(bytes).map_err(|_| format!("{f}: not UTF-8 text"))?;
                let root = tree::parse(&text, &f)?;
                spec.docs.push(Doc { loc: f, root });
            }
            i += 1;
        }
        Ok(spec)
    }

    pub fn root(&self) -> &Node {
        &self.docs[0].root
    }

    /// The document and the pointer a reference made in document `doc` is to.
    pub fn resolve(&self, doc: usize, r: &str) -> Result<(usize, String), String> {
        let (file, ptr) = r.split_once('#').unwrap_or((r, ""));
        let d = if file.is_empty() {
            doc
        } else {
            let loc = tree::relative(&self.docs[doc].loc, file);
            self.docs
                .iter()
                .position(|d| d.loc == loc)
                .ok_or(format!("`{r}`: {loc} was not read"))?
        };
        if self.docs[d].root.pointer(ptr).is_none() {
            return Err(format!("`{r}` is not in {}", self.docs[d].loc));
        }
        Ok((d, ptr.to_string()))
    }

    pub fn node(&self, doc: usize, ptr: &str) -> &Node {
        self.docs[doc].root.pointer(ptr).unwrap_or(&tree::NULL)
    }

    /// The node a value is, its references followed (at most a few times: a reference to a
    /// reference), with its document.
    pub fn follow<'s>(&'s self, doc: usize, n: &'s Node) -> (usize, &'s Node) {
        let (mut d, mut cur) = (doc, n);
        for _ in 0..16 {
            let Some(r) = cur.at("$ref").str() else { break };
            let Ok((nd, p)) = self.resolve(d, r) else {
                break;
            };
            d = nd;
            cur = self.node(nd, &p);
        }
        (d, cur)
    }

    /// The name of a schema that has one: `/components/schemas/x` (or a whole file of its own).
    pub fn schema_name(&self, doc: usize, ptr: &str) -> Option<String> {
        if let Some(name) = ptr.strip_prefix("/components/schemas/") {
            if !name.contains('/') {
                return Some(name.replace("~1", "/").replace("~0", "~"));
            }
        }
        if ptr.is_empty() && doc > 0 {
            let loc = &self.docs[doc].loc;
            let file = loc.rsplit('/').next().unwrap_or(loc);
            return Some(file.split('.').next().unwrap_or(file).to_string());
        }
        None
    }
}

// ---- Swagger 2.0 ----------------------------------------------------------------------------

fn obj(pairs: Vec<(&str, Node)>) -> Node {
    Node::Obj(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// The references of Swagger 2.0 written as OpenAPI 3's, `x-nullable` as `nullable`, a
/// `type: file` as a binary string.
fn rewrite(n: &Node) -> Node {
    match n {
        Node::Obj(m) => Node::Obj(
            m.iter()
                .map(|(k, v)| match (k.as_str(), v) {
                    ("$ref", Node::Str(s)) => (
                        k.clone(),
                        Node::Str(
                            s.replacen("#/definitions/", "#/components/schemas/", 1)
                                .replacen("#/parameters/", "#/components/parameters/", 1)
                                .replacen("#/responses/", "#/components/responses/", 1),
                        ),
                    ),
                    ("x-nullable", v) => ("nullable".into(), v.clone()),
                    ("type", Node::Str(t)) if t == "file" => {
                        ("type".into(), Node::Str("string".into()))
                    }
                    _ => (k.clone(), rewrite(v)),
                })
                .chain(
                    (n.at("type").str() == Some("file"))
                        .then(|| ("format".to_string(), Node::Str("binary".into()))),
                )
                .collect(),
        ),
        Node::Arr(a) => Node::Arr(a.iter().map(rewrite).collect()),
        other => other.clone(),
    }
}

/// A parameter of Swagger 2.0, its `$ref` followed.
fn param<'n>(root: &'n Node, p: &'n Node) -> &'n Node {
    match p.at("$ref").str() {
        Some(r) => r
            .strip_prefix('#')
            .and_then(|ptr| root.pointer(ptr))
            .unwrap_or(p),
        None => p,
    }
}

/// The schema of a form parameter: the parameter without what is not a schema's.
fn param_schema(p: &Node) -> Node {
    Node::Obj(
        p.entries()
            .iter()
            .filter(|(k, _)| !matches!(k.as_str(), "name" | "in" | "required" | "collectionFormat"))
            .cloned()
            .collect(),
    )
}

fn operation(root: &Node, item: &Node, op: &Node) -> Node {
    let consumes: Vec<String> = op
        .get("consumes")
        .or(root.get("consumes"))
        .map(|c| {
            c.items()
                .iter()
                .filter_map(|x| x.str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default(); // fallback: no consumes is JSON, below
    let produces = op
        .get("produces")
        .or(root.get("produces"))
        .and_then(|p| p.items().first())
        .and_then(Node::str)
        .unwrap_or("application/json")
        .to_string();
    let params: Vec<&Node> = item
        .at("parameters")
        .items()
        .iter()
        .chain(op.at("parameters").items())
        .map(|p| param(root, p))
        .collect();
    let mut out: Vec<(String, Node)> = op
        .entries()
        .iter()
        .filter(|(k, _)| {
            !matches!(
                k.as_str(),
                "parameters" | "responses" | "consumes" | "produces"
            )
        })
        .cloned()
        .collect();
    let kept: Vec<Node> = params
        .iter()
        .filter(|p| !matches!(p.at("in").str(), Some("body" | "formData")))
        .map(|p| (*p).clone())
        .collect();
    out.push(("parameters".into(), Node::Arr(kept)));
    let json = consumes
        .iter()
        .find(|c| c.contains("json"))
        .cloned()
        .unwrap_or("application/json".into());
    if let Some(body) = params.iter().find(|p| p.at("in").str() == Some("body")) {
        let content = obj(vec![(
            json.as_str(),
            obj(vec![("schema", body.at("schema").clone())]),
        )]);
        out.push(("requestBody".into(), obj(vec![("content", content)])));
    }
    let form: Vec<&&Node> = params
        .iter()
        .filter(|p| p.at("in").str() == Some("formData"))
        .collect();
    if !form.is_empty() {
        let multipart = consumes.iter().any(|c| c == "multipart/form-data")
            || form.iter().any(|p| p.at("type").str() == Some("file"));
        let kind = if multipart {
            "multipart/form-data"
        } else {
            "application/x-www-form-urlencoded"
        };
        let props = Node::Obj(
            form.iter()
                .map(|p| (p.at("name").text(), param_schema(p)))
                .collect(),
        );
        let required = Node::Arr(
            form.iter()
                .filter(|p| p.at("required").is_true())
                .map(|p| p.at("name").clone())
                .collect(),
        );
        let schema = obj(vec![
            ("type", Node::Str("object".into())),
            ("properties", props),
            ("required", required),
        ]);
        let content = obj(vec![(kind, obj(vec![("schema", schema)]))]);
        out.push(("requestBody".into(), obj(vec![("content", content)])));
    }
    let responses = Node::Obj(
        op.at("responses")
            .entries()
            .iter()
            .map(|(code, r)| {
                let r = param(root, r);
                let mut pairs = vec![("description", r.at("description").clone())];
                if let Some(s) = r.get("schema") {
                    pairs.push((
                        "content",
                        obj(vec![(produces.as_str(), obj(vec![("schema", s.clone())]))]),
                    ));
                }
                (code.clone(), obj(pairs))
            })
            .collect(),
    );
    out.push(("responses".into(), responses));
    Node::Obj(out)
}

/// A Swagger 2.0 spec in the shape of OpenAPI 3.
fn swagger(root: &Node) -> Node {
    let paths = Node::Obj(
        root.at("paths")
            .entries()
            .iter()
            .map(|(path, item)| {
                let ops = item
                    .entries()
                    .iter()
                    .filter(|(k, _)| k != "parameters")
                    .map(|(m, op)| (m.clone(), operation(root, item, op)))
                    .collect();
                (path.clone(), Node::Obj(ops))
            })
            .collect(),
    );
    let converted = obj(vec![
        ("openapi", Node::Str("3.0.0".into())),
        ("info", root.at("info").clone()),
        ("tags", root.at("tags").clone()),
        ("paths", paths),
        (
            "components",
            obj(vec![
                ("schemas", root.at("definitions").clone()),
                ("parameters", root.at("parameters").clone()),
                ("responses", root.at("responses").clone()),
            ]),
        ),
    ]);
    rewrite(&converted)
}
