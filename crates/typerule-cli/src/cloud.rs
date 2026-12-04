//! `typerule cloud …`: the client of TypeRule Cloud's API (`api.typerule.com`).
//!
//! `login` is the OAuth device flow: it shows a code, the person approves it in the console
//! (from any machine: nothing secret is typed there), and the token it gets is kept in
//! `~/.config/typerule/cloud.json`, readable by the user only.
//!
//! Every request says the CLI's version (`x-typerule-version`). A version the cloud no longer
//! supports gets 426 `cli_too_old`: in a terminal the CLI offers to upgrade and runs the
//! command again with the new binary; elsewhere (CI) it stops with the command to run.

use crate::{http, upgrade};
use serde_json::{json, Value};
use std::io::{IsTerminal, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

const USAGE: &str = "usage: typerule cloud <command>

  login [--no-browser]   sign in this machine (approve the code in the console)
  logout                 revoke this machine's token and forget it
  whoami                 the account signed in
  deploy [path] [-m msg] the project online (it is linked, and made, on the first deploy)
  link [path] [--name n] [--team slug]   this folder to a cloud project
  deploys [path]         the deploys of the project
  rollback [number] [path]   the deploy before (or #number) online again
  projects               the projects of your teams
  token create <name> | list | revoke <id> [path]   tokens for CI (TYPERULE_TOKEN)
  env list | set <NAME> [value] | unset <NAME> | pull   the values of the variables of typerule.toml
                         (production, or --environment <label>; `set` without a value reads it hidden)
  connections list | add <connector> --label L [--version 1] [--setting k=v …]
              | bind <label> --as <name> --environment <label> | unbind <label> --environment <label>
              | copy <name…> --environment <label> | remove <label>
                         the project's connections (beta): accounts of other systems whose
                         settings an environment's app gets as variables (`--project p`)

Environment: TYPERULE_CLOUD_API (default https://api.typerule.com), TYPERULE_TOKEN (CI)";

const DEFAULT_API: &str = "https://api.typerule.com";

pub fn main(args: &[String]) -> ExitCode {
    let r = match args.first().map(String::as_str) {
        Some("login") => login(args.iter().any(|a| a == "--no-browser")),
        Some("logout") => logout(),
        Some("whoami") => whoami(),
        Some("deploy") => crate::deploy::deploy(&args[1..]),
        Some("link") => crate::deploy::link(&args[1..]),
        Some("deploys") => crate::deploy::deploys(&args[1..]),
        Some("rollback") => crate::deploy::rollback(&args[1..]),
        Some("projects") => crate::deploy::projects(&args[1..]),
        Some("token") => crate::deploy::token_cmd(&args[1..]),
        Some("env") => crate::deploy::env_cmd(&args[1..]),
        Some("connections") => connections(&args[1..]),
        Some("help" | "--help" | "-h") => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let code = match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(Failure::Message(e)) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
        Err(Failure::Exit(c)) => return c,
    };
    upgrade::notice();
    code
}

#[derive(Debug)]
pub enum Failure {
    Message(String),
    /// the command was run again by a newer binary: its exit code
    Exit(ExitCode),
}

impl From<String> for Failure {
    fn from(s: String) -> Failure {
        Failure::Message(s)
    }
}

impl From<&str> for Failure {
    fn from(s: &str) -> Failure {
        Failure::Message(s.into())
    }
}

type Result<T> = std::result::Result<T, Failure>;

pub fn config_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("XDG_CONFIG_HOME").filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d).join("typerule"));
    }
    let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
    Some(PathBuf::from(home).join(".config").join("typerule"))
}

fn config_path() -> std::result::Result<PathBuf, String> {
    if let Ok(p) = std::env::var("TYPERULE_CLOUD_CONFIG") {
        return Ok(PathBuf::from(p));
    }
    config_dir()
        .map(|d| d.join("cloud.json"))
        .ok_or_else(|| "no home directory".into())
}

fn saved() -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(config_path().ok()?).ok()?).ok()
}

fn save(v: &Value) -> std::result::Result<PathBuf, String> {
    let p = config_path()?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = p.with_extension("json.tmp");
    let text = serde_json::to_string_pretty(v).expect("JSON");
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        f.write_all(text.as_bytes())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, text).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("{}: {e}", p.display()))?;
    Ok(p)
}

fn api_base() -> String {
    std::env::var("TYPERULE_CLOUD_API")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| saved()?.get("api")?.as_str().map(str::to_owned))
        .unwrap_or_else(|| DEFAULT_API.into())
        .trim_end_matches('/')
        .to_string()
}

/// A refusal of the API: its `code` and message.
pub struct Refused {
    pub code: String,
    pub message: String,
}

/// One call to the API. Ok(JSON) on success; Err(Ok(refusal)) for an answer of the API;
/// Err(Err(failure)) when it could not be reached, or after an upgrade.
pub fn call(
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<&Value>,
) -> Result<std::result::Result<Value, Refused>> {
    let (status, v) = http::json(method, &format!("{}{path}", api_base()), token, body)
        .map_err(Failure::Message)?;
    if (200..300).contains(&status) {
        return Ok(Ok(v));
    }
    let code = v["code"].as_str().unwrap_or("error").to_string();
    let message = v["error"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("HTTP {status}"));
    if status == 426 || code == "cli_too_old" {
        return Err(too_old(&message, v["min_version"].as_str()));
    }
    Ok(Err(Refused { code, message }))
}

/// The forced upgrade: in a terminal, offer it and run the same command with the new binary.
fn too_old(message: &str, min: Option<&str>) -> Failure {
    let need = min
        .map(|m| format!(" (version {m} or newer is needed)"))
        .unwrap_or_default();
    eprintln!("{message}{need}");
    let interactive = std::io::stdin().is_terminal() && std::io::stderr().is_terminal();
    if !interactive {
        return Failure::Message(format!(
            "typerule {} is too old for TypeRule Cloud: run `typerule upgrade`",
            upgrade::VERSION
        ));
    }
    eprint!("Upgrade typerule now? [Y/n] ");
    let _ = std::io::stderr().flush();
    let mut answer = String::new();
    let _ = std::io::stdin().read_line(&mut answer);
    if matches!(answer.trim().to_ascii_lowercase().as_str(), "n" | "no") {
        return Failure::Message("not upgraded: run `typerule upgrade` when you are ready".into());
    }
    if let Err(e) = upgrade::upgrade_to(None, true) {
        return Failure::Message(format!("the upgrade failed: {e}"));
    }
    // the same command, with the binary just installed
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return Failure::Message(e.to_string()),
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    match std::process::Command::new(exe).args(args).status() {
        Ok(s) => Failure::Exit(ExitCode::from(s.code().unwrap_or(1).clamp(0, 255) as u8)),
        Err(e) => Failure::Message(format!(
            "upgraded, but the command could not run again: {e}"
        )),
    }
}

fn hostname() -> String {
    std::env::var("HOSTNAME")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| {
            let o = std::process::Command::new("hostname").output().ok()?;
            Some(String::from_utf8_lossy(&o.stdout).trim().to_string()).filter(|h| !h.is_empty())
        })
        .unwrap_or_else(|| "this machine".into())
}

fn open_browser(url: &str) -> bool {
    // over SSH the browser is on another machine
    if std::env::var_os("SSH_CONNECTION").is_some() || std::env::var_os("SSH_TTY").is_some() {
        return false;
    }
    let r = if cfg!(target_os = "macos") {
        std::process::Command::new("open").arg(url).status()
    } else if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .status()
    } else {
        if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
            return false;
        }
        std::process::Command::new("xdg-open").arg(url).status()
    };
    r.map(|s| s.success()).unwrap_or(false)
}

fn login(no_browser: bool) -> Result<()> {
    let api = api_base();
    let start = call(
        "POST",
        "/v1/device/code",
        None,
        Some(&json!({ "client_name": format!("typerule CLI on {}", hostname()) })),
    )?
    .map_err(|r| r.message)?;
    let device = start["device_code"].as_str().ok_or("no device code")?;
    let user = start["user_code"].as_str().ok_or("no user code")?;
    let uri = start["verification_uri"].as_str().unwrap_or("");
    let full = start["verification_uri_complete"].as_str().unwrap_or(uri);
    let mut interval = start["interval"].as_u64().unwrap_or(5);
    let until = Instant::now() + Duration::from_secs(start["expires_in"].as_u64().unwrap_or(600));

    eprintln!("To sign in, open {uri} in a browser and enter the code:\n\n    {user}\n");
    if !no_browser && open_browser(full) {
        eprintln!("(the browser was opened; the page must show the same code)");
    }
    eprintln!("Waiting for the approval… (Ctrl-C to stop)");
    loop {
        if Instant::now() >= until {
            return Err(
                "the code expired before it was approved: run `typerule cloud login` again".into(),
            );
        }
        std::thread::sleep(Duration::from_secs(interval));
        match call(
            "POST",
            "/v1/device/token",
            None,
            Some(&json!({ "device_code": device })),
        ) {
            Ok(Ok(v)) => {
                let token = v["access_token"].as_str().ok_or("no token in the answer")?;
                let email = v["email"].as_str().unwrap_or("");
                // the token this machine had is revoked: one per machine
                if let Some(old) = saved().and_then(|s| s["token"].as_str().map(str::to_owned)) {
                    let _ = call("DELETE", "/v1/me/token", Some(&old), None);
                }
                let p = save(&json!({ "api": api, "token": token, "email": email }))?;
                eprintln!("Signed in as {email} (token in {}).", p.display());
                return Ok(());
            }
            Ok(Err(r)) if r.code == "authorization_pending" => {}
            Ok(Err(r)) if r.code == "slow_down" => interval += 5,
            Ok(Err(r)) => return Err(r.message.into()),
            // the network went away for a moment: keep waiting
            Err(Failure::Message(_)) => {}
            Err(f) => return Err(f),
        }
    }
}

pub fn saved_token() -> Option<String> {
    saved().and_then(|s| s["token"].as_str().map(str::to_owned))
}

/// The sources of a deploy, uploaded: like [`call`], with a .tar.gz body.
pub fn upload(
    path: &str,
    token: &str,
    body: Vec<u8>,
) -> Result<std::result::Result<Value, Refused>> {
    let (status, v) =
        http::upload(&format!("{}{path}", api_base()), token, body).map_err(Failure::Message)?;
    if (200..300).contains(&status) {
        return Ok(Ok(v));
    }
    let code = v["code"].as_str().unwrap_or("error").to_string();
    let message = v["error"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| format!("HTTP {status}"));
    if status == 426 || code == "cli_too_old" {
        return Err(too_old(&message, v["min_version"].as_str()));
    }
    Ok(Err(Refused { code, message }))
}

fn token() -> std::result::Result<String, String> {
    saved()
        .and_then(|s| s["token"].as_str().map(str::to_owned))
        .ok_or_else(|| "not signed in: run `typerule cloud login`".into())
}

fn whoami() -> Result<()> {
    let t = token()?;
    let v = call("GET", "/v1/me", Some(&t), None)?.map_err(|r| {
        if r.code == "bad_token" {
            "the token was revoked: run `typerule cloud login`".to_string()
        } else {
            r.message
        }
    })?;
    println!("{}", v["email"].as_str().unwrap_or("?"));
    for t in v["teams"].as_array().into_iter().flatten() {
        println!(
            "  {}  {} ({})",
            t["slug"].as_str().unwrap_or(""),
            t["name"].as_str().unwrap_or(""),
            t["role"].as_str().unwrap_or("")
        );
    }
    Ok(())
}

fn logout() -> Result<()> {
    let t = token()?;
    if let Err(r) = call("DELETE", "/v1/me/token", Some(&t), None)? {
        if r.code != "bad_token" {
            return Err(format!("{} (the token is kept: try again)", r.message).into());
        }
    }
    let p = config_path()?;
    std::fs::remove_file(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    eprintln!("Signed out: the token is revoked and removed.");
    Ok(())
}

/// The value of `--name value`.
fn flag(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

/// Every value of a flag that may repeat (`--setting k=v --setting k2=v2`).
fn flags(args: &[String], name: &str) -> Vec<String> {
    args.windows(2)
        .filter(|w| w[0] == name)
        .map(|w| w[1].clone())
        .collect()
}

/// The arguments that are not flags nor their values.
fn positional<'a>(args: &'a [String], with_value: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut skip = false;
    for a in args {
        if skip {
            skip = false;
        } else if with_value.contains(&a.as_str()) {
            skip = true;
        } else if !a.starts_with('-') {
            out.push(a.as_str());
        }
    }
    out
}

/// The cloud project: `--project`, else the one this folder is linked to.
fn linked_project(args: &[String]) -> std::result::Result<String, String> {
    if let Some(p) = flag(args, "--project") {
        return Ok(p);
    }
    let root = typerule_sema::find_project_root(std::path::Path::new("."))
        .ok_or("no typerule.toml here or above: pass --project <name>")?;
    let v: Value = std::fs::read_to_string(root.join(".typerule").join("cloud.json"))
        .ok() // fallback: unreadable: not linked, said just below
        .and_then(|t| serde_json::from_str(&t).ok()) // fallback: not JSON: not linked, said just below
        .ok_or("not linked: run `typerule cloud link`, or pass --project <name>")?;
    v["project"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "not linked: run `typerule cloud link`, or pass --project <name>".into())
}

/// A value typed in the terminal, hidden when it is secret.
fn ask(prompt: &str, hidden: bool) -> std::result::Result<String, String> {
    let stty = |arg: &str| {
        let _ = std::process::Command::new("stty") // fallback: no terminal to set: the value is typed visibly
            .arg(arg)
            .stdin(std::process::Stdio::inherit())
            .status();
    };
    eprint!("{prompt}: ");
    let _ = std::io::stderr().flush(); // fallback: the prompt shows with the next write
    if hidden {
        stty("-echo");
    }
    let mut line = String::new();
    let r = std::io::stdin().read_line(&mut line);
    if hidden {
        stty("echo");
        eprintln!();
    }
    r.map_err(|e| e.to_string())?;
    Ok(line.trim_end_matches(['\n', '\r']).to_string())
}

fn refused(r: Refused) -> Failure {
    Failure::Message(match r.code.as_str() {
        "bad_token" => "the token was revoked: run `typerule cloud login`".into(),
        _ => r.message,
    })
}

/// `connections list | add | bind | unbind | copy | remove`: the project's connections (beta).
fn connections(args: &[String]) -> Result<()> {
    const WITH_VALUE: [&str; 6] = [
        "--project",
        "--label",
        "--version",
        "--setting",
        "--as",
        "--environment",
    ];
    let usage = "usage: typerule cloud connections list | add <connector> --label L [--version 1] [--setting k=v …] | bind <label> --as <name> --environment <label> | unbind <label> --environment <label> [--as name] | copy <name…> --environment <label> | remove <label>   [--project p]";
    let t = token()?;
    let project = linked_project(args)?;
    let base = format!("/v1/projects/{project}/connections");
    let rest = args.get(1..).unwrap_or_default(); // fallback: no arguments: the usage
    let words = positional(rest, &WITH_VALUE);
    // the environment by its label; `production` is the project's production
    let environment = |need: bool| -> std::result::Result<Value, String> {
        match flag(args, "--environment") {
            Some(e) if e == "production" || e == project => Ok(Value::Null),
            Some(e) => Ok(Value::String(e)),
            None if need => {
                Err("--environment <label> is needed (`production`, or a preview's label)".into())
            }
            None => Ok(Value::Null),
        }
    };
    let list = || -> Result<Value> { call("GET", &base, Some(&t), None)?.map_err(refused) };
    let by_label = |label: &str| -> Result<Value> {
        let v = list()?;
        v["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|c| {
                c["label"]
                    .as_str()
                    .is_some_and(|l| l.eq_ignore_ascii_case(label))
            })
            .cloned()
            .ok_or_else(|| {
                Failure::Message(format!(
                    "no connection `{label}` in {project}: `typerule cloud connections list`"
                ))
            })
    };
    match args.first().map(String::as_str) {
        Some("list") => {
            let v = list()?;
            let all = v["connections"].as_array().cloned().unwrap_or_default(); // fallback: none listed
            if all.is_empty() {
                eprintln!(
                    "No connection in {project}: `typerule cloud connections add <connector> --label …`."
                );
            }
            for c in &all {
                let bound: Vec<String> = c["bindings"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|b| {
                        let e = b["environment"].as_str().unwrap_or("");
                        format!(
                            "{} as {}",
                            if e == project { "production" } else { e },
                            b["as"].as_str().unwrap_or("")
                        )
                    })
                    .collect();
                println!(
                    "{:<24} {} {}{}  {}",
                    c["label"].as_str().unwrap_or(""),
                    c["connector"].as_str().unwrap_or(""),
                    c["major"],
                    match (c["oauth"].as_bool(), c["signed_in"].as_bool()) {
                        (Some(true), Some(true)) => "  signed in",
                        (Some(true), _) => "  NOT SIGNED IN",
                        _ => "",
                    },
                    if bound.is_empty() {
                        "not bound".to_string()
                    } else {
                        bound.join(", ")
                    }
                );
                let settings: Vec<String> = c["settings"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(k, s)| match s["value"].as_str() {
                        Some(v) => format!("{k} = {v}"),
                        None => format!("{k} (secret)"),
                    })
                    .collect();
                if !settings.is_empty() {
                    println!("  {}", settings.join(", "));
                }
            }
            Ok(())
        }
        Some("add") => {
            let connector = *words.first().ok_or(usage)?;
            let label = flag(args, "--label").ok_or("--label is needed (`ACME live`)")?;
            let mut settings = serde_json::Map::new();
            for kv in flags(args, "--setting") {
                let (k, v) = kv
                    .split_once('=')
                    .ok_or_else(|| format!("`{kv}`: a setting is `name=value`"))?;
                settings.insert(k.trim().to_string(), Value::String(v.to_string()));
            }
            // the settings without a default not given: asked, hidden when secret
            let d = call(
                "GET",
                &format!("/v1/connectors/{connector}"),
                Some(&t),
                None,
            )?
            .map_err(refused)?;
            let want_major =
                flag(args, "--version").and_then(|v| v.split('.').next()?.parse::<u64>().ok()); // fallback: not a number: no major given
            let version = d["versions"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|v| {
                    want_major.is_none_or(|m| {
                        v["version"]
                            .as_str()
                            .and_then(|x| x.split('.').next()?.parse::<u64>().ok()) // fallback: not a number: no major given
                            == Some(m)
                    })
                })
                .cloned()
                .ok_or_else(|| format!("no such version of `{connector}` in the registry"))?;
            let oauth = !version["oauth2_provider"].is_null();
            if std::io::stdin().is_terminal() {
                for (k, s) in version["settings"].as_object().into_iter().flatten() {
                    // an OAuth app's own client: TypeRule's app signs in when it is left out
                    let client = oauth && (k == "client_id" || k == "client_secret");
                    if settings.contains_key(k) || !s["default"].is_null() || client {
                        continue;
                    }
                    let title = s["title"].as_str().unwrap_or(k);
                    let v = ask(&format!("{title} ({k})"), s["secret"] == true)?;
                    if !v.is_empty() {
                        settings.insert(k.clone(), Value::String(v));
                    }
                }
            }
            let mut body = json!({ "connector": connector, "label": label, "settings": settings });
            if let Some(v) = flag(args, "--version") {
                body["version"] = Value::String(v);
            }
            let c = call("POST", &base, Some(&t), Some(&body))?.map_err(refused)?;
            eprintln!(
                "Added `{}` ({} {}).",
                c["label"].as_str().unwrap_or(""),
                c["connector"].as_str().unwrap_or(""),
                c["major"]
            );
            if c["oauth"] == true {
                match c["sign_in_page"].as_str() {
                    Some(url) if c["can_sign_in"] == true => {
                        eprintln!("Sign in with the provider on this page:\n\n    {url}\n");
                        if open_browser(url) {
                            eprintln!("(the browser was opened)");
                        }
                    }
                    _ => eprintln!(
                        "TypeRule has no app of this provider yet: set the client id and secret of your own app (--setting client_id=… --setting client_secret=…), then sign in from the console."
                    ),
                }
            }
            eprintln!(
                "Bind it: typerule cloud connections bind \"{}\" --as <name> --environment production",
                c["label"].as_str().unwrap_or("")
            );
            Ok(())
        }
        Some("bind") => {
            let label = *words.first().ok_or(usage)?;
            let name = flag(args, "--as").ok_or(
                "--as <name> is needed: the connection the code declares ([connections.<name>])",
            )?;
            let env = environment(true)?;
            let c = by_label(label)?;
            let v = call(
                "POST",
                &format!("{base}/{}/bind", c["id"].as_str().unwrap_or("")),
                Some(&t),
                Some(&json!({ "environment": env, "as": name })),
            )?
            .map_err(refused)?;
            eprintln!(
                "`{}` is `{name}` of {}: the app restarts with it.",
                c["label"].as_str().unwrap_or(label),
                v["environment"].as_str().unwrap_or("")
            );
            Ok(())
        }
        Some("unbind") => {
            let label = *words.first().ok_or(usage)?;
            let env = environment(true)?;
            let c = by_label(label)?;
            let v = call(
                "POST",
                &format!("{base}/{}/unbind", c["id"].as_str().unwrap_or("")),
                Some(&t),
                Some(&json!({ "environment": env, "as": flag(args, "--as") })),
            )?
            .map_err(refused)?;
            eprintln!(
                "`{}` unbound from {}: the app restarts without it.",
                c["label"].as_str().unwrap_or(label),
                v["environment"].as_str().unwrap_or("")
            );
            Ok(())
        }
        // production's bindings of those names, the same connections in a preview
        Some("copy") => {
            let names: Vec<&str> = words.clone();
            if names.is_empty() {
                return Err("copy <name…>: the names production binds (`payments`), to bind the same connections in the environment".into());
            }
            let env = environment(true)?;
            if env.is_null() {
                return Err("production's bindings are its own: --environment <label> is a preview, a fork or a draft".into());
            }
            let v = call(
                "POST",
                &format!("{base}/copy"),
                Some(&t),
                Some(&json!({ "environment": env, "names": names })),
            )?
            .map_err(refused)?;
            let list = |k: &str| -> Vec<String> {
                v[k].as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default() // fallback: none
            };
            eprintln!(
                "{} of production in {}: the app restarts with them.",
                list("copied").join(", "),
                v["environment"].as_str().unwrap_or("")
            );
            let replaced = list("replaced");
            if !replaced.is_empty() {
                eprintln!("{} bound there before: replaced.", replaced.join(", "));
            }
            Ok(())
        }
        Some("remove") => {
            let label = *words.first().ok_or(usage)?;
            let c = by_label(label)?;
            call(
                "DELETE",
                &format!("{base}/{}", c["id"].as_str().unwrap_or("")),
                Some(&t),
                None,
            )?
            .map_err(refused)?;
            eprintln!(
                "`{}` removed, and unbound from every environment.",
                c["label"].as_str().unwrap_or(label)
            );
            Ok(())
        }
        _ => Err(usage.into()),
    }
}
