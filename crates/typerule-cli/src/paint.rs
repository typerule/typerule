//! Colours on the terminal, for the lines people read: what passed in green, what failed in red,
//! what to look at in yellow, the times dimmed. Only on a terminal that shows them (not with
//! `NO_COLOR`, not `TERM=dumb`, not into a file or a pipe): the text is the same without them.

use std::io::IsTerminal;

const GREEN: &str = "\x1b[32m";
const RED: &str = "\x1b[31m";
const YELLOW: &str = "\x1b[33m";
const DIM: &str = "\x1b[2m";
const BOLD: &str = "\x1b[1m";
const OFF: &str = "\x1b[0m";

/// Whether standard error (`err`) or output shows colours.
pub fn on(err: bool) -> bool {
    let tty = if err {
        std::io::stderr().is_terminal()
    } else {
        std::io::stdout().is_terminal()
    };
    tty && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").map_or(true, |t| t != "dumb")
}

fn wrap(c: &str, s: &str) -> String {
    format!("{c}{s}{OFF}")
}

pub fn green(s: &str, on: bool) -> String {
    if on {
        wrap(GREEN, s)
    } else {
        s.to_string()
    }
}

pub fn red(s: &str, on: bool) -> String {
    if on {
        wrap(RED, s)
    } else {
        s.to_string()
    }
}

pub fn dim(s: &str, on: bool) -> String {
    if on {
        wrap(DIM, s)
    } else {
        s.to_string()
    }
}

/// A line of a log as people read it: `✓ …` green, `✗ …` red, `⚠ …` yellow; in any line,
/// `N passed` green, `N failed` red (dimmed when none), and `(… ms)`, `in … s` dimmed.
pub fn line(s: &str, on: bool) -> String {
    if !on {
        return s.to_string();
    }
    let t = s.trim_start();
    let whole = if t.starts_with('✓') {
        Some(GREEN)
    } else if t.starts_with('✗') {
        Some(RED)
    } else if t.starts_with('⚠') {
        Some(YELLOW)
    } else {
        None
    };
    if let Some(c) = whole {
        return wrap(c, s);
    }
    // a time at the end, `(… ms)` or `(… s)`: dimmed
    let (body, tail) = match s.rfind(" (") {
        Some(i) if s.ends_with(" ms)") || s.ends_with(" s)") => (&s[..i], &s[i..]),
        _ => (s, ""),
    };
    // the counts: `2 passed` green, `1 failed` red, `0 failed` dimmed
    let words: Vec<&str> = body.split(' ').collect();
    let mut out: Vec<String> = Vec::with_capacity(words.len());
    let mut i = 0;
    while i < words.len() {
        let next = words
            .get(i + 1)
            .map(|n| n.trim_end_matches([',', '.', ';', ':']));
        let count = words[i].parse::<u64>().ok(); // fallback: not a number, a word like the others
        match (count, next) {
            (Some(n), Some(k @ ("passed" | "failed"))) => {
                let c = match (k, n) {
                    ("passed", _) => format!("{BOLD}{GREEN}"),
                    (_, 0) => DIM.to_string(),
                    _ => format!("{BOLD}{RED}"),
                };
                out.push(format!("{c}{} {}{OFF}", words[i], words[i + 1]));
                i += 2;
            }
            _ => {
                out.push(words[i].to_string());
                i += 1;
            }
        }
    }
    let mut line = out.join(" ");
    if !tail.is_empty() {
        line.push_str(&wrap(DIM, tail));
    }
    line
}
