//! Connectors (beta): packages of TypeRule code for another system (Stripe, Shopify), vendored in
//! the project's folder `connectors/<alias>/` and pinned by `typerule.lock`.
//!
//! ```toml
//! [connectors]
//! stripe  = "1.0"                                                  # the registry: >= 1.0, < 2
//! dhl     = { git = "https://github.com/acme/typerule-dhl", tag = "v1.4.0" }
//! mine    = { path = "../connectors/my-erp" }
//! ```
//!
//! This module reads what a project declares (`[connectors]`), what a connector is
//! (`connector.toml`: its connection, its settings), the lock, and the hash of a vendored
//! folder; `verify` says whether the folders are still what the lock pinned. Fetching and
//! vendoring are the CLI's (`typerule connectors update`).

use crate::manifest::VarType;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};

/// The folder of the vendored connectors, at the project's root.
pub const DIR: &str = "connectors";
/// The lock, at the project's root.
pub const LOCK: &str = "typerule.lock";
/// The description of a connector, at its root.
pub const PACKAGE: &str = "connector.toml";
/// What `verify` asks for when the folders and the lock disagree.
pub const FIX: &str = "run `typerule connectors update`";

/// A connector of `[connectors]`: the alias the code imports it by, and where it comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Declared {
    pub alias: String,
    pub source: Source,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// the official registry: a name and a requirement of semver (`1.0`: >= 1.0, < 2)
    Registry { name: String, req: String },
    Git {
        url: String,
        tag: Option<String>,
        rev: Option<String>,
        subdir: Option<String>,
    },
    /// a folder, relative to the project (a connector being written)
    Path { path: String },
}

impl Source {
    /// How the lock writes where a connector came from, without what pins it (the commit).
    pub fn locked_prefix(&self) -> String {
        match self {
            Source::Registry { .. } => "registry+".into(),
            Source::Git {
                url,
                tag,
                rev,
                subdir,
            } => {
                let mut q = Vec::new();
                if let Some(t) = tag {
                    q.push(format!("tag={t}"));
                }
                if let Some(r) = rev {
                    q.push(format!("rev={r}"));
                }
                if let Some(s) = subdir {
                    q.push(format!("subdir={s}"));
                }
                format!("git+{url}?{}#", q.join("&"))
            }
            Source::Path { path } => format!("path+{path}"),
        }
    }

    /// As a person reads it.
    pub fn describe(&self) -> String {
        match self {
            Source::Registry { name, req } => format!("{name} {req} from the registry"),
            Source::Git { url, tag, rev, .. } => format!(
                "{url} at {}",
                tag.as_deref().or(rev.as_deref()).unwrap_or("?")
            ),
            Source::Path { path } => format!("the folder {path}"),
        }
    }
}

/// An alias: what the code imports a connector by (`from connectors.stripe.events import …`).
pub fn is_alias(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_lowercase())
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// The name of a connector: lower case letters, digits and `-`.
pub fn is_name(n: &str) -> bool {
    n.starts_with(|c: char| c.is_ascii_lowercase())
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The alias a connector gets when none is given: its name, with `_` for `-`.
pub fn alias_of(name: &str) -> String {
    name.replace('-', "_")
}

/// The variable of a setting of a connection: `payments` and `api_key` → `PAYMENTS__API_KEY`.
pub fn setting_var(connection: &str, setting: &str) -> String {
    format!(
        "{}__{}",
        connection.to_ascii_uppercase(),
        setting.to_ascii_uppercase()
    )
}

/// The variable whose value is the refresh token of a connection with the user's consent,
/// given elsewhere (the cloud's Connections): `SHOP__OAUTH2_REFRESH_TOKEN`.
pub fn refresh_token_var(connection: &str) -> String {
    format!("{}__OAUTH2_REFRESH_TOKEN", connection.to_ascii_uppercase())
}

/// The variable whose value is the access token of a connection with the user's consent,
/// given elsewhere by a provider that gives no refresh token (Shopify's offline token): used as
/// it is, `SHOP__OAUTH2_ACCESS_TOKEN`.
pub fn access_token_var(connection: &str) -> String {
    format!("{}__OAUTH2_ACCESS_TOKEN", connection.to_ascii_uppercase())
}

/// The connectors of a typerule.toml (`[connectors]`), or what is wrong with them.
pub fn declared(doc: &toml::Table) -> Result<Vec<Declared>, String> {
    let Some(v) = doc.get("connectors") else {
        return Ok(Vec::new());
    };
    let t = v
        .as_table()
        .ok_or("typerule.toml: [connectors] is a table of connectors (`stripe = \"1.0\"`)")?;
    let mut out = Vec::new();
    for (alias, v) in t {
        let at = format!("typerule.toml, [connectors] {alias}");
        if !is_alias(alias) {
            return Err(format!("{at}: an alias is in lower case letters, digits and `_` (`stripe`, `my_erp`): the code imports by it (`from connectors.{}.… import …`)", alias_of(&alias.to_ascii_lowercase())));
        }
        let source = match v {
            toml::Value::String(req) => Source::Registry {
                name: alias.replace('_', "-"),
                req: requirement(&at, req)?,
            },
            toml::Value::Table(d) => {
                for k in d.keys() {
                    if !["version", "name", "git", "tag", "rev", "subdir", "path"]
                        .contains(&k.as_str())
                    {
                        return Err(format!("{at}: `{k}` is not a key of a connector (version and name, git with tag or rev and subdir, or path)"));
                    }
                }
                let text = |k: &str| -> Result<Option<String>, String> {
                    match d.get(k) {
                        None => Ok(None),
                        Some(toml::Value::String(s)) if !s.trim().is_empty() => {
                            Ok(Some(s.trim().to_string()))
                        }
                        Some(_) => Err(format!("{at}: {k} is text")),
                    }
                };
                let kinds = ["version", "git", "path"]
                    .iter()
                    .filter(|k| d.contains_key(**k))
                    .count();
                if kinds != 1 {
                    return Err(format!("{at}: a connector comes from one place: `version` (the registry), `git` (a repository, with `tag` or `rev`) or `path` (a folder)"));
                }
                if let Some(req) = text("version")? {
                    for k in ["tag", "rev", "subdir"] {
                        if d.contains_key(k) {
                            return Err(format!("{at}: {k} goes with `git`"));
                        }
                    }
                    let name = match text("name")? {
                        Some(n) if is_name(&n) => n,
                        Some(n) => {
                            return Err(format!(
                                "{at}: `{n}` is not the name of a connector (lower case letters, digits and `-`)"
                            ))
                        }
                        None => alias.replace('_', "-"),
                    };
                    Source::Registry {
                        name,
                        req: requirement(&at, &req)?,
                    }
                } else if let Some(url) = text("git")? {
                    if d.contains_key("name") {
                        return Err(format!(
                            "{at}: name goes with `version`: a repository names its connector in its connector.toml"
                        ));
                    }
                    let (tag, rev) = (text("tag")?, text("rev")?);
                    if tag.is_some() == rev.is_some() {
                        return Err(format!("{at}: a repository is pinned by one of `tag` (\"v1.4.0\") or `rev` (a commit)"));
                    }
                    let subdir = text("subdir")?;
                    if let Some(s) = &subdir {
                        if s.starts_with('/') || s.split('/').any(|p| p == "..") {
                            return Err(format!(
                                "{at}: subdir is a folder inside the repository (`dhl`)"
                            ));
                        }
                    }
                    Source::Git {
                        url,
                        tag,
                        rev,
                        subdir,
                    }
                } else {
                    for k in ["name", "tag", "rev", "subdir"] {
                        if d.contains_key(k) {
                            return Err(format!("{at}: {k} does not go with `path`"));
                        }
                    }
                    Source::Path {
                        path: text("path")?.ok_or(format!("{at}: path is text"))?,
                    }
                }
            }
            _ => {
                return Err(format!(
                    "{at}: a connector is a version of the registry (`\"1.0\"`), or a table: `{{ git = \"…\", tag = \"v1.4.0\" }}`, `{{ path = \"…\" }}`"
                ))
            }
        };
        out.push(Declared {
            alias: alias.clone(),
            source,
        });
    }
    Ok(out)
}

fn requirement(at: &str, req: &str) -> Result<String, String> {
    semver::VersionReq::parse(req.trim()).map_err(|_| {
        format!("{at}: `{req}` is not a requirement of versions (`1.0`, `^1.2`, `>=1.2, <2`)")
    })?;
    Ok(req.trim().to_string())
}

/// Whether `version` satisfies the requirement `req` (both checked when read).
pub fn satisfies(req: &str, version: &str) -> bool {
    match (
        semver::VersionReq::parse(req),
        semver::Version::parse(version),
    ) {
        (Ok(r), Ok(v)) => r.matches(&v),
        _ => false,
    }
}

// ---- connector.toml ------------------------------------------------------------------------

/// A setting of a connector: what a user fills in for each connection of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettingDecl {
    pub name: String,
    pub ty: VarType,
    pub title: Option<String>,
    pub description: Option<String>,
    pub secret: bool,
    pub default: Option<String>,
    /// the value in tests (`typerule test`, `typerule connectors test`)
    pub test: Option<String>,
    /// `multiline = true`: its value has several lines (a PEM, a key file), a text area in
    /// the console
    pub multiline: bool,
}

/// What a connector's `connector.toml` says.
#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub name: String,
    pub version: String,
    pub title: Option<String>,
    pub description: Option<String>,
    /// the version of the provider's API it speaks
    pub api: Option<String>,
    pub docs: Option<String>,
    /// `[connection]`: the keys of a connection of it, `{ setting = "x" }` and `{x}` included
    pub connection: toml::Table,
    pub settings: Vec<SettingDecl>,
    /// `[oauth2] provider`: the cloud signs in with TypeRule's own app of this provider
    pub oauth2_provider: Option<String>,
    /// `exports = ["generated.objects", "events"]`: the modules whose declarations a project
    /// imports from the connector itself (`from connectors.stripe import StripeCharge`)
    pub exports: Vec<String>,
}

impl Package {
    pub fn setting(&self, name: &str) -> Option<&SettingDecl> {
        self.settings.iter().find(|s| s.name == name)
    }
}

/// The connector in the folder `dir`.
pub fn read_package(dir: &Path) -> Result<Package, String> {
    let file = dir.join(PACKAGE);
    let text = std::fs::read_to_string(&file)
        .map_err(|e| format!("{}: {e} (a connector has a connector.toml)", file.display()))?;
    parse_package(&text)
}

/// The connector a `connector.toml` describes.
pub fn parse_package(text: &str) -> Result<Package, String> {
    let at = "connector.toml";
    let doc: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| format!("{at}: {}", e.message()))?;
    for k in doc.keys() {
        if !["connector", "connection", "settings", "oauth2"].contains(&k.as_str()) {
            return Err(format!(
                "{at}: [{k}] is not a section of a connector ([connector], [connection], [settings.<name>], [oauth2])"
            ));
        }
    }
    let c = doc
        .get("connector")
        .and_then(|c| c.as_table())
        .ok_or(format!("{at}: [connector] says its name and version"))?;
    let text_of = |t: &toml::Table, k: &str, at: &str| -> Result<Option<String>, String> {
        match t.get(k) {
            None => Ok(None),
            Some(toml::Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("{at}: {k} is text")),
        }
    };
    let at_c = format!("{at}, [connector]");
    for k in c.keys() {
        if ![
            "name",
            "version",
            "title",
            "description",
            "api",
            "docs",
            "exports",
        ]
        .contains(&k.as_str())
        {
            return Err(format!(
                "{at_c}: `{k}` is not a key of a connector (name, version, title, description, api, docs, exports)"
            ));
        }
    }
    let mut exports = Vec::new();
    if let Some(e) = c.get("exports") {
        let bad = || {
            format!("{at_c}: exports is a list of its modules, as a project imports them after `connectors.<alias>.`: `exports = [\"generated.objects\", \"events\"]`")
        };
        for m in e.as_array().ok_or_else(bad)? {
            let m = m.as_str().ok_or_else(bad)?;
            if m.is_empty() || !m.split('.').all(is_alias) {
                return Err(bad());
            }
            if exports.iter().any(|x| x == m) {
                return Err(format!("{at_c}: `{m}` is exported twice"));
            }
            exports.push(m.to_string());
        }
    }
    let name = text_of(c, "name", &at_c)?.ok_or(format!("{at_c}: name is needed"))?;
    if !is_name(&name) {
        return Err(format!(
            "{at_c}: `{name}` is not the name of a connector (lower case letters, digits and `-`)"
        ));
    }
    let version = text_of(c, "version", &at_c)?.ok_or(format!("{at_c}: version is needed"))?;
    if semver::Version::parse(&version).is_err() {
        return Err(format!(
            "{at_c}: `{version}` is not a version (semver: `1.2.0`)"
        ));
    }
    let mut settings = Vec::new();
    if let Some(s) = doc.get("settings") {
        let s = s.as_table().ok_or(format!(
            "{at}: [settings] is a table of settings ([settings.<name>])"
        ))?;
        for (n, d) in s {
            settings.push(setting(n, d)?);
        }
    }
    let connection = doc
        .get("connection")
        .and_then(|c| c.as_table())
        .ok_or(format!(
            "{at}: [connection] says what a connection of it is (kind, url, …)"
        ))?
        .clone();
    if !connection.contains_key("kind") {
        return Err(format!("{at}, [connection]: kind is needed"));
    }
    for (k, v) in &connection {
        let here = format!("{at}, [connection] {k}");
        match v {
            toml::Value::String(s) => {
                for p in placeholders(s) {
                    if !settings.iter().any(|x| x.name == p) {
                        return Err(format!("{here}: `{{{p}}}` names no setting of [settings]"));
                    }
                }
            }
            // a table of values (`headers`, `oauth2_token_params`, `request_signed_fields`): each
            // written, a list, or one of [settings]
            toml::Value::Table(t) if TABLES.contains(&k.as_str()) => {
                for v in t.values() {
                    value_ok(&here, v, &settings, true).map_err(|e| {
                        if k == "headers" {
                            format!("{here}: a header's value is text written here, or `{{ setting = \"<name>\" }}`")
                        } else {
                            e
                        }
                    })?;
                }
            }
            toml::Value::Array(_) => value_ok(&here, v, &settings, false)?,
            toml::Value::Table(t) => {
                let ok = t.len() == 1
                    && t.get("setting")
                        .and_then(|s| s.as_str())
                        .is_some_and(|s| settings.iter().any(|x| x.name == s));
                if !ok {
                    return Err(format!(
                        "{here}: a value is written, or `{{ setting = \"<name>\" }}`, one of [settings]"
                    ));
                }
            }
            toml::Value::Integer(_) | toml::Value::Boolean(_) => {}
            _ => {
                return Err(format!(
                    "{here}: a value is written, or `{{ setting = \"<name>\" }}`, one of [settings]"
                ))
            }
        }
    }
    let oauth2_provider = match doc.get("oauth2") {
        None => None,
        Some(o) => {
            let o = o
                .as_table()
                .ok_or(format!("{at}: [oauth2] is a table (provider)"))?;
            for k in o.keys() {
                if k != "provider" {
                    return Err(format!("{at}, [oauth2]: `{k}` is not a key (provider)"));
                }
            }
            text_of(o, "provider", &format!("{at}, [oauth2]"))?
        }
    };
    Ok(Package {
        name,
        version,
        title: text_of(c, "title", &at_c)?,
        description: text_of(c, "description", &at_c)?,
        api: text_of(c, "api", &at_c)?,
        docs: text_of(c, "docs", &at_c)?,
        connection,
        settings,
        oauth2_provider,
        exports,
    })
}

fn setting(name: &str, decl: &toml::Value) -> Result<SettingDecl, String> {
    let at = format!("connector.toml, [settings.{name}]");
    if !is_alias(name) {
        return Err(format!(
            "{at}: a setting's name is in lower case letters, digits and `_` (`api_key`)"
        ));
    }
    let t = decl
        .as_table()
        .ok_or(format!("{at}: a setting is a table (type, title, …)"))?;
    for k in t.keys() {
        if ![
            "type",
            "title",
            "description",
            "secret",
            "default",
            "test",
            "multiline",
        ]
        .contains(&k.as_str())
        {
            return Err(format!(
                "{at}: `{k}` is not a key of a setting (type, title, description, secret, default, test, multiline)"
            ));
        }
    }
    let ty = match t.get("type").map(|v| v.as_str()) {
        None | Some(Some("Text")) => VarType::Text,
        Some(Some("Integer")) => VarType::Integer,
        Some(Some("Decimal")) => VarType::Decimal,
        Some(Some("Boolean")) => VarType::Boolean,
        Some(_) => {
            return Err(format!(
                "{at}: the type is one of Text, Integer, Decimal, Boolean"
            ))
        }
    };
    let secret = match t.get("secret") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or(format!("{at}: secret is true or false"))?,
    };
    let multiline = match t.get("multiline") {
        None => false,
        Some(v) => v
            .as_bool()
            .ok_or(format!("{at}: multiline is true or false"))?,
    };
    if multiline && !matches!(ty, VarType::Text) {
        return Err(format!("{at}: a value of several lines is text"));
    }
    let single = |k: &str| -> Result<Option<String>, String> {
        Ok(match t.get(k) {
            None => None,
            Some(toml::Value::String(s)) => Some(s.clone()),
            Some(toml::Value::Integer(i)) => Some(i.to_string()),
            Some(toml::Value::Float(f)) => Some(f.to_string()),
            Some(toml::Value::Boolean(b)) => Some(b.to_string()),
            Some(_) => return Err(format!("{at}: the {k} is a single value")),
        })
    };
    let default = single("default")?;
    let test = single("test")?;
    if secret && default.is_some() {
        return Err(format!(
            "{at}: a secret has no default (the connector is in the project's repository)"
        ));
    }
    for (k, v) in [("default", &default), ("test", &test)] {
        if let Some(v) = v {
            if !ty.accepts(v) {
                return Err(format!("{at}: the {k} `{v}` is not a {}", ty.name()));
            }
        }
    }
    let text = |k: &str| -> Result<Option<String>, String> {
        match t.get(k) {
            None => Ok(None),
            Some(toml::Value::String(s)) => Ok(Some(s.clone())),
            Some(_) => Err(format!("{at}: the {k} is text")),
        }
    };
    Ok(SettingDecl {
        name: name.to_string(),
        ty,
        title: text("title")?,
        description: text("description")?,
        secret,
        default,
        test,
        multiline,
    })
}

/// The keys of `[connection]` that are tables of values.
pub const TABLES: &[&str] = &[
    "headers",
    "oauth2_token_params",
    "oauth2_userinfo_values",
    "request_signed_fields",
];

/// A value inside a table or a list of `[connection]`: text (its placeholders settings), a list
/// of text, and in a table `{ setting = "<name>" }`.
fn value_ok(
    here: &str,
    v: &toml::Value,
    settings: &[SettingDecl],
    in_table: bool,
) -> Result<(), String> {
    match v {
        toml::Value::String(s) => {
            for p in placeholders(s) {
                if !settings.iter().any(|x| x.name == p) {
                    return Err(format!("{here}: `{{{p}}}` names no setting of [settings]"));
                }
            }
            Ok(())
        }
        toml::Value::Array(a) if a.iter().all(|x| x.is_str()) => Ok(()),
        toml::Value::Table(t)
            if in_table
                && t.len() == 1
                && t.get("setting")
                    .and_then(|s| s.as_str())
                    .is_some_and(|s| settings.iter().any(|x| x.name == s)) =>
        {
            Ok(())
        }
        _ => Err(format!(
            "{here}: a value is written, a list of text, or `{{ setting = \"<name>\" }}`, one of [settings]"
        )),
    }
}

/// The settings a written value names: `https://{store}.myshopify.com` → `store`.
pub fn placeholders(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let after = &rest[i + 1..];
        match after.find('}') {
            Some(j) if is_alias(&after[..j]) => {
                out.push(after[..j].to_string());
                rest = &after[j + 1..];
            }
            _ => rest = after,
        }
    }
    out
}

// ---- the vendored folders and the lock -----------------------------------------------------

/// The files of a connector's folder, relative to it and sorted: everything but the names that
/// start with `.` (`.git`, `.DS_Store`).
pub fn files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
        let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        for e in entries {
            let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
            let p = e.path();
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let ty = e.file_type().map_err(|e| format!("{}: {e}", p.display()))?;
            if ty.is_dir() {
                walk(base, &p, out)?;
            } else if ty.is_file() {
                out.push(p.strip_prefix(base).expect("under base").to_path_buf());
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    out.sort_by_key(|p| rel_text(p));
    Ok(out)
}

fn rel_text(p: &Path) -> String {
    p.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// The hash of a connector's folder: SHA-256 over its files ([`files`]), each its path, its
/// length and its bytes, in the order of their paths. `sha256:<hex>`.
pub fn hash(dir: &Path) -> Result<String, String> {
    let mut h = Sha256::new();
    for f in files(dir)? {
        let bytes =
            std::fs::read(dir.join(&f)).map_err(|e| format!("{}: {e}", dir.join(&f).display()))?;
        h.update(rel_text(&f).as_bytes());
        h.update([0]);
        h.update(bytes.len().to_string().as_bytes());
        h.update([0]);
        h.update(&bytes);
    }
    Ok(format!("sha256:{}", hex(&h.finalize())))
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A connector as `typerule.lock` pins it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Locked {
    pub alias: String,
    pub name: String,
    pub version: String,
    /// `registry+<url>`, `git+<url>?tag=…#<commit>`, `path+<path>`
    pub source: String,
    pub hash: String,
    /// of the registry: the hash of the package (`.tar.gz`) it was downloaded as
    pub package: Option<String>,
}

/// The lock of the project at `root` (none when it has no `typerule.lock`).
pub fn read_lock(root: &Path) -> Result<Vec<Locked>, String> {
    let Ok(text) = std::fs::read_to_string(root.join(LOCK)) else {
        return Ok(Vec::new());
    };
    parse_lock(&text)
}

pub fn parse_lock(text: &str) -> Result<Vec<Locked>, String> {
    let doc: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| format!("typerule.lock: {} ({FIX})", e.message()))?;
    let mut out = Vec::new();
    for c in doc
        .get("connector")
        .and_then(|c| c.as_array())
        .into_iter()
        .flatten()
    {
        let get = |k: &str| {
            c.get(k)
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .ok_or(format!(
                    "typerule.lock: a [[connector]] without {k} ({FIX})"
                ))
        };
        out.push(Locked {
            alias: get("alias")?,
            name: get("name")?,
            version: get("version")?,
            source: get("source")?,
            hash: get("hash")?,
            package: c
                .get("package")
                .and_then(|v| v.as_str())
                .map(str::to_string),
        });
    }
    Ok(out)
}

/// The text of a lock.
pub fn write_lock(entries: &[Locked]) -> String {
    let q = |s: &str| toml::Value::String(s.to_string()).to_string();
    let mut out = String::from(
        "# Written by `typerule connectors update`: the connectors vendored in connectors/, as they\n# were when vendored. Commit it with the project.\n",
    );
    let mut sorted: Vec<&Locked> = entries.iter().collect();
    sorted.sort_by(|a, b| a.alias.cmp(&b.alias));
    for e in sorted {
        out.push_str(&format!(
            "\n[[connector]]\nalias = {}\nname = {}\nversion = {}\nsource = {}\nhash = {}\n",
            q(&e.alias),
            q(&e.name),
            q(&e.version),
            q(&e.source),
            q(&e.hash)
        ));
        if let Some(p) = &e.package {
            out.push_str(&format!("package = {}\n", q(p)));
        }
    }
    out
}

/// Whether a connector of the lock is the one `[connectors]` declares.
pub fn matches(d: &Declared, l: &Locked) -> bool {
    match &d.source {
        Source::Registry { name, req } => {
            l.source.starts_with("registry+") && *name == l.name && satisfies(req, &l.version)
        }
        Source::Git { .. } => l.source.starts_with(&d.source.locked_prefix()),
        Source::Path { .. } => l.source == d.source.locked_prefix(),
    }
}

/// The aliases a project's typerule.toml declares in `[connectors]` (none when it cannot be
/// read: the manifest says why).
pub fn aliases(root: &Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(root.join("typerule.toml")) else {
        return Vec::new();
    };
    let Ok(doc) = text.parse::<toml::Table>() else {
        return Vec::new();
    };
    declared(&doc)
        .map(|d| d.into_iter().map(|d| d.alias).collect())
        .unwrap_or_default() // fallback: `manifest::read` reports a wrong [connectors]
}

/// Whether the vendored connectors of the project at `root` are those of its lock, and the lock
/// what `[connectors]` asks for: what `check`, `dev`, `test`, `serve` and a deploy require.
pub fn verify(root: &Path) -> Result<(), String> {
    let Ok(text) = std::fs::read_to_string(root.join("typerule.toml")) else {
        return Ok(());
    };
    let doc: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| format!("typerule.toml: {}", e.message()))?;
    let declared = declared(&doc)?;
    let lock = read_lock(root)?;
    if declared.is_empty() && lock.is_empty() {
        return Ok(());
    }
    for d in &declared {
        let Some(l) = lock.iter().find(|l| l.alias == d.alias) else {
            return Err(format!(
                "the connector `{}` is not in typerule.lock: {FIX}",
                d.alias
            ));
        };
        if !matches(d, l) {
            return Err(format!(
                "typerule.lock has `{}` {} from {}, not what [connectors] asks ({}): {FIX}",
                d.alias,
                l.version,
                l.source,
                d.source.describe()
            ));
        }
        let dir = root.join(DIR).join(&d.alias);
        if !dir.join(PACKAGE).is_file() {
            return Err(format!(
                "connectors/{}/ is missing (typerule.lock has it): {FIX}",
                d.alias
            ));
        }
        if hash(&dir)? != l.hash {
            return Err(format!(
                "connectors/{}/ is not what typerule.lock has (its files changed since it was vendored): {FIX}",
                d.alias
            ));
        }
    }
    if let Some(l) = lock
        .iter()
        .find(|l| !declared.iter().any(|d| d.alias == l.alias))
    {
        return Err(format!(
            "typerule.lock has `{}`, which [connectors] does not declare: {FIX}",
            l.alias
        ));
    }
    Ok(())
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-sema/src/connectors.tests.rs"]
mod tests;
