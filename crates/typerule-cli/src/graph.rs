//! `typerule graph state|sequence|rules|formula <subject> [path] [--format text|svg|json] [--depth n]
//! [--out file]`: a diagram of the code (typerule_analysis::graphs), one subject at a time.

use std::path::PathBuf;
use std::process::ExitCode;

pub fn main(args: &[String]) -> ExitCode {
    let mut pos = super::positionals(args, &["--format", "--depth", "--out", "--test"]);
    // `sequence --test "name" [path]`: no subject, the test is
    if args.iter().any(|a| a == "--test") && pos.len() <= 2 {
        pos.insert(1, String::new());
    }
    let (Some(kind), Some(subject)) = (pos.first(), pos.get(1)) else {
        eprintln!("usage: typerule graph <kind> <subject> [path] [--format text|svg|json] [--depth n] [--out file]\n       typerule graph sequence --test \"name\" [path]");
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
    // `sequence --test "name"`: what the test did, recorded as it ran
    if let Some(test) = super::flag(args, "--test") {
        let results = match typerule_runtime::run_tests_explained(&project, Some(&test), None) {
            Ok(r) => r,
            Err(_) => {
                eprintln!("error: the project has errors, run `typerule check`");
                return ExitCode::FAILURE;
            }
        };
        let Some(r) = results.first() else {
            eprintln!("error: no test named like `{test}`");
            return ExitCode::FAILURE;
        };
        let text = typerule_runtime::sequence_of(
            model,
            r.explain.as_ref().unwrap_or(&Default::default()),
            &r.name,
        );
        return match out {
            Some(file) => match std::fs::write(&file, text) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("error: {file}: {e}");
                    ExitCode::FAILURE
                }
            },
            None => {
                println!("{text}");
                ExitCode::SUCCESS
            }
        };
    }
    let g = match typerule_analysis::graphs::diagram(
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
        // Mermaid for a state, a sequence, a formula; Markdown for the rules
        "text" | "mermaid" | "markdown" => g.text(),
        "svg" => match g.svg(typerule_analysis::graphs::Theme::Auto) {
            Some(s) => s,
            None => {
                eprintln!("error: a {} diagram is Mermaid text, drawn by Mermaid (Studio, the code editors, GitHub; `mmdc` makes an SVG of it)", g.kind);
                return ExitCode::FAILURE;
            }
        },
        "json" => match serde_json::to_string_pretty(&g) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("error: {e}");
                return ExitCode::FAILURE;
            }
        },
        other => {
            eprintln!("error: no format `{other}`: text, mermaid, svg or json");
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
