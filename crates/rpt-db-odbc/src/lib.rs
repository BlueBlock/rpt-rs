//! # rpt-db-odbc — a native Windows ODBC [`RowSource`]
//!
//! Connects to any Windows ODBC 3.8 data source — System/User DSNs, SQL Server (including Windows
//! Integrated Authentication / `Trusted_Connection=yes`), Microsoft Access (`.mdb`/`.accdb`),
//! Oracle, DB2, Sybase, or any installed ODBC driver — executes a [`rpt_query::SqlQuery`], and
//! returns a [`RowSource`] that [`rpt_data`] consumes identically to the offline saved-data,
//! PostgreSQL, SQLite, and SQL Server drivers.
//!
//! ## Platform support
//!
//! On **Windows**, this crate binds the OS-provided `odbc32.lib` Driver Manager through `odbc-api`
//! with **zero `unsafe` code** and no external runtime installs beyond the target database's ODBC
//! driver. On non-Windows targets, the connection-string helpers, report `ConnectionInfo`
//! extraction, and dialect auto-detection remain available and tested, while live connection
//! methods return [`OdbcError::UnsupportedPlatform`].

mod conn;

pub use conn::{connection_string_from_model, connection_string_from_url, detect_dialect};

use rpt_data::{Column, Row, RowData, RowSource};
use rpt_model::{Database, Report};
use rpt_query::{build_query_for_report, build_query_full, Dialect, SqlQuery, Value};

#[cfg(windows)]
use rpt_data::Cell;

/// What went wrong below the shared [`DbError`] wrapper.
#[derive(Debug, thiserror::Error)]
pub enum OdbcError {
    /// The URL or connection string could not be parsed. Never repeats credentials.
    #[error("invalid ODBC connection string or URL: {0}")]
    Url(String),
    /// The ODBC Driver Manager or target driver reported an error (SQLSTATE + diagnostic message).
    #[error("{0}")]
    Driver(String),
    /// Live ODBC execution is only compiled on Windows (`odbc32.lib`).
    #[error("native ODBC connections are only supported on Windows")]
    UnsupportedPlatform,
}

/// A failure of the ODBC path — the shared [`rpt_data::DbError`] aliased to [`OdbcError`].
pub type DbError = rpt_data::DbError<OdbcError>;

/// One System or User DSN registered in the Windows ODBC Driver Manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSourceInfo {
    /// The DSN name (used in `DSN=<name>` or `dsn://<name>`).
    pub name: String,
    /// The driver description associated with this DSN.
    pub driver: String,
}

/// List all ODBC drivers currently installed in the Windows ODBC Driver Manager.
///
/// # Errors
///
/// - [`OdbcError::Driver`] if the ODBC environment cannot be initialized or queried.
/// - [`OdbcError::UnsupportedPlatform`] on non-Windows targets.
pub fn list_drivers() -> Result<Vec<String>, OdbcError> {
    #[cfg(windows)]
    {
        let env = odbc_api::Environment::new().map_err(|e| OdbcError::Driver(e.to_string()))?;
        let drivers = env
            .drivers()
            .map_err(|e| OdbcError::Driver(e.to_string()))?;
        Ok(drivers.into_iter().map(|d| d.description).collect())
    }
    #[cfg(not(windows))]
    {
        Err(OdbcError::UnsupportedPlatform)
    }
}

/// List all System and User DSNs registered in the Windows ODBC Driver Manager.
///
/// # Errors
///
/// - [`OdbcError::Driver`] if the ODBC environment cannot be initialized or queried.
/// - [`OdbcError::UnsupportedPlatform`] on non-Windows targets.
pub fn list_data_sources() -> Result<Vec<DataSourceInfo>, OdbcError> {
    #[cfg(windows)]
    {
        let env = odbc_api::Environment::new().map_err(|e| OdbcError::Driver(e.to_string()))?;
        let sources = env
            .data_sources()
            .map_err(|e| OdbcError::Driver(e.to_string()))?;
        Ok(sources
            .into_iter()
            .map(|s| DataSourceInfo {
                name: s.server_name,
                driver: s.driver,
            })
            .collect())
    }
    #[cfg(not(windows))]
    {
        Err(OdbcError::UnsupportedPlatform)
    }
}

/// A [`RowSource`] backed by a live Windows ODBC query over a report's linked tables.
#[derive(Debug, Clone)]
pub struct OdbcSource(RowData);

impl OdbcSource {
    /// Connect using an `odbc://` URL, `dsn://` URL, or raw ODBC connection string, auto-detect the
    /// target SQL [`Dialect`] from the connected driver's `SQL_DBMS_NAME`, generate and execute
    /// the joined SQL query, and re-type every cell against the report's declared field types.
    ///
    /// # Errors
    ///
    /// - [`DbError::NoQuery`] — no query could be built (the database binds no table).
    /// - [`DbError::Connect`] — the URL/connection string is invalid or ODBC failed to connect.
    /// - [`DbError::Query`] — statement execution or row fetching failed (carries the SQL).
    pub fn fetch(
        url_or_conn_str: &str,
        database: &Database,
        sql_exprs: &[(String, String)],
        selection: Option<&str>,
        params: &[(String, Value)],
        comment: Option<&str>,
    ) -> Result<OdbcSource, DbError> {
        let conn = OdbcConn::open(url_or_conn_str)?;
        let dialect = conn.detected_dialect();
        let mut query = build_query_full(database, sql_exprs, selection, params, dialect)
            .map_err(|e| DbError::no_query(e.to_string()))?;
        if let Some(c) = comment {
            query = query.with_comment(c);
        }
        conn.run_query(&query)
    }

    /// Like [`fetch`](Self::fetch) but forces an explicit SQL [`Dialect`] instead of auto-detecting
    /// from the driver's DBMS name (useful when targeting [`Dialect::Odbc`] explicitly).
    ///
    /// # Errors
    ///
    /// As [`fetch`](Self::fetch).
    pub fn fetch_with_dialect(
        url_or_conn_str: &str,
        database: &Database,
        sql_exprs: &[(String, String)],
        selection: Option<&str>,
        params: &[(String, Value)],
        comment: Option<&str>,
        dialect: Dialect,
    ) -> Result<OdbcSource, DbError> {
        let mut query = build_query_full(database, sql_exprs, selection, params, dialect)
            .map_err(|e| DbError::no_query(e.to_string()))?;
        if let Some(c) = comment {
            query = query.with_comment(c);
        }
        let conn = OdbcConn::open(url_or_conn_str)?;
        conn.run_query(&query)
    }

    /// Like [`fetch`](Self::fetch) but prunes the query to the tables and columns the `report`
    /// actually references ([`build_query_for_report`]).
    ///
    /// # Errors
    ///
    /// As [`fetch`](Self::fetch).
    pub fn fetch_for_report(
        url_or_conn_str: &str,
        report: &Report,
        selection: Option<&str>,
        sql_exprs: &[(String, String)],
        params: &[(String, Value)],
    ) -> Result<OdbcSource, DbError> {
        let conn = OdbcConn::open(url_or_conn_str)?;
        let dialect = conn.detected_dialect();
        let query = build_query_for_report(report, sql_exprs, selection, params, dialect)
            .map_err(|e| DbError::no_query(e.to_string()))?;
        conn.run_query(&query)
    }
}

impl RowSource for OdbcSource {
    fn columns(&self) -> &[Column] {
        self.0.columns()
    }

    fn rows(&self) -> Vec<Row> {
        self.0.rows()
    }
}

/// An open Windows ODBC connection, for callers that reuse one connection across multiple queries
/// (such as a main report and its subreports).
pub struct OdbcConn {
    #[cfg(windows)]
    conn: odbc_api::Connection<'static>,
    dbms_name: String,
    dialect: Dialect,
}

impl std::fmt::Debug for OdbcConn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OdbcConn")
            .field("dbms_name", &self.dbms_name)
            .field("dialect", &self.dialect)
            .finish()
    }
}

#[cfg(windows)]
fn shared_odbc_env() -> Result<&'static odbc_api::Environment, OdbcError> {
    use std::sync::OnceLock;
    static ENV: OnceLock<Result<odbc_api::Environment, String>> = OnceLock::new();
    match ENV.get_or_init(|| odbc_api::Environment::new().map_err(|e| e.to_string())) {
        Ok(env) => Ok(env),
        Err(msg) => Err(OdbcError::Driver(msg.clone())),
    }
}

impl OdbcConn {
    /// Open an ODBC connection from an `odbc://` URL, `dsn://` URL, or raw ODBC connection string.
    ///
    /// # Errors
    ///
    /// - [`DbError::Connect`] — URL parsing failed, the ODBC Driver Manager could not initialize,
    ///   or the driver refused the connection.
    pub fn open(url_or_conn_str: &str) -> Result<OdbcConn, DbError> {
        let conn_str = connection_string_from_url(url_or_conn_str).map_err(DbError::connect)?;
        #[cfg(windows)]
        {
            let env = shared_odbc_env().map_err(DbError::connect)?;
            let conn = env
                .connect_with_connection_string(&conn_str, odbc_api::ConnectionOptions::default())
                .map_err(|e| DbError::connect(OdbcError::Driver(e.to_string())))?;
            let dbms_name = conn.database_management_system_name().unwrap_or_default();
            let dialect = if dbms_name.is_empty() {
                detect_dialect(&conn_str)
            } else {
                detect_dialect(&dbms_name)
            };
            Ok(OdbcConn {
                conn,
                dbms_name,
                dialect,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = conn_str;
            Err(DbError::connect(OdbcError::UnsupportedPlatform))
        }
    }

    /// The `SQL_DBMS_NAME` reported by the connected ODBC driver (empty if unavailable).
    pub fn dbms_name(&self) -> &str {
        &self.dbms_name
    }

    /// The [`Dialect`] selected for this connection from its DBMS name / driver hint.
    pub fn detected_dialect(&self) -> Dialect {
        self.dialect
    }

    /// Execute an already-generated [`SqlQuery`] on this connection and re-type every cell against
    /// the query's declared [`rpt_data::Column`] schema.
    ///
    /// # Errors
    ///
    /// - [`DbError::Query`] — statement execution or row fetching failed; carries the SQL text.
    pub fn run_query(&self, query: &SqlQuery) -> Result<OdbcSource, DbError> {
        self.run_query_inner(query)
            .map_err(|e| e.in_context(None, Some(&query.sql)))
    }

    fn run_query_inner(&self, query: &SqlQuery) -> Result<OdbcSource, DbError> {
        #[cfg(windows)]
        {
            use odbc_api::Cursor;
            let columns = query.result_columns();
            let n = columns.len();
            let binary: Vec<bool> = columns.iter().map(|c| c.value_type.is_binary()).collect();
            let mut cursor = self
                .conn
                .execute(&query.sql, (), None)
                .map_err(|e| DbError::query(OdbcError::Driver(e.to_string())))?;
            let Some(ref mut cur) = cursor else {
                return Ok(OdbcSource(RowData::new(columns, Vec::new())));
            };

            let mut text_buf: Vec<u8> = Vec::new();
            let mut bin_buf: Vec<u8> = Vec::new();
            let data =
                RowData::from_cells(columns, || -> Result<Option<Vec<Option<Cell>>>, DbError> {
                    let Some(mut row) = cur
                        .next_row()
                        .map_err(|e| DbError::query(OdbcError::Driver(e.to_string())))?
                    else {
                        return Ok(None);
                    };
                    let mut cells = Vec::with_capacity(n);
                    for (idx, &is_binary) in binary.iter().enumerate() {
                        let col_num = u16::try_from(idx + 1).map_err(|_| {
                            DbError::query(OdbcError::Driver(
                                "result set exceeds 65,535 columns".into(),
                            ))
                        })?;
                        let cell = if is_binary {
                            bin_buf.clear();
                            let not_null = row
                                .get_binary(col_num, &mut bin_buf)
                                .map_err(|e| DbError::query(OdbcError::Driver(e.to_string())))?;
                            not_null.then(|| Cell::Bytes(bin_buf.clone()))
                        } else {
                            text_buf.clear();
                            let not_null = row
                                .get_text(col_num, &mut text_buf)
                                .map_err(|e| DbError::query(OdbcError::Driver(e.to_string())))?;
                            not_null.then(|| {
                                Cell::Text(String::from_utf8_lossy(&text_buf).into_owned())
                            })
                        };
                        cells.push(cell);
                    }
                    Ok(Some(cells))
                })?;
            Ok(OdbcSource(data))
        }
        #[cfg(not(windows))]
        {
            let _ = query;
            Err(DbError::query(OdbcError::UnsupportedPlatform))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn windows_odbc_driver_manager_enumerates_installed_drivers() {
        let drivers = list_drivers().expect("Windows ODBC Driver Manager initializes");
        assert!(
            !drivers.is_empty(),
            "expected at least one installed Windows ODBC driver (e.g. SQL Server)"
        );
        // `list_data_sources` should succeed cleanly even if zero custom DSNs are configured.
        let _dsns = list_data_sources().expect("Windows ODBC DSN enumeration succeeds");
    }

    #[cfg(windows)]
    #[test]
    fn missing_dsn_returns_structured_connect_error() {
        let err = OdbcConn::open("dsn://__rpt_rs_nonexistent_dsn_9f8e7d__").unwrap_err();
        assert!(
            matches!(err, DbError::Connect { .. }),
            "expected Connect error, got {err:?}"
        );
    }

    #[test]
    fn empty_database_fails_with_no_query_before_connecting() {
        let db = Database::default();
        let err = OdbcSource::fetch_with_dialect(
            "dsn://NoSuchDsn",
            &db,
            &[],
            None,
            &[],
            None,
            Dialect::Odbc,
        )
        .unwrap_err();
        assert!(matches!(err, DbError::NoQuery { .. }), "got {err:?}");
    }
}
