//! `typerule locales`: the project's translations kept in step with its code.
//!
//! - `extract [path]`: `locales/messages.pot`, the template: every name of the model and every
//!   text of the interface files a reader sees, with what each is in a comment;
//! - `update <language>… | --all [path]`: `locales/<language>.po` brought in step with the
//!   template (made when missing): translations kept, new entries empty, a text that changed
//!   carried over as `fuzzy`, what the project no longer has kept as obsolete (`#~`);
//! - `todo <language> [path] [-o file]`: only what is left to translate or to look at again,
//!   to give a translator or a language model;
//! - `merge <language> <file> [path]`: the translations of that file taken in, then checked.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use typerule_sema::locales::{self, Catalog};
use typerule_sema::LOCALES_DIR;

const USAGE: &str = "usage:\n  typerule locales extract [path]                     locales/messages.pot from the project\n  typerule locales update <language>…|--all [path]    locales/<language>.po in step with the code\n  typerule locales todo <language> [path] [-o file]   what is left to translate (for a translator or a model)\n  typerule locales merge <language> <file> [path]     its translations taken into locales/<language>.po";

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("error: {msg}");
    ExitCode::FAILURE
}

/// The project and its template, from a path inside it.
fn template(path: &Path) -> Result<(PathBuf, Catalog), ExitCode> {
    let (root, project) = super::load(path)?;
    let checked = typerule_analysis::check(&project);
    let Some(model) = checked.model.as_ref() else {
        return Err(fail(
            "the project does not check: `typerule check` says why",
        ));
    };
    Ok((root.clone(), typerule_analysis::catalog(&project, model)))
}

fn read(path: &Path) -> Result<Catalog, ExitCode> {
    let text =
        std::fs::read_to_string(path).map_err(|e| fail(format!("{}: {e}", path.display())))?;
    locales::parse(&text).map_err(|(line, e)| fail(format!("{}, line {line}: {e}", path.display())))
}

fn write(path: &Path, cat: &Catalog) -> Result<(), ExitCode> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| fail(format!("{}: {e}", dir.display())))?;
    }
    std::fs::write(path, locales::write(cat)).map_err(|e| fail(format!("{}: {e}", path.display())))
}

/// The languages of the project's `.po` files.
fn languages(root: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(root.join(LOCALES_DIR))
        .into_iter()
        .flatten()
        .filter_map(|e| e.ok()) // fallback: an entry that cannot be read is no language
        .filter_map(|e| {
            let p = e.path();
            (p.extension().is_some_and(|x| x == "po"))
                .then(|| p.file_stem()?.to_str().map(str::to_string))
                .flatten()
        })
        .collect();
    out.sort();
    out
}

pub fn main(args: &[String]) -> ExitCode {
    let flag = |f: &str| args.iter().any(|a| a == f);
    let at_o = args.iter().position(|a| a == "-o");
    let out_file = at_o.and_then(|i| args.get(i + 1)).map(PathBuf::from);
    // the words, without the flags and the file after `-o`
    let words: Vec<&str> = args
        .iter()
        .enumerate()
        .filter(|(i, a)| !a.starts_with('-') && at_o.is_none_or(|o| *i != o + 1))
        .map(|(_, a)| a.as_str())
        .collect();
    // the last word is the project when it is a directory
    let (words, path) = match words.split_last() {
        Some((last, rest)) if words.len() > 1 && Path::new(last).is_dir() => {
            (rest.to_vec(), PathBuf::from(last))
        }
        _ => (words.clone(), PathBuf::from(".")),
    };
    let r = match words.as_slice() {
        ["extract"] => extract(&path),
        ["update", langs @ ..] if !langs.is_empty() || flag("--all") => {
            update(&path, langs, flag("--all"))
        }
        ["todo", lang] => todo(&path, lang, out_file.as_deref()),
        ["merge", lang, file] => merge(&path, lang, Path::new(file)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(c) => c,
    }
}

fn extract(path: &Path) -> Result<(), ExitCode> {
    let (root, t) = template(path)?;
    let file = root.join(LOCALES_DIR).join("messages.pot");
    write(&file, &t)?;
    let texts = t.entries.iter().filter(|e| e.context.is_none()).count();
    eprintln!(
        "✓ {}: {} names, {texts} texts",
        file.strip_prefix(&root).unwrap_or(&file).display(),
        t.entries.len() - texts
    );
    Ok(())
}

fn update(path: &Path, langs: &[&str], all: bool) -> Result<(), ExitCode> {
    let (root, t) = template(path)?;
    let (_, project) = super::load(path)?;
    let checked = typerule_analysis::check(&project);
    let model = checked
        .model
        .as_ref()
        .ok_or_else(|| fail("the project does not check"))?;
    let mut list: Vec<String> = langs.iter().map(|l| l.to_string()).collect();
    if all {
        list.extend(languages(&root));
    }
    list.sort();
    list.dedup();
    if list.is_empty() {
        return Err(fail(
            "no language: `typerule locales update it` (or --all for those in locales/)",
        ));
    }
    write(&root.join(LOCALES_DIR).join("messages.pot"), &t)?;
    for lang in list {
        if !locales::is_language(&lang) {
            return Err(fail(format!(
                "`{lang}` is not a language (`it`, `de`, `pt-BR`)"
            )));
        }
        let file = root.join(LOCALES_DIR).join(format!("{lang}.po"));
        let old = if file.exists() {
            Some(read(&file)?)
        } else {
            None
        };
        let new = locales::update(old.as_ref(), &t, &lang, |e| {
            typerule_analysis::known_entry(model, &t, e)
        });
        write(&file, &new)?;
        let live: Vec<_> = new.entries.iter().filter(|e| !e.obsolete).collect();
        let done = live.iter().filter(|e| e.translated() && !e.fuzzy()).count();
        let fuzzy = live.iter().filter(|e| e.fuzzy()).count();
        let gone = new.entries.len() - live.len();
        eprintln!(
            "✓ {}: {done} of {} translated{}{}",
            file.strip_prefix(&root).unwrap_or(&file).display(),
            live.len(),
            if fuzzy > 0 {
                format!(", {fuzzy} to look at again")
            } else {
                String::new()
            },
            if gone > 0 {
                format!(", {gone} obsolete kept")
            } else {
                String::new()
            },
        );
    }
    Ok(())
}

fn todo(path: &Path, lang: &str, out: Option<&Path>) -> Result<(), ExitCode> {
    let (root, _) = super::load(path)?;
    let file = root.join(LOCALES_DIR).join(format!("{lang}.po"));
    if !file.exists() {
        return Err(fail(format!(
            "no {}: `typerule locales update {lang}` makes it",
            file.display()
        )));
    }
    let t = locales::todo(&read(&file)?);
    match out {
        Some(o) => {
            write(o, &t)?;
            eprintln!(
                "✓ {}: {} entries to translate",
                o.display(),
                t.entries.len()
            );
        }
        None => print!("{}", locales::write(&t)),
    }
    Ok(())
}

fn merge(path: &Path, lang: &str, from: &Path) -> Result<(), ExitCode> {
    let (root, _) = super::load(path)?;
    let file = root.join(LOCALES_DIR).join(format!("{lang}.po"));
    if !file.exists() {
        return Err(fail(format!(
            "no {}: `typerule locales update {lang}` makes it",
            file.display()
        )));
    }
    let mut cat = read(&file)?;
    let n = locales::merge(&mut cat, &read(from)?);
    write(&file, &cat)?;
    eprintln!(
        "✓ {n} translations taken into {}",
        file.strip_prefix(&root).unwrap_or(&file).display()
    );
    // what it says now (the values kept, the plural forms)
    let (_, project) = super::load(path)?;
    let problems: Vec<_> = typerule_analysis::check(&project)
        .diagnostics
        .into_iter()
        .filter(|d| {
            project.file(d.file).path == file && d.severity == typerule_sema::Severity::Error
        })
        .collect();
    for d in &problems {
        eprintln!("error: {}", d.message);
    }
    if problems.is_empty() {
        Ok(())
    } else {
        Err(ExitCode::FAILURE)
    }
}
