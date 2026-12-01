//! What happens to a tenant outside its transactions — a delivery that failed, a pull that
//! cannot log in, a sweep that parked a record, a file not removed — as events a host can keep
//! and show (the cloud: in its bucket, on the page Logs of the console), not only as lines on
//! the server's stderr. `ops!` / `ops_for!` write the line as before and hand the event to the
//! host's sink, if it set one (`set_sink`).
//!
//! An engine's thread knows its tenant (`set_thread_tenant`, when it starts); the async tasks of
//! a tenant name it (`ops_for!`).

use std::cell::RefCell;
use std::sync::{Arc, OnceLock};

/// One event: its tenant, when, how bad (`error`, `warning`, `info`), from what part
/// (`delivery`, `pull`, `inbox`, `sweep`, `files`, `attach`, `engine`), and what happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpsEvent {
    pub tenant: String,
    pub at: chrono::DateTime<chrono::Utc>,
    pub level: &'static str,
    pub source: &'static str,
    pub message: String,
}

/// Where a host keeps the events of its tenants.
pub trait OpsLog: Send + Sync {
    fn event(&self, e: OpsEvent);
}

static SINK: OnceLock<Arc<dyn OpsLog>> = OnceLock::new();

thread_local! {
    static TENANT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The host's sink, once for the process (a later call is ignored).
pub fn set_sink(s: Arc<dyn OpsLog>) {
    let _ = SINK.set(s); // fallback: a sink already set stays (one per process)
}

/// The tenant whose engine runs on this thread.
pub fn set_thread_tenant(id: &str) {
    TENANT.with(|t| *t.borrow_mut() = Some(id.to_string()));
}

/// The line on stderr, and the event to the sink.
pub fn emit(tenant: Option<&str>, level: &'static str, source: &'static str, message: String) {
    let tenant = tenant
        .map(str::to_string)
        .or_else(|| TENANT.with(|t| t.borrow().clone()))
        .unwrap_or_default(); // fallback: an event of no tenant (the server itself) has none
    if tenant.is_empty() {
        eprintln!("{message}");
    } else {
        eprintln!("{tenant}: {message}");
    }
    if let Some(s) = SINK.get() {
        s.event(OpsEvent {
            tenant,
            at: chrono::Utc::now(),
            level,
            source,
            message,
        });
    }
}

/// An event of the tenant of this thread (an engine): `ops!("error", "files", "…{}", x)`.
#[macro_export]
macro_rules! ops {
    ($level:literal, $source:literal, $($t:tt)*) => {
        $crate::ops_log::emit(None, $level, $source, format!($($t)*))
    };
}

/// An event of the tenant `id` (an async task of it): `ops_for!(t.id, "error", "delivery", …)`.
#[macro_export]
macro_rules! ops_for {
    ($tenant:expr, $level:literal, $source:literal, $($t:tt)*) => {
        $crate::ops_log::emit(Some(&$tenant), $level, $source, format!($($t)*))
    };
}
