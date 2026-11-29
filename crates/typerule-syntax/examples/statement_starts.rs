//! Where each statement of a file starts, and how deep in blocks it is, as the compiler's
//! layout reads it: `file<TAB>line<TAB>column<TAB>depth`, lines and columns from 0, columns
//! in bytes. The editors' grammar (editors/tree-sitter-typerule) is checked against it.
//!
//! cargo run -q -p typerule-syntax --example statement_starts -- a.tr b.tr …

use typerule_syntax::lexer::tokenize;
use typerule_syntax::SyntaxKind::{DEDENT, INDENT, NEWLINE};

fn main() {
    for path in std::env::args().skip(1) {
        let src = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{path}: {e}");
                std::process::exit(1);
            }
        };
        let (tokens, _) = tokenize(&src);
        let mut depth = 0;
        let mut starts = true;
        for t in tokens {
            match t.kind {
                INDENT => depth += 1,
                DEDENT => depth -= 1,
                NEWLINE => starts = true,
                k if k.is_trivia() => {}
                _ if starts => {
                    starts = false;
                    let at: usize = t.range.start().into();
                    let line = src[..at].matches('\n').count();
                    let column = at - src[..at].rfind('\n').map_or(0, |i| i + 1);
                    println!("{path}\t{line}\t{column}\t{depth}");
                }
                _ => {}
            }
        }
    }
}
