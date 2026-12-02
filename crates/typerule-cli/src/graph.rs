//! `typerule graph <kind> <subject> [path] [--format svg|mermaid|json] [--depth n] [--out file]`:
//! a diagram of the code (typerule_analysis::graphs), one subject at a time.

use std::path::PathBuf;
use std::process::ExitCode;

pub fn main(args: &[String]) -> ExitCode {
    let pos = super::positionals(args, &["--format", "--depth", "--out"]);
    let (Some(kind), Some(subject)) = (pos.first(), pos.get(1)) else {
        eprintln!("usage: typerule graph <kind> <subject> [path] [--format svg|mermaid|json] [--depth n] [--out file]");
        for (k, what) in typerule_analysis::graphs::KINDS {
            eprintln!("  {k:<8} {what}");
        }
        return ExitCode::FAILURE;
    };
    let path = pos.get(2).map_or_else(|| PathBuf::from("."), PathBuf::from);
    let out = super::flag(args, "--out");
    let format = super::flag(args, "--format").unwrap_or_else(|| {
        match out
            .as_deref()
            .and_then(|o| o.rsplit_once('.'))
            .map(|(_, x)| x)
        {
            Some("svg") => "svg".into(),
            Some("json") => "json".into(),
            _ => "mermaid".into(),
        }
    });
    let depth = match super::flag(args, "--depth").map(|d| d.parse::<usize>()) {
        None => None,
        Some(Ok(d)) => Some(d),
        Some(Err(_)) => {
            eprintln!("error: --depth takes a whole number");
            return ExitCode::FAILURE;
        }
    };
    let (_, project) = match super::load(&path) {
        Ok(x) => x,
        Err(c) => return c,
    };
    let checked = typerule_analysis::check(&project);
    let Some(model) = &checked.model else {
        eprintln!("error: the project has errors, run `typerule check`");
        return ExitCode::FAILURE;
    };
    let g = match typerule_analysis::graphs::graph(
        &project,
        model,
        &checked.report,
        kind,
        subject,
        depth,
    ) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    let text = match format.as_str() {
        "svg" => typerule_analysis::graphs::svg(&g),
        "mermaid" => typerule_analysis::graphs::mermaid(&g),
        "json" => match serde_json::to_string_pretty(&g) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        },
        other => {
            eprintln!("error: no format `{other}`: svg, mermaid or json");
            return ExitCode::FAILURE;
        }
    };
    for o in &g.omitted {
        eprintln!("left out: {o}");
    }
    match out {
        Some(file) => match std::fs::write(&file, text) {
            Ok(()) => {
                eprintln!("✓ {file}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("error: {file}: {e}");
                ExitCode::FAILURE
            }
        },
        None => {
            println!("{text}");
            ExitCode::SUCCESS
        }
    }
}
