//! Limits of a job: how long it may run, how many rows a statement may return, how long a
//! list may grow. They belong to the thread that runs the job (an engine is one thread), so
//! the jobs of one engine never slow down those of another.
//!
//! The engine sets them with `begin` before each job. Interpreters created on that thread
//! take the deadline and the list cap; the database layer interrupts statements past the
//! deadline and stops reading past the row cap. A limit that is hit is recorded (`hit`), so
//! that the engine answers with an error even where a failure would otherwise only leave a
//! value missing.

use std::cell::{Cell, RefCell};
use std::time::Instant;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Limits {
    /// the job stops with an error after this instant
    pub deadline: Option<Instant>,
    /// rows a single statement may return
    pub max_rows: Option<usize>,
    /// elements a list or a set may have
    pub max_list: Option<usize>,
    /// users (`User` records) the project may have: creating one more fails
    pub max_users: Option<u64>,
}

pub const TIMEOUT: &str = "timeout: the request took longer than its time limit (simplify the formula or filter the rows first)";

pub fn too_many_rows(max: usize) -> String {
    format!("too many rows: a query read more than {max} rows (filter the rows first)")
}

pub fn too_long_list(max: usize) -> String {
    format!("too many elements: a list grew beyond {max} elements (filter the rows first)")
}

thread_local! {
    static LIMITS: Cell<Limits> = const { Cell::new(Limits { deadline: None, max_rows: None, max_list: None, max_users: None }) };
    static STEPS: Cell<u64> = const { Cell::new(0) };
    static ROWS_READ: Cell<u64> = const { Cell::new(0) };
    static ROWS_WRITTEN: Cell<u64> = const { Cell::new(0) };
    static HIT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The limits of the job running on this thread.
pub fn current() -> Limits {
    LIMITS.with(|l| l.get())
}

/// Sets the limits of a job on this thread and forgets the limit hit by the previous one.
/// The previous limits come back when the guard is dropped.
pub fn begin(limits: Limits) -> Guard {
    HIT.with(|h| *h.borrow_mut() = None);
    Guard {
        previous: LIMITS.with(|l| l.replace(limits)),
    }
}

pub struct Guard {
    previous: Limits,
}

impl Drop for Guard {
    fn drop(&mut self) {
        LIMITS.with(|l| l.set(self.previous));
    }
}

/// Runs `f` without the row cap: the engine's own bookkeeping (the cache catching up with
/// a large commit) is not a request reading too much.
pub fn without_row_cap<T>(f: impl FnOnce() -> T) -> T {
    let before = current();
    LIMITS.with(|l| {
        l.set(Limits {
            max_rows: None,
            ..before
        })
    });
    let out = f();
    LIMITS.with(|l| {
        l.set(Limits {
            max_rows: before.max_rows,
            ..current()
        })
    });
    out
}

pub fn too_many_users(max: u64) -> String {
    format!("too many users: this project may have {max} (remove one, or raise the limit)")
}

/// What the work of this thread used since it was last taken: the measure of compute that a
/// host may count and bill. It does not depend on the machine or its load: the same request
/// on the same data counts the same.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// expressions evaluated by the interpreter
    pub steps: u64,
    /// rows returned by the database
    pub rows_read: u64,
    /// rows inserted, changed or deleted
    pub rows_written: u64,
}

#[inline]
pub fn count_step() {
    STEPS.with(|c| c.set(c.get().wrapping_add(1)));
}

pub fn count_read(rows: u64) {
    ROWS_READ.with(|c| c.set(c.get().wrapping_add(rows)));
}

pub fn count_written(rows: u64) {
    ROWS_WRITTEN.with(|c| c.set(c.get().wrapping_add(rows)));
}

/// Runs `f` without counting what it uses: the engine's own bookkeeping (its caches catching
/// up), which depends on what ran before rather than on the request.
pub fn uncounted<T>(f: impl FnOnce() -> T) -> T {
    let before = (
        STEPS.with(Cell::get),
        ROWS_READ.with(Cell::get),
        ROWS_WRITTEN.with(Cell::get),
    );
    let out = f();
    STEPS.with(|c| c.set(before.0));
    ROWS_READ.with(|c| c.set(before.1));
    ROWS_WRITTEN.with(|c| c.set(before.2));
    out
}

/// The usage of this thread so far, and the counters back to zero.
pub fn take_usage() -> Usage {
    Usage {
        steps: STEPS.with(|c| c.replace(0)),
        rows_read: ROWS_READ.with(|c| c.replace(0)),
        rows_written: ROWS_WRITTEN.with(|c| c.replace(0)),
    }
}

/// The stack a job needs: a user's function may call itself up to the interpreter's limit
/// (`MAX_DEPTH`, 200 calls deep), reactions may trigger each other as deep, and every call is
/// several frames of the interpreter, more than the 8 MB of a main thread. An overflow cannot
/// be caught: it ends the process. Only the pages actually used take memory. (The engines of
/// the server have as much: `ENGINE_STACK`.)
pub const JOB_STACK: usize = 256 << 20;

/// Runs `f` on a thread with `JOB_STACK` bytes of stack (the tests of `typerule test`, which
/// would otherwise run on the stack of whoever calls them), and waits for it. The new thread
/// has the limits of this one; what it used and the limit it hit come back to this one.
pub fn on_job_stack<T: Send>(f: impl FnOnce() -> T + Send) -> T {
    // (no threads in WebAssembly: there the stack is the browser's)
    if cfg!(target_arch = "wasm32") {
        return f();
    }
    let limits = current();
    let mut f = Some(f);
    let out = std::thread::scope(|s| {
        let job = std::thread::Builder::new()
            .stack_size(JOB_STACK)
            .spawn_scoped(s, || {
                let _g = begin(limits);
                let r = (f.take().expect("taken once"))();
                (r, take_usage(), take_hit())
            });
        match job {
            Ok(h) => Some(h.join().unwrap_or_else(|p| std::panic::resume_unwind(p))),
            // no thread to be had: on this one, with its stack
            Err(_) => None,
        }
    });
    let Some((r, usage, hit_there)) = out else {
        let f = f.take().expect("not run");
        return f();
    };
    STEPS.with(|c| c.set(c.get().wrapping_add(usage.steps)));
    count_read(usage.rows_read);
    count_written(usage.rows_written);
    if let Some(m) = hit_there {
        hit(m);
    }
    r
}

/// The job's deadline has passed.
pub fn expired() -> bool {
    current().deadline.is_some_and(|d| Instant::now() > d)
}

/// Records that a limit of the job was hit (the first one is kept).
pub fn hit(message: impl Into<String>) {
    HIT.with(|h| {
        let mut h = h.borrow_mut();
        if h.is_none() {
            *h = Some(message.into());
        }
    });
}

/// The job hit its time limit (what was recorded by the engine, not words of a message).
pub fn timed_out() -> bool {
    HIT.with(|h| h.borrow().as_deref() == Some(TIMEOUT)) || expired()
}

/// The limit hit by the job so far, if any.
pub fn take_hit() -> Option<String> {
    HIT.with(|h| h.borrow_mut().take())
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-runtime/src/limits.tests.rs"]
mod tests;

/// The bytes a file of the project may have when the project's own code reads it (`load from`,
/// `receive … file` in a test).
pub const MAX_PROJECT_FILE: u64 = 64 << 20;

/// A file of the project, read by the project's code: a relative path inside `root` (no `..`,
/// no absolute path, no link, a regular file), at most `MAX_PROJECT_FILE` bytes. Code that runs
/// on a shared machine (a deploy's tests and migrations) must not read the machine's files.
pub fn project_file(root: Option<&std::path::Path>, file: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::path::{Component, Path};
    let rel = Path::new(file);
    if file.is_empty()
        || rel.is_absolute()
        || rel
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return Err(format!(
            "\"{file}\": a file of the project, by a path inside its folder"
        ));
    }
    let path = root
        .map(|r| r.join(rel))
        .unwrap_or_else(|| rel.to_path_buf());
    // every folder on the way and the file itself: no links
    let mut at = root.map(Path::to_path_buf).unwrap_or_default();
    for c in rel.components() {
        at.push(c);
        if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(format!("\"{file}\" is a link: give the file itself"));
        }
    }
    if let (Some(r), Ok(real)) = (root, path.canonicalize()) {
        if r.canonicalize().is_ok_and(|r| !real.starts_with(r)) {
            return Err(format!("\"{file}\" is outside the project"));
        }
    }
    let meta = std::fs::metadata(&path).map_err(|e| format!("cannot read \"{file}\": {e}"))?;
    if !meta.is_file() {
        return Err(format!("\"{file}\" is not a file"));
    }
    if meta.len() > MAX_PROJECT_FILE {
        return Err(format!(
            "\"{file}\" is larger than {} MB",
            MAX_PROJECT_FILE >> 20
        ));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(MAX_PROJECT_FILE + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("cannot read \"{file}\": {e}"))?;
    if bytes.len() as u64 > MAX_PROJECT_FILE {
        return Err(format!(
            "\"{file}\" is larger than {} MB",
            MAX_PROJECT_FILE >> 20
        ));
    }
    Ok(bytes)
}

#[cfg(all(test, feature = "private-tests"))]
#[rustfmt::skip]
#[path = "../../../../core-tests/crates/typerule-runtime/src/limits.project_file_tests.rs"]
mod project_file_tests;
