//! The `Connection` trait and its PostgreSQL implementation (ADR 0003).
//!
//! Every database capability flows through [`Connection`]; M1 ships one
//! implementation, [`PgConnection`], on `tokio-postgres`. It must be driven
//! from a tokio runtime: the app hosts one in the background (ADR 0002).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Mutex;
use tokio_postgres::error::{ErrorPosition, SqlState};
use tokio_postgres::{Client, SimpleQueryMessage};

use crate::pg_window::{qualified, window_sql};
use crate::profile::{ConnectionProfile, SslMode};
use crate::rows::Rows;
use crate::statement::{classify, is_cursor_query, statement_count, StatementKind};
use crate::table::{ColumnInfo, TableInfo, TableRef, WindowQuery};

/// How many rows a result shows before it is cut off as truncated.
pub const DEFAULT_ROW_CAP: usize = 1000;

/// The rows a statement returned, every cell as text (`None` is SQL NULL).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QueryResult {
    pub columns: Vec<String>,
    /// The PostgreSQL type name of each column (`int4`, `text`, ...), in
    /// the same order as `columns`.
    pub column_types: Vec<String>,
    pub rows: Rows,
    /// More rows existed beyond the row cap; only the first ones are here.
    pub truncated: bool,
    /// For DML: how many rows the statement inserted, updated or deleted.
    pub rows_affected: Option<u64>,
}

/// Why a connection could not be opened, in terms a user can act on.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConnectError {
    #[error("could not reach {host}:{port}: {detail}")]
    Unreachable {
        host: String,
        port: u16,
        detail: String,
    },
    #[error("authentication failed for user {user}: {detail}")]
    AuthFailed { user: String, detail: String },
    /// The server asked for a password and the profile has none stored.
    #[error("the server requires a password for user {user} and none was given")]
    PasswordMissing { user: String },
    #[error("database {database} does not exist")]
    UnknownDatabase { database: String },
    #[error("TLS negotiation failed: {0}")]
    Tls(String),
    #[error("{0}")]
    Other(String),
}

/// Why a statement did not run to completion.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum QueryError {
    /// The server rejected or aborted the statement.
    #[error("{message}")]
    Database {
        /// The SQLSTATE code, e.g. `42601` for a syntax error.
        code: String,
        message: String,
        detail: Option<String>,
        hint: Option<String>,
        /// 1-based character offset into the statement, when Postgres reports one.
        position: Option<u32>,
    },
    /// The profile is a Read-Only Profile and the statement modifies data;
    /// it was refused before reaching the server.
    #[error("this profile is read-only and the statement would modify data")]
    ReadOnly { kind: StatementKind },
    /// BEGIN, COMMIT, ROLLBACK and friends are refused: every run is its
    /// own transaction, so a user-opened one would be committed or rolled
    /// back behind the user's back.
    #[error("explicit transaction control is not supported; each statement commits on its own")]
    TransactionControl,
    /// The text holds more than one statement; run them one at a time.
    #[error("the text holds more than one statement; run them one at a time")]
    MultipleStatements,
    /// The connection dropped; reconnect to continue.
    #[error("the connection was lost: {0}")]
    ConnectionLost(String),
}

/// The future every [`Connection`] request returns.
pub type DbFuture<'a, T> = Pin<Box<dyn Future<Output = Result<T, QueryError>> + Send + 'a>>;

/// The future returned by [`Connection::run`].
pub type RunFuture<'a> = DbFuture<'a, QueryResult>;

/// A live, authenticated session to a database. Object-safe, so the UI
/// holds an `Arc<dyn Connection>` and never names a database (ADR 0003).
pub trait Connection: Send + Sync {
    /// Run one statement and return at most `row_cap` of its rows.
    fn run<'a>(&'a self, sql: &'a str, row_cap: usize) -> RunFuture<'a>;

    /// Describe `table` for Windowed Fetch: columns, primary key and Row
    /// Estimate. Never counts rows.
    fn describe_table<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, TableInfo>;

    /// Serve one window of `table`, every cell as text, in the order
    /// `query.sort` (or the primary key) gives.
    fn fetch_window<'a>(
        &'a self,
        table: &'a TableInfo,
        query: &'a WindowQuery,
    ) -> DbFuture<'a, Rows>;

    /// Count `table`'s rows exactly. Can be slow on a Large Table: only on
    /// explicit request.
    fn count_rows<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, u64>;
}

/// Open a [`Connection`] for `profile`: the one place that picks the
/// implementation. Must be called on a tokio runtime.
pub async fn connect(
    profile: &ConnectionProfile,
    password: Option<&str>,
) -> Result<Arc<dyn Connection>, ConnectError> {
    Ok(Arc::new(PgConnection::connect(profile, password).await?))
}

/// A [`Connection`] to PostgreSQL.
pub struct PgConnection {
    /// One statement at a time: a run owns the session for its duration.
    client: Mutex<Client>,
    read_only: bool,
}

impl PgConnection {
    /// Open a connection described by `profile`. Must be called on a tokio
    /// runtime, which then drives the connection in the background.
    pub async fn connect(
        profile: &ConnectionProfile,
        password: Option<&str>,
    ) -> Result<Self, ConnectError> {
        let mut config = tokio_postgres::Config::new();
        config
            .host(&profile.host)
            .port(profile.port)
            .user(&profile.user)
            .dbname(&profile.database)
            .application_name("tafiql")
            .connect_timeout(Duration::from_secs(10))
            .ssl_mode(match profile.sslmode {
                SslMode::Disable => tokio_postgres::config::SslMode::Disable,
                SslMode::Prefer => tokio_postgres::config::SslMode::Prefer,
                SslMode::Require => tokio_postgres::config::SslMode::Require,
            });
        if let Some(password) = password {
            config.password(password);
        }

        // libpq semantics for prefer/require: encrypt, don't verify.
        let tls = native_tls::TlsConnector::builder()
            .danger_accept_invalid_certs(true)
            .danger_accept_invalid_hostnames(true)
            .build()
            .map_err(|e| ConnectError::Tls(e.to_string()))?;
        let tls = postgres_native_tls::MakeTlsConnector::new(tls);

        let (client, connection) = config
            .connect(tls)
            .await
            .map_err(|e| connect_error(profile, e))?;
        tokio::spawn(connection);

        if profile.read_only {
            // Backstop for writes the analyzer cannot see (functions,
            // prepared statements): every transaction defaults to read-only.
            client
                .batch_execute("SET default_transaction_read_only = on")
                .await
                .map_err(|e| ConnectError::Other(error_chain(&e)))?;
        }

        let connection = Self {
            client: Mutex::new(client),
            read_only: profile.read_only,
        };
        // A fresh backend pays one-time setup on its first statement
        // (~1.4 ms against local Docker). Pay it here, while the user is
        // already waiting for the connection, rather than on their first
        // query. A failure here would resurface on that query anyway.
        connection.run_statement("SELECT 1", 1).await.ok();
        Ok(connection)
    }
}

impl PgConnection {
    /// Columns, primary key and Row Estimate from the catalogs. An
    /// unqualified table is found through the session's search path, and
    /// reported with the schema it was found in.
    async fn describe(&self, table: &TableRef) -> Result<TableInfo, QueryError> {
        let client = self.client.lock().await;
        let catalog = |e| query_error(e, 0);
        let relation = if table.is_qualified() {
            client
                .query_opt(
                    "SELECT c.oid, c.relkind::text, n.nspname::text FROM pg_catalog.pg_class c \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE n.nspname = $1 AND c.relname = $2",
                    &[&table.schema, &table.name],
                )
                .await
        } else {
            client
                .query_opt(
                    "SELECT c.oid, c.relkind::text, n.nspname::text FROM pg_catalog.pg_class c \
                     JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace \
                     WHERE c.oid = pg_catalog.to_regclass(pg_catalog.quote_ident($1))",
                    &[&table.name],
                )
                .await
        }
        .map_err(catalog)?
        .ok_or_else(|| undefined_table(table))?;
        let oid: u32 = relation.get(0);
        let relkind: String = relation.get(1);
        let table = &TableRef::new(relation.get::<_, String>(2), table.name.clone());

        let columns: Vec<ColumnInfo> = client
            .query(
                "SELECT attname::text, format_type(atttypid, atttypmod) \
                 FROM pg_catalog.pg_attribute \
                 WHERE attrelid = $1 AND attnum > 0 AND NOT attisdropped ORDER BY attnum",
                &[&oid],
            )
            .await
            .map_err(catalog)?
            .iter()
            .map(|row| ColumnInfo {
                name: row.get(0),
                type_name: row.get(1),
            })
            .collect();
        let primary_key = client
            .query(
                "SELECT a.attname::text FROM pg_catalog.pg_index i \
                 CROSS JOIN LATERAL unnest(i.indkey::int2[]) WITH ORDINALITY AS k(attnum, ord) \
                 JOIN pg_catalog.pg_attribute a ON a.attrelid = i.indrelid AND a.attnum = k.attnum \
                 WHERE i.indrelid = $1 AND i.indisprimary ORDER BY k.ord",
                &[&oid],
            )
            .await
            .map_err(catalog)?
            .iter()
            .filter_map(|row| {
                let name: &str = row.get(0);
                columns.iter().position(|c| c.name == name)
            })
            .collect();

        Ok(TableInfo {
            table: table.clone(),
            columns,
            primary_key,
            row_estimate: planner_estimate(&client, table).await,
            // Ordinary tables and materialized views have a ctid.
            has_physical_order: matches!(relkind.as_str(), "r" | "m"),
        })
    }
}

impl Connection for PgConnection {
    fn run<'a>(&'a self, sql: &'a str, row_cap: usize) -> RunFuture<'a> {
        Box::pin(self.run_statement(sql, row_cap))
    }

    fn describe_table<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, TableInfo> {
        Box::pin(self.describe(table))
    }

    fn fetch_window<'a>(
        &'a self,
        table: &'a TableInfo,
        query: &'a WindowQuery,
    ) -> DbFuture<'a, Rows> {
        Box::pin(async move {
            let client = self.client.lock().await;
            let messages = client
                .simple_query(&window_sql(table, query))
                .await
                .map_err(|e| query_error(e, 0))?;
            Ok(capped_rows(&messages, query.limit).0)
        })
    }

    fn count_rows<'a>(&'a self, table: &'a TableRef) -> DbFuture<'a, u64> {
        Box::pin(async move {
            let client = self.client.lock().await;
            let messages = client
                .simple_query(&format!("SELECT count(*) FROM {}", qualified(table)))
                .await
                .map_err(|e| query_error(e, 0))?;
            let (rows, _) = capped_rows(&messages, 1);
            rows.get(0, 0)
                .and_then(|count| count.parse().ok())
                .ok_or_else(|| {
                    local_error(
                        &SqlState::INTERNAL_ERROR,
                        "count(*) returned no number".into(),
                    )
                })
        })
    }
}

/// The Row Estimate: the planner's guess for reading all of `table`. It
/// scales the catalog statistics (`reltuples`) to the table's current size,
/// so it stays sensible before the first ANALYZE, after bulk loads, and for
/// views; and it never reads a row.
async fn planner_estimate(client: &Client, table: &TableRef) -> Option<u64> {
    const PLAN_ROWS: &str = "\"Plan Rows\":";
    let sql = format!("EXPLAIN (FORMAT JSON) SELECT * FROM {}", qualified(table));
    let messages = client.simple_query(&sql).await.ok()?;
    let (rows, _) = capped_rows(&messages, 1);
    let plan = rows.get(0, 0)?;
    let rest = plan[plan.find(PLAN_ROWS)? + PLAN_ROWS.len()..].trim_start();
    let digits = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    rest[..digits].parse().ok()
}

/// A [`QueryError::Database`] raised on this side of the wire, with the
/// SQLSTATE PostgreSQL would use for it.
fn local_error(state: &SqlState, message: String) -> QueryError {
    QueryError::Database {
        code: state.code().to_string(),
        message,
        detail: None,
        hint: None,
        position: None,
    }
}

/// A request this connection cannot serve.
pub(crate) fn unsupported(what: &str) -> QueryError {
    local_error(
        &SqlState::FEATURE_NOT_SUPPORTED,
        format!("{what} is not supported by this connection"),
    )
}

/// `table` is not there.
pub(crate) fn undefined_table(table: &TableRef) -> QueryError {
    local_error(
        &SqlState::UNDEFINED_TABLE,
        format!(
            "relation \"{}.{}\" does not exist",
            table.schema, table.name
        ),
    )
}

impl PgConnection {
    async fn run_statement(&self, sql: &str, row_cap: usize) -> Result<QueryResult, QueryError> {
        // Only the end is trimmed: error positions count from the text as typed.
        let sql = sql.trim_end().trim_end_matches(';').trim_end();
        let kind = classify(sql);
        if kind == StatementKind::Transaction {
            return Err(QueryError::TransactionControl);
        }
        if self.read_only && kind.modifies_data() {
            return Err(QueryError::ReadOnly { kind });
        }
        // The analyzer is the gate that makes splicing `sql` into the
        // batches below safe: exactly one statement, or nothing is sent.
        match statement_count(sql) {
            0 => return Ok(QueryResult::default()),
            1 => {}
            _ => return Err(QueryError::MultipleStatements),
        }
        let client = self.client.lock().await;

        let cursor = is_cursor_query(sql);
        let fetch = format!("; FETCH FORWARD {} FROM tafiql_cursor", row_cap + 1);
        let execute = async {
            if cursor {
                // Rows come back as text through a cursor in the simple
                // protocol, and only `row_cap + 1` of them cross the wire.
                in_transaction(
                    &client,
                    self.read_only,
                    "DECLARE tafiql_cursor NO SCROLL CURSOR FOR ",
                    sql,
                    &fetch,
                )
                .await
            } else if self.read_only {
                // On a Read-Only Profile everything runs inside a READ ONLY
                // transaction, so no session setting or prepared statement
                // can smuggle a write through.
                in_transaction(&client, true, "", sql, "").await
            } else {
                // DDL, DML and utility statements run as-is; their output
                // (RETURNING, SHOW, EXPLAIN) is small by nature.
                client
                    .simple_query(sql)
                    .await
                    .map_err(|e| query_error(e, 0))
            }
        };
        // Describing the statement only supplies column names and types, so
        // it goes out right behind the batch: one round trip for both, with
        // the rows never queued behind the description. The batch's outcome
        // is the truth.
        let (executed, described) = tokio::join!(execute, client.prepare(sql));
        let messages = executed?;

        let (columns, column_types) = match described {
            Ok(statement) => statement
                .columns()
                .iter()
                .map(|c| (c.name().to_string(), c.type_().name().to_string()))
                .unzip(),
            // Some statements run but can't be described; names still come
            // with the rows.
            Err(_) => {
                let names = row_description(&messages);
                let types = vec![String::new(); names.len()];
                (names, types)
            }
        };
        let (rows, truncated) = capped_rows(&messages, row_cap);
        // The statement's own completion: after BEGIN's when wrapped.
        let rows_affected = (kind == StatementKind::Dml)
            .then(|| {
                messages
                    .iter()
                    .filter_map(|m| match m {
                        SimpleQueryMessage::CommandComplete(n) => Some(*n),
                        _ => None,
                    })
                    .nth(usize::from(self.read_only))
            })
            .flatten();
        Ok(QueryResult {
            columns,
            column_types,
            rows,
            truncated,
            rows_affected,
        })
    }
}

/// Run `before` + `sql` + `after` inside BEGIN … COMMIT as a single
/// simple-query message: one round trip however many statements it holds.
/// `sql` must already be proven a single statement. If anything fails, the
/// server skips the rest of the batch and the aborted transaction is rolled
/// back.
async fn in_transaction(
    client: &Client,
    read_only: bool,
    before: &str,
    sql: &str,
    after: &str,
) -> Result<Vec<SimpleQueryMessage>, QueryError> {
    let begin = if read_only {
        "BEGIN READ ONLY; "
    } else {
        "BEGIN; "
    };
    let prefix = format!("{begin}{before}");
    let batch = format!("{prefix}{sql}{after}; COMMIT");
    match client.simple_query(&batch).await {
        Ok(messages) => Ok(messages),
        Err(e) => {
            // Leave no aborted transaction behind; nothing to do if the
            // connection itself is gone.
            client.batch_execute("ROLLBACK").await.ok();
            // Positions count from the user's statement, not the batch.
            Err(query_error(e, prefix.chars().count() as u32))
        }
    }
}

/// Column names as the server sent them with the rows.
fn row_description(messages: &[SimpleQueryMessage]) -> Vec<String> {
    messages
        .iter()
        .find_map(|m| match m {
            SimpleQueryMessage::RowDescription(columns) => {
                Some(columns.iter().map(|c| c.name().to_string()).collect())
            }
            _ => None,
        })
        .unwrap_or_default()
}

/// The first `row_cap` rows as text, and whether more were returned.
fn capped_rows(messages: &[SimpleQueryMessage], row_cap: usize) -> (Rows, bool) {
    let mut source = messages.iter().filter_map(|message| match message {
        SimpleQueryMessage::Row(row) => Some(row),
        _ => None,
    });
    let mut rows = Rows::with_width(source.clone().next().map_or(0, |row| row.len()));
    for row in source.by_ref().take(row_cap) {
        rows.push_row((0..row.len()).map(|i| row.get(i)));
    }
    let truncated = source.next().is_some();
    (rows, truncated)
}

/// Map a server or transport error; `offset` is how many characters of
/// generated SQL precede the user's statement in what was sent.
fn query_error(e: tokio_postgres::Error, offset: u32) -> QueryError {
    match e.as_db_error() {
        Some(db) => QueryError::Database {
            code: db.code().code().to_string(),
            message: db.message().to_string(),
            detail: db.detail().map(str::to_string),
            hint: db.hint().map(str::to_string),
            position: match db.position() {
                Some(ErrorPosition::Original(p)) if *p > offset => Some(p - offset),
                _ => None,
            },
        },
        None => QueryError::ConnectionLost(e.to_string()),
    }
}

fn connect_error(profile: &ConnectionProfile, e: tokio_postgres::Error) -> ConnectError {
    if let Some(db) = e.as_db_error() {
        let code = db.code();
        return if *code == SqlState::INVALID_PASSWORD
            || *code == SqlState::INVALID_AUTHORIZATION_SPECIFICATION
        {
            ConnectError::AuthFailed {
                user: profile.user.clone(),
                detail: db.message().to_string(),
            }
        } else if *code == SqlState::INVALID_CATALOG_NAME {
            ConnectError::UnknownDatabase {
                database: profile.database.clone(),
            }
        } else {
            ConnectError::Other(db.message().to_string())
        };
    }

    let detail = error_chain(&e);
    let mut source = std::error::Error::source(&e);
    while let Some(err) = source {
        if err.is::<std::io::Error>() {
            return ConnectError::Unreachable {
                host: profile.host.clone(),
                port: profile.port,
                detail,
            };
        }
        if err.is::<native_tls::Error>() {
            return ConnectError::Tls(detail);
        }
        source = err.source();
    }
    if detail.contains("timeout") || detail.contains("timed out") {
        ConnectError::Unreachable {
            host: profile.host.clone(),
            port: profile.port,
            detail,
        }
    } else if detail.contains("password missing") {
        ConnectError::PasswordMissing {
            user: profile.user.clone(),
        }
    } else {
        ConnectError::Other(detail)
    }
}

/// The error and its causes, joined, so nothing actionable is dropped.
fn error_chain(e: &dyn std::error::Error) -> String {
    let mut text = e.to_string();
    let mut source = e.source();
    while let Some(err) = source {
        let part = err.to_string();
        if !text.contains(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        source = err.source();
    }
    text
}

/// The 1-based line and column of the 1-based character `position` that
/// Postgres reports in a [`QueryError::Database`], within `sql` as sent.
pub fn line_and_column(sql: &str, position: u32) -> Option<(usize, usize)> {
    let before: Vec<char> = sql
        .chars()
        .take(position.checked_sub(1)? as usize)
        .collect();
    let line = before.iter().filter(|c| **c == '\n').count() + 1;
    let column = before.iter().rev().take_while(|c| **c != '\n').count() + 1;
    Some((line, column))
}
