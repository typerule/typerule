//! The project a new one starts as: what `typerule init` writes in a folder, and what TypeRule
//! Cloud deploys for a project started from the console, edited then in the browser.

pub const MAIN: &str = include_str!("../templates/starter/main.tr");
pub const TEST: &str = include_str!("../templates/starter/tests/main.test.tr");
pub const AGENTS: &str = include_str!("../templates/starter/AGENTS.md");
pub const GITATTRIBUTES: &str = include_str!("../templates/starter/gitattributes");

/// The files of a new project named `name`, with `database` as the `[database]` part of its
/// `typerule.toml`: `path → text`.
pub fn files(name: &str, database: &str) -> Vec<(&'static str, String)> {
    vec![
        ("typerule.toml", format!("[project]\nname = \"{name}\"\n\n{database}")),
        ("main.tr", MAIN.to_string()),
        ("tests/main.test.tr", TEST.to_string()),
        (".gitignore", ".typerule/\n".to_string()),
        (".gitattributes", GITATTRIBUTES.to_string()),
        // what TypeRule is and where its documentation is, for coding agents
        ("AGENTS.md", AGENTS.replace("{name}", name)),
        (
            "README.md",
            format!(
                "# {name}\n\nA [TypeRule](https://typerule.com) project.\n\n```bash\ntyperule dev      # the app and the code editor on http://127.0.0.1:8080, applying every change you save\ntyperule test     # the tests\ntyperule check    # names, types, rules\n```\n"
            ),
        ),
    ]
}
