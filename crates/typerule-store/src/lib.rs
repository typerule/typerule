//! Storage for TypeRule on SQLite and PostgreSQL (interchangeable).
//!
//! The engine stays the reference semantics; the database stores what it commits:
//! the truth (every write of every field, ledger rows, a signed commit log) and readable
//! projections (one table per entity, with real constraints and materialized formulas).

/// The version of the engine that wrote a database last (`_typerule_meta` `engine`): a host that
/// finds another one checks the schema of its tables against this one before starting it (an
/// engine upgrade may generate them otherwise).
pub const ENGINE_VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod agents;
pub mod archive;
pub mod auth;
pub mod bulk;
pub mod captures;
pub mod codec;
pub mod cold;
pub mod comments;
pub mod conn;
pub mod db;
pub mod deliveries;
pub mod deploy;
pub mod deploy_types;
pub mod files;
pub mod grants;
pub mod hints;
pub mod oauth_server;
pub mod schema;
pub mod segments;
pub mod sequencer;
pub mod signing;
pub mod source;
pub mod sqlq;
pub mod verify;
pub mod views;
pub mod writer;

pub use conn::{Conn, Dialect};
pub mod ops;
pub use db::{materialized_formulas, Database, OutboxEvent, Sink, Status};
pub use sequencer::{SequencedSink, Sequencer};
pub use source::{Cache, DbSource};

mod testing;
pub use testing::DbBackend;
