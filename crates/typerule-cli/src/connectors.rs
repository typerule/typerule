//! `typerule add connector …` and `typerule connectors …` (beta): the connectors of a project,
//! vendored in `connectors/<alias>/` and pinned by `typerule.lock` (`typerule_sema::connectors`
//! reads both), and a connector checked before it is published.
//!
//! A connector comes from the registry of TypeRule Cloud (`GET /v1/connectors…`, signed in with
//! `typerule cloud login`), from a git repository (cloned once into the user's cache, then the
//! tag or commit exported), or from a folder. Its tests run in a project made for them in a
//! temporary folder: the connector in `connectors/<alias>/`, its `tests/` as the project's,
//! and a connection named as the alias.

use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use typerule_sema::connectors::{self as sc, Declared, Locked, Package, Source};

const USAGE: &str = "usage:
  typerule add connector <name | github.com/owner/repo@tag | path> [--as alias] [--version 1.0]
  typerule connectors list                 alias, name, version, source, newer versions
  typerule connectors outdated             the registry's newer versions
  typerule connectors update [alias]       within what [connectors] allows; vendors and locks again
  typerule connectors remove <alias>
  typerule connectors test <alias>         the tests of a vendored connector
  typerule connectors check <folder> [--against <folder>]   a connector before publishing it
  typerule connectors generate openapi|graphql …           its records from the provider's spec (help: more)

Run them in the project's folder. Environment: TYPERULE_CLOUD_API (the registry's API),
TYPERULE_TOKEN";

const DEFAULT_API: &str = "https://api.typerule.com";

type Result<T> = std::result::Result<T, String>;

fn done(r: Result<()>) -> ExitCode {
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

/// The words that are not flags nor their values.
fn words(args: &[String], with_value: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if with_value.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with("--") {
            out.push(a.clone());
        }
    }
    out
}

/// `typerule add connector …`.
pub fn add(args: &[String]) -> ExitCode {
    let w = words(args, &["--as", "--version"]);
    match w.first().map(String::as_str) {
        Some("connector") if w.len() == 2 => done(add_connector(
            &w[1],
            flag(args, "--as"),
            flag(args, "--version"),
        )),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

/// `typerule connectors …`.
pub fn main(args: &[String]) -> ExitCode {
    if args.first().is_some_and(|a| a == "generate") {
        return crate::generate::main(&args[1..]);
    }
    let w = words(args, &["--against"]);
    let r = match (w.first().map(String::as_str), w.len()) {
        (Some("list"), 1) => list(false),
        (Some("outdated"), 1) => list(true),
        (Some("update"), 1) => update(None),
        (Some("update"), 2) => update(Some(&w[1])),
        (Some("remove"), 2) => remove(&w[1]),
        (Some("test"), 2) => test(&w[1]),
        (Some("check"), 2) => check(Path::new(&w[1]), flag(args, "--against")),
        (Some("help"), _) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    done(r)
}

fn root() -> Result<PathBuf> {
    typerule_sema::find_project_root(Path::new("."))
        .ok_or("no typerule.toml here or above: run this in a TypeRule project".into())
}

fn declared(root: &Path) -> Result<Vec<Declared>> {
    let text = std::fs::read_to_string(root.join("typerule.toml"))
        .map_err(|e| format!("typerule.toml: {e}"))?;
    let doc: toml::Table = text
        .parse()
        .map_err(|e: toml::de::Error| format!("typerule.toml: {}", e.message()))?;
    sc::declared(&doc)
}

// ---- the registry ------------------------------------------------------------------------

fn api_base() -> String {
    let saved = || -> Option<String> {
        let path = match std::env::var("TYPERULE_CLOUD_CONFIG") {
            Ok(p) => PathBuf::from(p),
            Err(_) => crate::cloud::config_dir()?.join("cloud.json"),
        };
        let text = std::fs::read_to_string(path).ok()?; // fallback: not signed in, the default API
        let v: Value = serde_json::from_str(&text).ok()?; // fallback: as `typerule cloud` reads it
        v["api"].as_str().map(str::to_string)
    };
    std::env::var("TYPERULE_CLOUD_API")
        .into_iter()
        .find(|s| !s.is_empty())
        .or_else(saved)
        .unwrap_or_else(|| DEFAULT_API.into())
        .trim_end_matches('/')
        .to_string()
}

/// `TYPERULE_TOKEN` (CI), else the one `typerule cloud login` saved; none: the registry is
/// asked without one.
fn token() -> Option<String> {
    std::env::var("TYPERULE_TOKEN")
        .into_iter()
        .map(|t| t.trim().to_string())
        .find(|t| !t.is_empty())
        .or_else(crate::cloud::saved_token)
}

fn registry_url() -> String {
    format!("{}/v1/connectors", api_base())
}

fn refused(status: u16, what: &str, body: &Value) -> String {
    match status {
        401 => "the registry asks to be signed in: run `typerule cloud login`".into(),
        404 => format!("{what} is not in the registry"),
        _ => format!(
            "the registry answered {status} for {what}{}",
            body["error"]
                .as_str()
                .map_or(String::new(), |e| format!(": {e}"))
        ),
    }
}

/// `GET /v1/connectors/{name}`: its versions, newest first.
fn registry_versions(name: &str) -> Result<Vec<Value>> {
    let (status, v) = crate::http::json(
        "GET",
        &format!("{}/{name}", registry_url()),
        token().as_deref(),
        None,
    )?;
    if status != 200 {
        return Err(refused(status, &format!("the connector `{name}`"), &v));
    }
    let mut versions: Vec<Value> = v["versions"].as_array().cloned().unwrap_or_default(); // fallback: no versions is said below
    versions.retain(|x| {
        x["version"]
            .as_str()
            .is_some_and(|s| semver::Version::parse(s).is_ok())
    });
    versions.sort_by_key(|x| std::cmp::Reverse(version(x["version"].as_str().unwrap_or(""))));
    Ok(versions)
}

/// A version of semver, none when it is not one (the registry's are checked when listed).
fn version(s: &str) -> Option<semver::Version> {
    semver::Version::parse(s).ok() // fallback: not a version, left out by the callers
}

/// The newest version of `versions` that satisfies `req`.
fn best<'v>(versions: &'v [Value], req: &str) -> Option<&'v Value> {
    versions
        .iter()
        .find(|x| sc::satisfies(req, x["version"].as_str().unwrap_or("")))
}

/// The package of a version of the registry, extracted into a new temporary folder, and the
/// hash of the archive.
fn registry_download(name: &str, version: &Value) -> Result<(Temp, String)> {
    let v = version["version"].as_str().unwrap_or("");
    let url = format!("{}/{name}/{v}.tar.gz", registry_url());
    let (status, bytes) = crate::http::get_bytes_auth(&url, token().as_deref())?;
    if status != 200 {
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null); // fallback: an error page that is not JSON
        return Err(refused(status, &format!("{name} {v}"), &body));
    }
    let tmp = Temp::new()?;
    extract(&bytes, true, &tmp.0)?;
    let dir = package_root(&tmp.0)?;
    let dir_hash = sc::hash(&dir)?;
    let archive = {
        use sha2::Digest;
        format!("sha256:{}", sc::hex(&sha2::Sha256::digest(&bytes)))
    };
    // the hash the registry lists: of its archive (or of the package's files, as the lock's)
    if let Some(want) = version["hash"].as_str().filter(|h| !h.is_empty()) {
        let bare = |h: &str| h.trim_start_matches("sha256:").to_ascii_lowercase();
        if bare(want) != bare(&dir_hash) && bare(want) != bare(&archive) {
            return Err(format!(
                "the package of {name} {v} is not the one the registry lists (its hash is {want}): not used"
            ));
        }
    }
    if dir != tmp.0 {
        return Ok((Temp::moved(&dir)?, archive));
    }
    Ok((tmp, archive))
}

// ---- temporary folders, archives, copies -------------------------------------------------

/// A folder removed when dropped.
struct Temp(PathBuf);

impl Temp {
    fn new() -> Result<Temp> {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!(
            "typerule-connector-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        if d.exists() {
            std::fs::remove_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::create_dir_all(&d).map_err(|e| format!("{}: {e}", d.display()))?;
        Ok(Temp(d))
    }

    /// A copy of `dir` in a folder of its own.
    fn moved(dir: &Path) -> Result<Temp> {
        let t = Temp::new()?;
        copy_package(dir, &t.0)?;
        Ok(t)
    }
}

impl Drop for Temp {
    fn drop(&mut self) {
        // a temporary folder left behind costs only disk space
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            eprintln!("note: {} was not removed: {e}", self.0.display());
        }
    }
}

/// A .tar (or .tar.gz) into `to`: its files and folders only, never outside it.
fn extract(bytes: &[u8], gz: bool, to: &Path) -> Result<()> {
    let reader: Box<dyn std::io::Read> = if gz {
        Box::new(flate2::read::GzDecoder::new(bytes))
    } else {
        Box::new(bytes)
    };
    let mut ar = tar::Archive::new(reader);
    for e in ar.entries().map_err(|e| format!("the package: {e}"))? {
        let mut e = e.map_err(|e| format!("the package: {e}"))?;
        let path = e
            .path()
            .map_err(|e| format!("the package: {e}"))?
            .into_owned();
        if path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        {
            return Err(format!(
                "the package has a file outside it ({}): not used",
                path.display()
            ));
        }
        let dest = to.join(&path);
        match e.header().entry_type() {
            tar::EntryType::Directory => {
                std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?
            }
            tar::EntryType::Regular | tar::EntryType::Continuous => {
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| format!("{}: {e}", parent.display()))?;
                }
                let mut f =
                    std::fs::File::create(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
                std::io::copy(&mut e, &mut f).map_err(|e| format!("{}: {e}", dest.display()))?;
            }
            // links, devices: a connector is text files
            _ => {}
        }
    }
    Ok(())
}

/// Where `connector.toml` is: the folder, or the one folder in it (an archive made of a
/// folder).
fn package_root(dir: &Path) -> Result<PathBuf> {
    if dir.join(sc::PACKAGE).is_file() {
        return Ok(dir.to_path_buf());
    }
    let inner: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            !p.file_name()
                .is_some_and(|n| n.to_string_lossy().starts_with('.'))
        })
        .collect();
    match inner.as_slice() {
        [one] if one.join(sc::PACKAGE).is_file() => Ok(one.clone()),
        _ => Err("the package has no connector.toml at its root".into()),
    }
}

/// The files of a connector (`sc::files`: not those whose name starts with `.`) into `to`.
fn copy_package(from: &Path, to: &Path) -> Result<()> {
    for f in sc::files(from)? {
        let dest = to.join(&f);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
        }
        std::fs::copy(from.join(&f), &dest)
            .map_err(|e| format!("{}: {e}", from.join(&f).display()))?;
    }
    Ok(())
}

// ---- git -----------------------------------------------------------------------------------

fn cache_dir() -> Result<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_CACHE_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(d).join("typerule"));
    }
    if cfg!(windows) {
        if let Some(d) = std::env::var_os("LOCALAPPDATA") {
            return Ok(PathBuf::from(d).join("typerule").join("cache"));
        }
    }
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .ok_or("no home folder for the cache of the repositories")?;
    Ok(PathBuf::from(home).join(".cache").join("typerule"))
}

fn git(args: &[&str]) -> Result<Vec<u8>> {
    let o = std::process::Command::new("git")
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("cannot run git ({e}): a connector from a repository needs git"))?;
    if !o.status.success() {
        return Err(format!(
            "git {}: {}",
            args.iter()
                .skip(if args.first() == Some(&"-C") { 2 } else { 0 })
                .find(|a| !a.starts_with('-'))
                .unwrap_or(&""),
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    Ok(o.stdout)
}

/// The connector of a repository at a tag or a commit, in a temporary folder, and the commit.
fn git_fetch(
    url: &str,
    tag: Option<&str>,
    rev: Option<&str>,
    subdir: Option<&str>,
) -> Result<(Temp, String)> {
    use sha2::Digest;
    let cache = cache_dir()?
        .join("git")
        .join(&sc::hex(&sha2::Sha256::digest(url.as_bytes()))[..16]);
    let c = cache.to_string_lossy().to_string();
    if cache.join("HEAD").is_file() {
        git(&[
            "-C",
            &c,
            "fetch",
            "--quiet",
            "--force",
            "--tags",
            url,
            "+refs/heads/*:refs/heads/*",
        ])?;
    } else {
        std::fs::create_dir_all(&cache).map_err(|e| format!("{}: {e}", cache.display()))?;
        git(&["clone", "--quiet", "--bare", url, &c])?;
    }
    let want = match (tag, rev) {
        (Some(t), _) => format!("refs/tags/{t}^{{commit}}"),
        (None, Some(r)) => format!("{r}^{{commit}}"),
        (None, None) => return Err("a repository is pinned by a tag or a commit".into()),
    };
    let found = git(&["-C", &c, "rev-parse", "--verify", "--quiet", &want]).map_err(|_| {
        format!(
            "{url} has no {} `{}`",
            if tag.is_some() { "tag" } else { "commit" },
            tag.or(rev).unwrap_or("")
        )
    })?;
    let commit = String::from_utf8_lossy(&found).trim().to_string();
    let tree = match subdir {
        Some(s) => format!("{commit}:{}", s.trim_matches('/')),
        None => commit.clone(),
    };
    let bytes = git(&["-C", &c, "archive", "--format=tar", &tree])?;
    let tmp = Temp::new()?;
    extract(&bytes, false, &tmp.0)?;
    Ok((tmp, commit))
}

// ---- vendoring ---------------------------------------------------------------------------

/// The connector of a declaration fetched into a temporary folder, how the lock says where it
/// came from, and the hash of the registry's archive.
fn fetch(root: &Path, d: &Declared) -> Result<(Temp, String, Option<String>)> {
    match &d.source {
        Source::Registry { name, req } => {
            let versions = registry_versions(name)?;
            let v = best(&versions, req).ok_or_else(|| {
                format!(
                    "no version of `{name}` satisfies `{req}` (the registry has {})",
                    versions
                        .iter()
                        .filter_map(|x| x["version"].as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?;
            let (t, archive) = registry_download(name, v)?;
            Ok((t, format!("registry+{}", registry_url()), Some(archive)))
        }
        Source::Git {
            url,
            tag,
            rev,
            subdir,
        } => {
            let (t, commit) = git_fetch(url, tag.as_deref(), rev.as_deref(), subdir.as_deref())?;
            Ok((t, format!("{}{commit}", d.source.locked_prefix()), None))
        }
        Source::Path { path } => {
            let from = root.join(path);
            if !from.join(sc::PACKAGE).is_file() {
                return Err(format!(
                    "{} has no connector.toml: not a connector",
                    from.display()
                ));
            }
            Ok((Temp::moved(&from)?, d.source.locked_prefix(), None))
        }
    }
}

/// A connector fetched and copied into `connectors/<alias>/`: what the lock pins.
fn vendor(root: &Path, d: &Declared) -> Result<Locked> {
    let (tmp, source, package) = fetch(root, d)?;
    let p = sc::read_package(&tmp.0).map_err(|e| format!("the connector `{}`: {e}", d.alias))?;
    if let Source::Registry { name, req } = &d.source {
        if p.name != *name || !sc::satisfies(req, &p.version) {
            return Err(format!(
                "the registry gave {} {} for `{name}` {req}: not used",
                p.name, p.version
            ));
        }
    }
    let dest = root.join(sc::DIR).join(&d.alias);
    if dest.exists() {
        std::fs::remove_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    }
    std::fs::create_dir_all(&dest).map_err(|e| format!("{}: {e}", dest.display()))?;
    copy_package(&tmp.0, &dest)?;
    Ok(Locked {
        alias: d.alias.clone(),
        name: p.name,
        version: p.version,
        source,
        hash: sc::hash(&dest)?,
        package,
    })
}

fn write_lock(root: &Path, entries: &[Locked]) -> Result<()> {
    let p = root.join(sc::LOCK);
    std::fs::write(&p, sc::write_lock(entries)).map_err(|e| format!("{}: {e}", p.display()))
}

fn short_source(s: &str) -> String {
    if s.starts_with("registry+") {
        "registry".into()
    } else if let Some(g) = s.strip_prefix("git+") {
        let (url, commit) = g.split_once('#').unwrap_or((g, ""));
        format!("{url} @ {}", &commit[..commit.len().min(10)])
    } else {
        s.strip_prefix("path+")
            .map_or(s.to_string(), |p| format!("folder {p}"))
    }
}

fn update(only: Option<&str>) -> Result<()> {
    let root = root()?;
    let declared = declared(&root)?;
    if let Some(a) = only {
        if !declared.iter().any(|d| d.alias == a) {
            return Err(format!("`{a}` is not a connector of [connectors]"));
        }
    }
    let mut lock = sc::read_lock(&root)?;
    lock.retain(|l| declared.iter().any(|d| d.alias == l.alias));
    for d in declared
        .iter()
        .filter(|d| only.is_none_or(|a| a == d.alias))
    {
        let l = vendor(&root, d)?;
        println!(
            "{}  {} {}  ({})",
            l.alias,
            l.name,
            l.version,
            short_source(&l.source)
        );
        lock.retain(|x| x.alias != l.alias);
        lock.push(l);
    }
    // a folder whose alias is no longer declared
    let dir = root.join(sc::DIR);
    if dir.is_dir() && !declared.is_empty() {
        for e in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
            let p = e.map_err(|e| e.to_string())?.path();
            let n = p.file_name().map(|n| n.to_string_lossy().to_string());
            if p.join(sc::PACKAGE).is_file()
                && n.as_ref()
                    .is_some_and(|n| !declared.iter().any(|d| d.alias == *n))
            {
                std::fs::remove_dir_all(&p).map_err(|e| format!("{}: {e}", p.display()))?;
                println!(
                    "removed connectors/{}/ (not in [connectors])",
                    n.unwrap_or_else(String::new)
                );
            }
        }
    }
    write_lock(&root, &lock)?;
    sc::verify(&root)
}

/// `typerule add connector <spec> [--as alias] [--version req]`.
fn add_connector(spec: &str, alias: Option<String>, version: Option<String>) -> Result<()> {
    let root = root()?;
    let existing = declared(&root)?;
    let git_like = spec.contains("://")
        || spec.starts_with("git@")
        || spec.starts_with("github.com/")
        || spec.starts_with("gitlab.com/")
        || spec.starts_with("bitbucket.org/");
    let path_like = !git_like
        && (spec.starts_with('.')
            || spec.starts_with('/')
            || spec.contains('\\')
            || Path::new(spec).join(sc::PACKAGE).is_file());
    let source = if git_like {
        let (url, at) = match spec.rsplit_once('@') {
            Some((u, t)) if !t.contains('/') && !t.contains(':') => (u.to_string(), Some(t)),
            _ => (spec.to_string(), None),
        };
        let at = at.ok_or(format!(
            "a repository is added at a tag: `{spec}@v1.0.0` (or write `rev = \"<commit>\"` in [connectors])"
        ))?;
        let url = if url.contains("://") || url.starts_with("git@") {
            url
        } else {
            format!("https://{url}")
        };
        if version.is_some() {
            return Err("--version is for the registry: a repository is pinned by its tag".into());
        }
        Source::Git {
            url,
            tag: Some(at.to_string()),
            rev: None,
            subdir: None,
        }
    } else if path_like {
        let abs = std::fs::canonicalize(spec).map_err(|e| format!("{spec}: {e}"))?;
        if version.is_some() {
            return Err("--version is for the registry: a folder is used as it is".into());
        }
        Source::Path {
            path: relative(&root, &abs),
        }
    } else {
        if !sc::is_name(spec) {
            return Err(format!("`{spec}` is not the name of a connector of the registry (lower case letters, digits and `-`), a repository (`github.com/owner/repo@v1.0.0`) nor a folder (`./my-connector`)"));
        }
        let req = match version {
            Some(v) => v,
            None => {
                let versions = registry_versions(spec)?;
                let latest = versions
                    .first()
                    .and_then(|v| v["version"].as_str())
                    .and_then(self::version)
                    .ok_or(format!("the registry has no version of `{spec}`"))?;
                if latest.major == 0 {
                    format!("0.{}", latest.minor)
                } else {
                    format!("{}.{}", latest.major, latest.minor)
                }
            }
        };
        if semver::VersionReq::parse(&req).is_err() {
            return Err(format!(
                "`{req}` is not a requirement of versions (`1.0`, `^1.2`, `>=1.2, <2`)"
            ));
        }
        Source::Registry {
            name: spec.to_string(),
            req,
        }
    };
    // the alias: asked, or the connector's name
    let alias = match (alias, &source) {
        (Some(a), _) => a,
        (None, Source::Registry { name, .. }) => sc::alias_of(name),
        (None, _) => {
            let probe = Declared {
                alias: "probe".into(),
                source: source.clone(),
            };
            let (tmp, ..) = fetch(&root, &probe)?;
            sc::alias_of(&sc::read_package(&tmp.0)?.name)
        }
    };
    if !sc::is_alias(&alias) {
        return Err(format!(
            "`{alias}` is not an alias (lower case letters, digits and `_`): pass --as"
        ));
    }
    if existing.iter().any(|d| d.alias == alias) {
        return Err(format!("the project already has a connector `{alias}`: `typerule connectors update {alias}`, or another alias with --as"));
    }
    let d = Declared {
        alias: alias.clone(),
        source,
    };
    let l = vendor(&root, &d)?;
    write_declared(&root, &d)?;
    let mut lock = sc::read_lock(&root)?;
    lock.retain(|x| x.alias != alias);
    lock.push(l.clone());
    write_lock(&root, &lock)?;
    let p = sc::read_package(&root.join(sc::DIR).join(&alias))?;
    println!(
        "Added {} {} as `{alias}` (connectors/{alias}/, {}).",
        l.name,
        l.version,
        short_source(&l.source)
    );
    println!(
        "Its code: `from connectors.{alias}.<file> import …`. A connection of it, in typerule.toml:\n\n[connections.{}]\nconnector = \"{alias}\"",
        alias
    );
    for s in &p.settings {
        println!(
            "# {} ({}{}){}",
            s.name,
            s.ty.name(),
            if s.secret { ", secret" } else { "" },
            match (&s.secret, &s.default) {
                (true, _) => format!(": the variable {}", sc::setting_var(&alias, &s.name)),
                (false, Some(d)) => format!(": `{d}` when not written"),
                (false, None) => String::new(),
            }
        );
    }
    sc::verify(&root)
}

/// `to` relative to `from` (both absolute), with `/`.
fn relative(from: &Path, to: &Path) -> String {
    let from = std::fs::canonicalize(from).unwrap_or_else(|_| from.to_path_buf()); // fallback: compared as given
    let a: Vec<_> = from.components().collect();
    let b: Vec<_> = to.components().collect();
    let common = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    // nothing in common but the root: as it is
    if common <= 1 {
        return to.to_string_lossy().replace('\\', "/");
    }
    let mut parts: Vec<String> = vec!["..".into(); a.len() - common];
    parts.extend(
        b[common..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned()),
    );
    if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

/// The declaration written into `[connectors]`, the rest of typerule.toml as it was.
fn write_declared(root: &Path, d: &Declared) -> Result<()> {
    use toml_edit::{value, InlineTable, Item, Table};
    let p = root.join("typerule.toml");
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut doc: toml_edit::DocumentMut =
        text.parse().map_err(|e| format!("typerule.toml: {e}"))?;
    if !doc.contains_key("connectors") {
        doc["connectors"] = Item::Table(Table::new());
    }
    let item = match &d.source {
        Source::Registry { name, req } if *name == d.alias.replace('_', "-") => value(req.as_str()),
        Source::Registry { name, req } => {
            let mut t = InlineTable::new();
            t.insert("name", name.as_str().into());
            t.insert("version", req.as_str().into());
            value(t)
        }
        Source::Git {
            url,
            tag,
            rev,
            subdir,
        } => {
            let mut t = InlineTable::new();
            t.insert("git", url.as_str().into());
            if let Some(x) = tag {
                t.insert("tag", x.as_str().into());
            }
            if let Some(x) = rev {
                t.insert("rev", x.as_str().into());
            }
            if let Some(x) = subdir {
                t.insert("subdir", x.as_str().into());
            }
            value(t)
        }
        Source::Path { path } => {
            let mut t = InlineTable::new();
            t.insert("path", path.as_str().into());
            value(t)
        }
    };
    doc["connectors"][&d.alias] = item;
    std::fs::write(&p, doc.to_string()).map_err(|e| format!("{}: {e}", p.display()))
}

fn remove(alias: &str) -> Result<()> {
    use toml_edit::Item;
    let root = root()?;
    let p = root.join("typerule.toml");
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut doc: toml_edit::DocumentMut =
        text.parse().map_err(|e| format!("typerule.toml: {e}"))?;
    let users: Vec<String> = doc
        .get("connections")
        .and_then(Item::as_table_like)
        .map(|t| {
            t.iter()
                .filter(|(_, c)| {
                    c.as_table_like()
                        .and_then(|c| c.get("connector"))
                        .and_then(Item::as_str)
                        == Some(alias)
                })
                .map(|(n, _)| n.to_string())
                .collect()
        })
        .unwrap_or_default(); // fallback: no [connections], no connection uses it
    if !users.is_empty() {
        return Err(format!(
            "the connections {} use `{alias}`: remove them from typerule.toml first",
            users.join(", ")
        ));
    }
    let had = doc
        .get_mut("connectors")
        .and_then(Item::as_table_like_mut)
        .and_then(|t| t.remove(alias))
        .is_some();
    if !had {
        return Err(format!("`{alias}` is not a connector of [connectors]"));
    }
    std::fs::write(&p, doc.to_string()).map_err(|e| format!("{}: {e}", p.display()))?;
    let dir = root.join(sc::DIR).join(alias);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let mut lock = sc::read_lock(&root)?;
    lock.retain(|l| l.alias != alias);
    write_lock(&root, &lock)?;
    println!(
        "Removed `{alias}` (connectors/{alias}/ and its lines in typerule.toml and typerule.lock)."
    );
    Ok(())
}

fn list(outdated: bool) -> Result<()> {
    let root = root()?;
    let declared = declared(&root)?;
    let lock = sc::read_lock(&root)?;
    if declared.is_empty() {
        println!("no connectors ([connectors] in typerule.toml): `typerule add connector <name>`");
        return Ok(());
    }
    let mut unreachable = None;
    for d in &declared {
        let l = lock.iter().find(|l| l.alias == d.alias);
        let (name, version) = match l {
            Some(l) => (l.name.clone(), l.version.clone()),
            None => (String::from("?"), String::from("not vendored")),
        };
        let mut newer = String::new();
        if let Source::Registry { name: n, req } = &d.source {
            match registry_versions(n) {
                Ok(vs) => {
                    let current = self::version(&version);
                    let later: Vec<&str> = vs
                        .iter()
                        .filter_map(|v| v["version"].as_str())
                        .filter(|v| {
                            current
                                .as_ref()
                                .is_none_or(|c| semver::Version::parse(v).is_ok_and(|v| v > *c))
                        })
                        .collect();
                    if !later.is_empty() {
                        let within = best(&vs, req)
                            .and_then(|v| v["version"].as_str())
                            .filter(|v| later.contains(v));
                        newer = format!(
                            "  newer: {}{}",
                            later.iter().rev().cloned().collect::<Vec<_>>().join(", "),
                            within.map_or(String::new(), |w| {
                                format!(" (`typerule connectors update {}` gives {w})", d.alias)
                            })
                        );
                    }
                }
                Err(e) => unreachable = Some(e),
            }
        }
        if outdated && newer.is_empty() {
            continue;
        }
        println!(
            "{}  {name} {version}  {}{newer}",
            d.alias,
            l.map_or(d.source.describe(), |l| short_source(&l.source))
        );
    }
    if let Some(e) = unreachable {
        eprintln!("note: the newer versions of the registry are not shown: {e}");
    }
    Ok(())
}

// ---- tests and the check of a connector --------------------------------------------------

/// A project made for a connector: the connector in `connectors/<alias>/`, its `tests/` as the
/// project's, and a connection named as its alias.
fn harness(dir: &Path) -> Result<(Temp, Package, String)> {
    let p = sc::read_package(dir)?;
    let alias = sc::alias_of(&p.name);
    let t = Temp::new()?;
    std::fs::write(
        t.0.join("typerule.toml"),
        format!(
            "[project]\nname = \"connector-{}\"\n\n[connectors]\n{alias} = {{ path = {} }}\n\n[connections.{alias}]\nconnector = \"{alias}\"\n",
            p.name,
            toml::Value::String(dir.to_string_lossy().to_string())
        ),
    )
    .map_err(|e| e.to_string())?;
    copy_package(dir, &t.0.join(sc::DIR).join(&alias))?;
    if dir.join("tests").is_dir() {
        copy_package(&dir.join("tests"), &t.0.join("tests"))?;
    }
    Ok((t, p, alias))
}

/// A diagnostic with its file (as in the connector) and line.
fn located(project: &typerule_sema::Project, d: &typerule_sema::Diagnostic) -> String {
    let f = project.file(d.file);
    let line = f.text[..usize::from(d.range.start()).min(f.text.len())]
        .matches('\n')
        .count()
        + 1;
    let rel = f.path.strip_prefix(&project.root).unwrap_or(&f.path);
    format!("{}:{line}: {}", rel.display(), d.message)
}

/// Its tests run, the results printed: whether they all passed.
fn run_tests(project: &typerule_sema::Project) -> Result<bool> {
    match typerule_runtime::run_tests_with(project, None, None) {
        Err(diags) => {
            for d in diags
                .iter()
                .filter(|d| d.severity == typerule_sema::Severity::Error)
            {
                eprintln!("error: {}", located(project, d));
            }
            Err("the connector has errors".into())
        }
        Ok(results) => {
            let failed = results.iter().filter(|r| !r.passed).count();
            for r in &results {
                if r.passed {
                    println!("✓ {}", r.name);
                } else {
                    println!(
                        "✗ {}  ({})\n    {}",
                        r.name,
                        r.location,
                        r.message.as_deref().unwrap_or("").replace('\n', "\n    ")
                    );
                }
            }
            println!("\n{} passed, {failed} failed", results.len() - failed);
            Ok(failed == 0)
        }
    }
}

fn test(alias: &str) -> Result<()> {
    let root = root()?;
    let dir = root.join(sc::DIR).join(alias);
    if !dir.join(sc::PACKAGE).is_file() {
        return Err(format!(
            "connectors/{alias}/ is not a vendored connector ({})",
            sc::FIX
        ));
    }
    let (t, p, alias) = harness(&dir)?;
    let project = typerule_sema::Project::load(&t.0).map_err(|e| e.to_string())?;
    exports_exist(&project, &p, &alias)?;
    if run_tests(&project)? {
        Ok(())
    } else {
        Err(format!("the tests of `{alias}` failed"))
    }
}

/// What a connector exports, by name: records, events, enums and functions, each as text that
/// changes when what the code can rely on changes.
#[derive(Clone, Debug, PartialEq)]
enum Item {
    /// a record (or entity) and its fields: (type, required to make one)
    Record(String, BTreeMap<String, (String, bool)>),
    Event(BTreeMap<String, (String, bool)>),
    Enum(BTreeSet<String>),
    /// the parameters (name, type, with a default) and the type returned
    Fn(Vec<(String, String, bool)>, String),
}

fn kind_name(i: &Item) -> &'static str {
    match i {
        Item::Record(k, _) if k == "entity" => "entity",
        Item::Record(..) => "record",
        Item::Event(_) => "event",
        Item::Enum(_) => "enum",
        Item::Fn(..) => "function",
    }
}

fn ty_text(t: &typerule_ir::Ty) -> String {
    use typerule_ir::Ty;
    match t {
        Ty::Path { segments, args, .. } => {
            let mut s = segments.join(".");
            if !args.is_empty() {
                s.push('<');
                s.push_str(&args.iter().map(ty_text).collect::<Vec<_>>().join(", "));
                s.push('>');
            }
            s
        }
        Ty::Optional(t) => format!("{}?", ty_text(t)),
        Ty::List(t) => format!("[{}]", ty_text(t)),
        Ty::Set(t) => format!("{{{}}}", ty_text(t)),
        Ty::Map(k, t) => format!("{{{}: {}}}", ty_text(k), ty_text(t)),
        Ty::Tuple(fs) => format!(
            "({})",
            fs.iter()
                .map(|(n, t)| format!("{n}: {}", ty_text(t)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Ty::Enum(vs) => vs
            .iter()
            .map(|v| v.name.clone())
            .collect::<Vec<_>>()
            .join(" | "),
        Ty::Union(ts) => ts.iter().map(ty_text).collect::<Vec<_>>().join(" | "),
        Ty::Error => "?".into(),
    }
}

/// The exported API of the connector `alias` of a checked project.
fn api(project: &typerule_sema::Project, alias: &str) -> Result<BTreeMap<String, Item>> {
    let checked = typerule_analysis::check(project);
    let errors: Vec<_> = checked
        .diagnostics
        .iter()
        .filter(|d| d.severity == typerule_sema::Severity::Error)
        .collect();
    if !errors.is_empty() {
        for d in &errors {
            eprintln!("error: {}", located(project, d));
        }
        return Err("the connector has errors".into());
    }
    let m = checked
        .model
        .as_ref()
        .ok_or("the connector does not check")?;
    let prefix = format!("{}/{alias}/", sc::DIR);
    let ours = |s: &typerule_ir::Span| {
        m.sources
            .get(s.file.0 as usize)
            .is_some_and(|(p, _)| p.replace('\\', "/").starts_with(&prefix))
    };
    let mut out = BTreeMap::new();
    for e in m.entities.iter().filter(|e| ours(&e.span)) {
        let mut fields = BTreeMap::new();
        for f in &e.fields {
            let ty = f.ty.as_ref().map(ty_text).unwrap_or_else(|| "?".into());
            let optional = matches!(f.ty, Some(typerule_ir::Ty::Optional(_)));
            let required = !optional && f.default.is_none() && f.formula.is_none();
            fields.insert(f.name.clone(), (ty, required));
        }
        let kind = match e.kind {
            typerule_ir::EntityKind::Entity => "entity",
            typerule_ir::EntityKind::Record => "record",
            typerule_ir::EntityKind::Trait => "trait",
        };
        out.insert(e.name.clone(), Item::Record(kind.into(), fields));
    }
    for e in m.events.iter().filter(|e| ours(&e.span)) {
        let fields = e
            .fields
            .iter()
            .map(|(n, t)| {
                (
                    n.clone(),
                    (ty_text(t), !matches!(t, typerule_ir::Ty::Optional(_))),
                )
            })
            .collect();
        out.insert(e.name.clone(), Item::Event(fields));
    }
    for e in m.enums.iter().filter(|e| ours(&e.span)) {
        out.insert(
            e.name.clone(),
            Item::Enum(e.variants.iter().map(|v| v.name.clone()).collect()),
        );
    }
    for f in m.fns.iter().filter(|f| ours(&f.span) && !f.builtin) {
        let params = f
            .params
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    p.ty.as_ref().map(ty_text).unwrap_or_else(|| "?".into()),
                    p.default.is_some(),
                )
            })
            .collect();
        let ret = f.ret.as_ref().map(ty_text).unwrap_or_else(|| "?".into());
        out.insert(f.name.clone(), Item::Fn(params, ret));
    }
    Ok(out)
}

/// What changed from `old` to `new`: (breaking, what), in the order of the names.
fn compare(old: &BTreeMap<String, Item>, new: &BTreeMap<String, Item>) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    for (name, o) in old {
        let Some(n) = new.get(name) else {
            out.push((true, format!("the {} `{name}` is removed", kind_name(o))));
            continue;
        };
        match (o, n) {
            (Item::Record(_, of), Item::Record(_, nf)) | (Item::Event(of), Item::Event(nf))
                if kind_name(o) == kind_name(n) =>
            {
                for (f, (oty, oreq)) in of {
                    match nf.get(f) {
                        None => out.push((true, format!("`{name}.{f}` is removed"))),
                        Some((nty, _)) if nty != oty => {
                            out.push((true, format!("`{name}.{f}` is a {nty}, it was a {oty}")))
                        }
                        Some((_, true)) if !oreq => {
                            out.push((true, format!("`{name}.{f}` is required")))
                        }
                        _ => {}
                    }
                }
                for (f, (nty, nreq)) in nf {
                    if !of.contains_key(f) {
                        out.push((
                            *nreq,
                            format!(
                                "`{name}.{f}` is added ({nty}{})",
                                if *nreq { ", required" } else { "" }
                            ),
                        ));
                    }
                }
            }
            (Item::Enum(ov), Item::Enum(nv)) => {
                for v in ov.difference(nv) {
                    out.push((true, format!("`{name}.{v}` is removed")));
                }
                // a value more breaks an exhaustive `match` of the code that uses it
                for v in nv.difference(ov) {
                    out.push((
                        true,
                        format!("`{name}.{v}` is added (a `match` over `{name}` must handle it)"),
                    ));
                }
            }
            (Item::Fn(op, oret), Item::Fn(np, nret)) => {
                for (i, (pn, pt, _)) in op.iter().enumerate() {
                    match np.get(i) {
                        Some((nn, nt, _)) if nn == pn && nt == pt => {}
                        Some((nn, nt, _)) => out.push((
                            true,
                            format!(
                                "`{name}`: the parameter {} is `{nn}: {nt}`, it was `{pn}: {pt}`",
                                i + 1
                            ),
                        )),
                        None => {
                            out.push((true, format!("`{name}`: the parameter `{pn}` is removed")))
                        }
                    }
                }
                for (pn, pt, default) in np.iter().skip(op.len()) {
                    out.push((
                        !default,
                        format!(
                            "`{name}`: the parameter `{pn}: {pt}` is added{}",
                            if *default {
                                " (with a default)"
                            } else {
                                ", without a default"
                            }
                        ),
                    ));
                }
                if oret != nret {
                    out.push((
                        true,
                        format!("`{name}` returns a {nret}, it returned a {oret}"),
                    ));
                }
            }
            _ => out.push((
                true,
                format!("`{name}` is a {}, it was a {}", kind_name(n), kind_name(o)),
            )),
        }
    }
    for (name, n) in new {
        if !old.contains_key(name) {
            out.push((false, format!("the {} `{name}` is added", kind_name(n))));
        }
    }
    out
}

/// Whether `new` is a version that may follow `old` with these changes; why not, if not.
fn version_follows(old: &str, new: &str, breaking: bool, added: bool) -> Result<String> {
    let (o, n) = (
        semver::Version::parse(old).map_err(|_| format!("`{old}` is not a version"))?,
        semver::Version::parse(new).map_err(|_| format!("`{new}` is not a version"))?,
    );
    if n <= o {
        return Err(format!("{new} does not come after {old}"));
    }
    // before 1.0 the minor is the major (semver's convention, and cargo's)
    let major = if o.major == 0 {
        n.major > 0 || n.minor > o.minor
    } else {
        n.major > o.major
    };
    let minor = major
        || if o.major == 0 {
            n.patch > o.patch || n.minor > o.minor
        } else {
            n.minor > o.minor
        };
    let need = if breaking {
        "major"
    } else if added {
        "minor"
    } else {
        "patch"
    };
    let ok = match need {
        "major" => major,
        "minor" => minor,
        _ => true,
    };
    if ok {
        Ok(format!(
            "{old} → {new}: what changed needs a {need} version"
        ))
    } else {
        Err(format!(
            "{old} → {new} is not a {need} version, and what changed needs one{}",
            if o.major == 0 {
                " (before 1.0, a breaking change is a new minor: 0.x)"
            } else {
                ""
            }
        ))
    }
}

/// `typerule connectors check <folder> [--against <folder>]`.
/// The modules `exports` names are the connector's.
fn exports_exist(project: &typerule_sema::Project, p: &Package, alias: &str) -> Result<()> {
    for e in &p.exports {
        let module = format!("{}.{alias}.{e}", sc::DIR);
        if !project.user_files().any(|f| f.module == module) {
            return Err(format!(
                "connector.toml exports `{e}`, which is not one of its modules ({}.tr)",
                e.replace('.', "/")
            ));
        }
    }
    Ok(())
}

fn check(dir: &Path, against: Option<String>) -> Result<()> {
    let dir = std::fs::canonicalize(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let (t, p, alias) = harness(&dir)?;
    let project = typerule_sema::Project::load(&t.0).map_err(|e| e.to_string())?;
    exports_exist(&project, &p, &alias)?;
    let new = api(&project, &alias)?;
    println!(
        "{} {}: {} records, {} events, {} enums, {} functions",
        p.name,
        p.version,
        new.values()
            .filter(|i| matches!(i, Item::Record(..)))
            .count(),
        new.values().filter(|i| matches!(i, Item::Event(_))).count(),
        new.values().filter(|i| matches!(i, Item::Enum(_))).count(),
        new.values().filter(|i| matches!(i, Item::Fn(..))).count()
    );
    if !run_tests(&project)? {
        return Err(format!("the tests of {} failed", p.name));
    }
    // the version before it: a folder, or the latest of the registry
    let before: Option<(Temp, String)> = match &against {
        Some(a) => {
            let a = std::fs::canonicalize(a).map_err(|e| format!("{a}: {e}"))?;
            Some((Temp::moved(&a)?, format!("{}", a.display())))
        }
        None => match registry_versions(&p.name) {
            Ok(vs) => match vs.first() {
                Some(v) => Some((
                    registry_download(&p.name, v)?.0,
                    format!(
                        "{} {} of the registry",
                        p.name,
                        v["version"].as_str().unwrap_or("")
                    ),
                )),
                None => None,
            },
            Err(e) if e.ends_with("is not in the registry") => {
                println!(
                    "\nthe first version of {}: nothing to compare it with",
                    p.name
                );
                return Ok(());
            }
            Err(e) => {
                println!("\nnot compared with the registry ({e}): pass --against <folder> with the version before");
                return Ok(());
            }
        },
    };
    let Some((old_dir, what)) = before else {
        println!(
            "\nthe first version of {}: nothing to compare it with",
            p.name
        );
        return Ok(());
    };
    let (ot, op, oalias) = harness(&old_dir.0)?;
    if op.name != p.name {
        return Err(format!(
            "{what} is the connector `{}`, not `{}`",
            op.name, p.name
        ));
    }
    let oproject = typerule_sema::Project::load(&ot.0).map_err(|e| e.to_string())?;
    let old = api(&oproject, &oalias).map_err(|e| format!("{what}: {e}"))?;
    let changes = compare(&old, &new);
    println!("\ncompared with {what} ({}):", op.version);
    if changes.is_empty() {
        println!("  the same API");
    }
    for (breaking, c) in &changes {
        println!(
            "  {} {c}",
            if *breaking { "breaking:" } else { "added:   " }
        );
    }
    let breaking = changes.iter().any(|(b, _)| *b);
    let added = changes.iter().any(|(b, _)| !*b);
    let verdict = version_follows(&op.version, &p.version, breaking, added)?;
    println!("\n✓ {verdict}");
    Ok(())
}
