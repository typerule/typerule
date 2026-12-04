//! Project loading, modules, imports, `extend` and name resolution (phase 2).
//!
//! A project is a directory with a `typerule.toml`. Every `.tr` file below it is a module
//! named after its path: `core/money.tr` → `core.money`. Files under `tests/` and
//! `migrations/` are *scripts*: they see every declaration of the project without imports.
//! The connectors it declares (`[connectors]`) are vendored in `connectors/<alias>/`, their files
//! modules `connectors.<alias>.<file>` (`connectors`).

pub mod connectors;
pub mod ide;
pub mod locales;
pub mod manifest;
mod resolve;
pub mod starter;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use typerule_syntax::{Parse, TextRange};

pub use resolve::{
    Analysis, Decl, DeclId, DeclKind, Member, MemberKind, Reference, Target,
    BUILTIN_TYPES as BUILTIN_TYPE_NAMES,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileKind {
    Module,
    Script,
    /// The standard library, embedded in the compiler and visible everywhere.
    Std,
    /// An interface file (`interfaces/**/*.tri`: apps and saved views). It is not TypeRule code:
    /// its text is checked by `typerule_tri::check` (its `parse` is that of an empty file).
    Interface,
    /// A translation of the project's names and texts (`locales/it.po`): checked against the model
    /// (`typerule_analysis`), sent to the web client with it; not code either.
    Locale,
}

/// The standard library sources, bundled into the binary.
pub const STD_SOURCES: &[(&str, &str)] = &[
    ("money", include_str!("../../../std/money.tr")),
    ("uom", include_str!("../../../std/uom.tr")),
    ("org", include_str!("../../../std/org.tr")),
    ("time", include_str!("../../../std/time.tr")),
    ("finance", include_str!("../../../std/finance.tr")),
    ("calendar", include_str!("../../../std/calendar.tr")),
];

/// The families of units a project may add to those of `std.uom` (`[project] units = ["us"]`
/// in typerule.toml): their name, their source, and the families they bring with them.
pub const STD_UNITS: &[(&str, &str, &[&str])] = &[
    (
        "customary",
        include_str!("../../../std/units/customary.tr"),
        &[],
    ),
    (
        "us",
        include_str!("../../../std/units/us.tr"),
        &["customary"],
    ),
    (
        "imperial",
        include_str!("../../../std/units/imperial.tr"),
        &["customary"],
    ),
    (
        "engineering",
        include_str!("../../../std/units/engineering.tr"),
        &[],
    ),
];

/// The families of units a project asks for in its typerule.toml (`[project] units = ["us"]`),
/// with those they bring, in the order of `STD_UNITS`; or why they cannot be read.
pub fn read_units(root: &Path) -> Result<Vec<&'static str>, String> {
    let Some(value) = project_setting(root, "units") else {
        return Ok(Vec::new());
    };
    let known = || {
        STD_UNITS
            .iter()
            .map(|(n, ..)| *n)
            .collect::<Vec<_>>()
            .join(", ")
    };
    let inner = value.trim();
    let Some(inner) = inner.strip_prefix('[').and_then(|v| v.strip_suffix(']')) else {
        return Err(format!("typerule.toml: units is a list of families of units, such as `units = [\"us\"]` (known: {})", known()));
    };
    let mut want: Vec<&str> = Vec::new();
    for name in inner
        .split(',')
        .map(|n| n.trim().trim_matches('"'))
        .filter(|n| !n.is_empty())
    {
        let Some((n, _, with)) = STD_UNITS.iter().find(|(n, ..)| *n == name) else {
            return Err(format!(
                "typerule.toml: units `{name}` is not a family of units (known: {})",
                known()
            ));
        };
        want.push(n);
        want.extend(with.iter());
    }
    Ok(STD_UNITS
        .iter()
        .map(|(n, ..)| *n)
        .filter(|n| want.contains(n))
        .collect())
}

/// Pseudo-directory of the standard library files.
pub fn std_dir() -> PathBuf {
    PathBuf::from("<std>")
}

pub struct SourceFile {
    pub id: FileId,
    pub path: PathBuf,
    pub module: String,
    pub text: String,
    pub parse: Parse,
    pub kind: FileKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
    /// how the code meets the database (`typerule_store::hints`): the editor shows it discreetly
    Hint,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub file: FileId,
    pub range: TextRange,
    pub severity: Severity,
    pub message: String,
}

pub struct Project {
    pub root: PathBuf,
    /// the edition of the language the project is written in (`edition` in typerule.toml)
    pub edition: String,
    /// the project's time zone (`timezone` in typerule.toml, an IANA name; default `UTC`): where
    /// `today()`, `.date`, `.hour` and a date-time made from a date and a time are read
    pub timezone: String,
    /// the variables and connections of typerule.toml (`manifest`)
    pub manifest: manifest::Manifest,
    /// the modules each vendored connector exports (`exports` of its connector.toml), by its
    /// alias: `from connectors.stripe import …` reads them
    pub exports: HashMap<String, Vec<String>>,
    files: Vec<SourceFile>,
}

/// The editions of the language this compiler reads. A project names one in typerule.toml
/// (`[project] edition = "2026"`); without it, the project is in the default one.
pub const EDITIONS: &[&str] = &["2026"];
pub const DEFAULT_EDITION: &str = "2026";

/// The edition a project declares in its typerule.toml (the default one when it declares none
/// or has no typerule.toml), or why it cannot be read.
pub fn read_edition(root: &Path) -> Result<String, String> {
    let Ok(text) = std::fs::read_to_string(root.join("typerule.toml")) else {
        return Ok(DEFAULT_EDITION.to_string());
    };
    let mut section = String::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            section = line
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_string();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if section == "project" && key.trim() == "edition" {
            let edition = value.trim().trim_matches('"').to_string();
            if !EDITIONS.contains(&edition.as_str()) {
                return Err(format!("typerule.toml: edition `{edition}` is not known to this version of TypeRule (known: {})", EDITIONS.join(", ")));
            }
            return Ok(edition);
        }
    }
    Ok(DEFAULT_EDITION.to_string())
}

/// A key of the `[project]` section of typerule.toml, if set.
fn project_setting(root: &Path, want: &str) -> Option<String> {
    let text = std::fs::read_to_string(root.join("typerule.toml")).ok()?;
    let mut section = String::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            section = line
                .trim_matches(|c| c == '[' || c == ']')
                .trim()
                .to_string();
            continue;
        }
        if let Some((key, value)) = line.split_once('=') {
            if section == "project" && key.trim() == want {
                return Some(value.trim().trim_matches('"').to_string());
            }
        }
    }
    None
}

/// Whether a name is a time zone of the IANA database (`Europe/Rome`, `UTC`).
pub fn is_timezone(name: &str) -> bool {
    name.parse::<chrono_tz::Tz>().is_ok()
}

/// The time zone a project declares in its typerule.toml (UTC when it declares none), or why it
/// cannot be used.
pub fn read_timezone(root: &Path) -> Result<String, String> {
    match project_setting(root, "timezone") {
        None => Ok("UTC".into()),
        Some(tz) if is_timezone(&tz) => Ok(tz),
        Some(tz) => Err(format!("typerule.toml: timezone `{tz}` is not a time zone (an IANA name such as `Europe/Rome`, `America/New_York` or `UTC`)")),
    }
}

const SCRIPT_DIRS: &[&str] = &["tests", "migrations"];

/// The directory of a project's interface files (`.tri`).
pub const INTERFACES_DIR: &str = "interfaces";
/// The directory of a project's translations (`it.po`, `de.po`…, and `messages.pot`).
pub const LOCALES_DIR: &str = "locales";

impl Project {
    pub fn load(root: &Path) -> std::io::Result<Project> {
        Project::load_with_overlays(root, &HashMap::new())
    }

    /// Load from disk, replacing file contents with `overlays` (unsaved editor buffers).
    pub fn load_with_overlays(
        root: &Path,
        overlays: &HashMap<PathBuf, String>,
    ) -> std::io::Result<Project> {
        read_edition(root).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        read_timezone(root).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        read_units(root).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        manifest::read(root)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let mut paths = Vec::new();
        collect_tr(root, &mut paths)?;
        let interfaces = root.join(INTERFACES_DIR);
        if interfaces.is_dir() {
            collect_tri(&interfaces, &mut paths)?;
        }
        let locales = root.join(LOCALES_DIR);
        if locales.is_dir() {
            for entry in std::fs::read_dir(&locales)? {
                let p = entry?.path();
                if p.extension().is_some_and(|e| e == "po") && p.is_file() {
                    paths.push(p);
                }
            }
        }
        for p in overlays.keys() {
            let code = p.extension().is_some_and(|e| e == "tr" || e == "trp");
            let interface = p.extension().is_some_and(|e| e == "tri") && p.starts_with(&interfaces);
            let locale =
                p.extension().is_some_and(|e| e == "po") && p.parent() == Some(locales.as_path());
            if p.starts_with(root) && (code || interface || locale) && !paths.contains(p) {
                paths.push(p.clone());
            }
        }
        let aliases = connectors::aliases(root);
        paths.retain(|p| !outside_connectors(root, &aliases, p));
        paths.sort();
        let mut sources = Vec::new();
        for path in paths {
            let text = match overlays.get(&path) {
                Some(t) => t.clone(),
                None => std::fs::read_to_string(&path)?,
            };
            sources.push((path, text));
        }
        Ok(Project::from_sources(root, sources))
    }

    pub fn from_sources(root: &Path, sources: Vec<(PathBuf, String)>) -> Project {
        let mut files: Vec<SourceFile> = STD_SOURCES
            .iter()
            .map(|(name, text)| SourceFile {
                id: FileId(0),
                path: std_dir().join(format!("{name}.tr")),
                module: format!("std.{name}"),
                text: text.to_string(),
                parse: typerule_syntax::parse(text),
                kind: FileKind::Std,
            })
            .collect();
        // the families of units the project asks for, after `std.uom`
        let families = read_units(root).unwrap_or_default(); // fallback: `load` refused a wrong one
        for name in families {
            let text = STD_UNITS
                .iter()
                .find(|(n, ..)| *n == name)
                .map_or("", |(_, t, _)| t);
            files.push(SourceFile {
                id: FileId(0),
                path: std_dir().join(format!("units/{name}.tr")),
                module: format!("std.units.{name}"),
                text: text.to_string(),
                parse: typerule_syntax::parse(text),
                kind: FileKind::Std,
            });
        }
        for (path, text) in sources {
            let rel = path.strip_prefix(root).unwrap_or(&path).to_path_buf();
            if path.extension().is_some_and(|e| e == "tri") {
                let module = format!(
                    "tri:{}",
                    rel.with_extension("").to_string_lossy().replace('\\', "/")
                );
                let parse = typerule_syntax::parse("");
                files.push(SourceFile {
                    id: FileId(0),
                    path,
                    module,
                    text,
                    parse,
                    kind: FileKind::Interface,
                });
                continue;
            }
            if path.extension().is_some_and(|e| e == "po")
                && rel.parent() == Some(Path::new(LOCALES_DIR))
            {
                let module = format!(
                    "locale:{}",
                    rel.file_stem().and_then(|s| s.to_str()).unwrap_or("")
                );
                files.push(SourceFile {
                    id: FileId(0),
                    path,
                    module,
                    text,
                    parse: typerule_syntax::parse(""),
                    kind: FileKind::Locale,
                });
                continue;
            }
            let module = module_name(&rel);
            let kind = match rel.components().next().and_then(|c| c.as_os_str().to_str()) {
                Some(first) if SCRIPT_DIRS.contains(&first) && rel.components().count() > 1 => {
                    FileKind::Script
                }
                _ => FileKind::Module,
            };
            let parse = typerule_syntax::parse(&text);
            files.push(SourceFile {
                id: FileId(0),
                path,
                module,
                text,
                parse,
                kind,
            });
        }
        for (i, f) in files.iter_mut().enumerate() {
            f.id = FileId(i as u32);
        }
        // read again here (it was checked by `load`): projects built from sources keep it too
        let edition = read_edition(root).unwrap_or_else(|_| DEFAULT_EDITION.to_string());
        let timezone = read_timezone(root).unwrap_or_else(|_| "UTC".to_string());
        let manifest = manifest::read(root).unwrap_or_default();
        let exports = manifest
            .connectors
            .iter()
            .filter_map(|c| {
                // (a connector without a readable connector.toml is reported by `verify`, and by
                // the imports that need its exports)
                let p =
                    connectors::read_package(&root.join(connectors::DIR).join(&c.alias)).ok()?; // fallback: it exports nothing
                Some((c.alias.clone(), p.exports))
            })
            .collect();
        Project {
            root: root.to_path_buf(),
            edition,
            timezone,
            manifest,
            exports,
            files,
        }
    }

    /// The code written by the user: `.tr` modules and scripts (not the standard library, not
    /// interface files).
    pub fn user_files(&self) -> impl Iterator<Item = &SourceFile> {
        self.files
            .iter()
            .filter(|f| matches!(f.kind, FileKind::Module | FileKind::Script))
    }

    /// The interface files (`interfaces/**/*.tri`).
    pub fn interface_files(&self) -> impl Iterator<Item = &SourceFile> {
        self.files.iter().filter(|f| f.kind == FileKind::Interface)
    }

    /// The translations (`locales/*.toml`), with their language (the file's name: `it`).
    pub fn locale_files(&self) -> impl Iterator<Item = (&str, &SourceFile)> {
        self.files
            .iter()
            .filter(|f| f.kind == FileKind::Locale)
            .map(|f| (f.module.strip_prefix("locale:").unwrap_or(""), f))
    }

    /// The same project with more script files (generated code, checked with the project).
    pub fn with_scripts(&self, scripts: Vec<(PathBuf, String)>) -> Project {
        let mut sources: Vec<(PathBuf, String)> = self
            .files
            .iter()
            .filter(|f| f.kind != FileKind::Std)
            .map(|f| (f.path.clone(), f.text.clone()))
            .collect();
        sources.extend(scripts);
        Project::from_sources(&self.root, sources)
    }

    pub fn files(&self) -> impl Iterator<Item = &SourceFile> {
        self.files.iter()
    }

    pub fn file(&self, id: FileId) -> &SourceFile {
        &self.files[id.0 as usize]
    }

    pub fn file_by_path(&self, path: &Path) -> Option<&SourceFile> {
        self.files.iter().find(|f| f.path == path)
    }

    pub fn analyze(&self) -> Analysis {
        resolve::analyze(self)
    }
}

/// Whether a file under `connectors/` is not part of the project: in a project that declares
/// `[connectors]`, the folder holds them, and of each only its modules (its `tests/` are run
/// by `typerule connectors test`).
fn outside_connectors(root: &Path, aliases: &[String], path: &Path) -> bool {
    if aliases.is_empty() {
        return false;
    }
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.first().map(String::as_str) != Some(connectors::DIR) {
        return false;
    }
    match parts.get(1) {
        Some(alias) if aliases.contains(alias) => parts.len() > 3 && parts[2] == "tests",
        _ => true,
    }
}

/// `core/money.tr` → `core.money`, `tests/a.test.tr` → `tests.a.test`.
pub fn module_name(rel: &Path) -> String {
    let s = rel.with_extension("");
    s.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(".")
}

fn collect_tr(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if path.is_dir() {
            if name.starts_with('.') || name == "target" || name == "node_modules" {
                continue;
            }
            // a nested project is not part of this one
            if path.join("typerule.toml").exists() {
                continue;
            }
            collect_tr(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "tr" || e == "trp") {
            out.push(path);
        }
    }
    Ok(())
}

fn collect_tri(dir: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect_tri(&path, out)?;
        } else if path.extension().is_some_and(|e| e == "tri") {
            out.push(path);
        }
    }
    Ok(())
}

/// Nearest directory containing `typerule.toml`, starting from `path` (file or directory).
pub fn find_project_root(path: &Path) -> Option<PathBuf> {
    let path = std::fs::canonicalize(path).ok()?;
    let start = if path.is_file() {
        path.parent()?.to_path_buf()
    } else {
        path
    };
    start
        .ancestors()
        .find(|d| d.join("typerule.toml").is_file())
        .map(Path::to_path_buf)
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-sema/src/lib.edition_tests.rs"]
mod edition_tests;
