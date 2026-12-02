//! `typerule explain <tx> [--replay]` and `typerule why-not <Entity#id>`: why the data is what it
//! is, asked to a running server (`typerule dev`, `typerule serve`, the cloud) through
//! `POST /v1/explain` (typerule-server/src/engine/explain.rs), with an API token
//! (`typerule token create`, or TYPERULE_TOKEN).
//!
//!     typerule explain 812 [--replay] [--server URL] [--token T] [--json]
//!     typerule why-not Order#12 [--server URL] [--token T] [--json]

use serde_json::{json, Value as J};
use std::process::ExitCode;

fn ask(args: &[String], body: J) -> Result<J, String> {
    let server = super::flag(args, "--server").unwrap_or_else(|| "http://localhost:8080".into());
    let token = super::flag(args, "--token").or_else(|| std::env::var("TYPERULE_TOKEN").ok()); // fallback: no token, the server says what it needs
    let (status, answer) = super::http::json(
        "POST",
        &format!("{}/v1/explain", server.trim_end_matches('/')),
        token.as_deref(),
        Some(&body),
    )?;
    if status >= 400 {
        return Err(answer["error"]
            .as_str()
            .map_or_else(|| format!("HTTP {status}"), str::to_string));
    }
    Ok(answer)
}

fn shown(v: &J) -> String {
    match v {
        J::Null => "none".into(),
        J::String(s) => s.clone(),
        other => other.to_string(),
    }
}

pub fn explain(args: &[String]) -> ExitCode {
    let pos = super::positionals(args, &["--server", "--token"]);
    let Some(Ok(tx)) = pos.first().map(|t| t.parse::<u64>()) else {
        eprintln!("usage: typerule explain <tx> [--replay] [--server URL] [--token T] [--json]");
        return ExitCode::FAILURE;
    };
    let replay = args.iter().any(|a| a == "--replay");
    let a = match ask(args, json!({ "op": "tx", "tx": tx, "replay": replay })) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&a).unwrap_or_default()); // fallback: never, a value read as JSON
        return ExitCode::SUCCESS;
    }
    println!(
        "transaction {tx}, {} by user {}",
        shown(&a["at"]),
        shown(&a["user"])
    );
    println!("  cause: {}", shown(&a["cause"]));
    if !a["request"].is_null() {
        println!("  asked: {}", a["request"]);
    }
    for g in a["writes"].as_array().into_iter().flatten() {
        let origin = g["origin"]
            .as_str()
            .filter(|o| !o.is_empty())
            .unwrap_or("(not kept: a transaction before the origins were)");
        println!("\n  {origin}");
        for w in g["writes"].as_array().into_iter().flatten() {
            let rec = w["record"].as_str().unwrap_or("");
            let f = w["field"].as_str().unwrap_or("");
            if w["old"].is_null() {
                println!("    {rec}.{f} = {}", shown(&w["new"]));
            } else {
                println!("    {rec}.{f}: {} → {}", shown(&w["old"]), shown(&w["new"]));
            }
        }
    }
    if a["more"] == json!(true) {
        println!("    … (the first 500 writes)");
    }
    if let Some(r) = a.get("replay") {
        println!();
        match r["error"].as_str() {
            Some(e) => println!("replay: {e}"),
            None => {
                if r["same_code"] != json!(true) {
                    println!(
                        "replay with the code of now: the transaction ran with other code ({})",
                        shown(&a["code"])
                    );
                }
                println!(
                    "replay, step by step (it ended {}):\n{}",
                    shown(&r["ended"]),
                    r["text"].as_str().unwrap_or("")
                );
            }
        }
    }
    ExitCode::SUCCESS
}

pub fn why_not(args: &[String]) -> ExitCode {
    let pos = super::positionals(args, &["--server", "--token"]);
    let record = pos.first().and_then(|r| r.split_once('#'));
    let Some((ent, Ok(id))) = record.map(|(e, i)| (e.to_string(), i.parse::<u64>())) else {
        eprintln!("usage: typerule why-not <Entity#id> [--server URL] [--token T] [--json]");
        return ExitCode::FAILURE;
    };
    let a = match ask(args, json!({ "op": "why-not", "entity": ent, "id": id })) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };
    if args.iter().any(|a| a == "--json") {
        println!("{}", serde_json::to_string_pretty(&a).unwrap_or_default()); // fallback: never, a value read as JSON
        return ExitCode::SUCCESS;
    }
    println!("{}", shown(&a["record"]));
    let cs = a["conditions"].as_array().cloned().unwrap_or_default(); // fallback: an answer without conditions has none
    if cs.is_empty() {
        println!("  no reaction `becomes` and no automatic transition of its state");
    }
    for c in cs {
        println!("\n  {}\n    now: {}", shown(&c["rule"]), shown(&c["now"]));
        for r in c["reads"].as_array().into_iter().flatten() {
            println!("    {} = {}", shown(&r["field"]), shown(&r["value"]));
        }
    }
    for p in a["parked"].as_array().into_iter().flatten() {
        println!(
            "\n  parked by the sweep since {} ({} tries): {}",
            shown(&p["since"]),
            shown(&p["tries"]),
            shown(&p["error"])
        );
    }
    ExitCode::SUCCESS
}
