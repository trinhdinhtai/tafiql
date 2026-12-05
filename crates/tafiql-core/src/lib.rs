//! tafiql's headless core.
//!
//! Everything in this crate is GPUI-free: windowed fetch, stores, and the
//! `Connection` trait live here so they are testable and benchmarkable
//! without a window (ADR 0003).

mod cell_format;
mod connection;
mod open_query;
mod pg_window;
mod profile;
mod result_sort;
mod rows;
mod simulated_source;
mod statement;
mod table;
mod windowed;

pub use cell_format::{hex_dump, in_local_time, in_time_zone, in_utc, pretty_json, ValueKind};
pub use connection::{
    connect, line_and_column, ConnectError, Connection, DbFuture, PgConnection, QueryError,
    QueryResult, RunFuture, DEFAULT_ROW_CAP,
};
pub use open_query::{open_query, Opened};
pub use profile::{
    default_profiles_path, ConnectionProfile, KeyringSecrets, ProfileStore, SecretStore, SslMode,
    StoreError,
};
pub use rows::Rows;
pub use simulated_source::{Row, RowKey, SimulatedSource};
pub use statement::{classify, statement_count, StatementKind};
pub use table::{
    BrowseMode, ColumnInfo, Key, Sort, SortDirection, TableInfo, TableRef, WindowQuery,
};
pub use windowed::{
    FetchedWindow, RowView, WindowRequest, WindowedTable, DEFAULT_CACHED_WINDOWS,
    DEFAULT_WINDOW_ROWS,
};
