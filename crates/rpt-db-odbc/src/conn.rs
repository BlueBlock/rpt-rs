//! Pure connection-string parsing, report [`ConnectionInfo`] extraction, and SQL dialect
//! detection for [`crate::OdbcSource`]. Platform-independent so every rule is unit-tested on all
//! operating systems.

use crate::OdbcError;
use rpt_model::ConnectionInfo;
use rpt_query::Dialect;

/// Convert a user-supplied URL or raw ODBC connection string into a Windows ODBC connection string
/// suitable for `SQLDriverConnect`.
///
/// Accepted forms:
/// - **Raw connection string** containing `=` (e.g. `DSN=Northwind;Trusted_Connection=yes;` or
///   `DRIVER={ODBC Driver 18 for SQL Server};SERVER=localhost;Trusted_Connection=yes;`).
/// - **`odbc:` / `odbc://` wrapping a raw connection string** (e.g.
///   `odbc://DSN=Northwind;Trusted_Connection=yes`).
/// - **`dsn://[user[:pass]@]DsnName[/database][?Key=Val&…]`** — builds
///   `DSN=…;UID=…;PWD=…;DATABASE=…;…` with ODBC `{…}` escaping for special characters.
/// - **`odbc:///path/to/file.accdb`** or **`.mdb`** — builds a Microsoft Access ACE connection
///   string (`DRIVER={Microsoft Access Driver (*.mdb, *.accdb)};DBQ=…;`).
/// - **`odbc://[user[:pass]@]host[:port][/database]?driver=…&…`** — builds a DSN-less connection
///   string with `DRIVER`, `SERVER`, `DATABASE`, `UID`, `PWD`, and query parameters.
///
/// # Errors
///
/// Returns [`OdbcError::Url`] when the input is empty or malformed. The error message never
/// repeats the input URL or credentials.
pub fn connection_string_from_url(input: &str) -> Result<String, OdbcError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(OdbcError::Url("empty ODBC connection string or URL".into()));
    }

    // `dsn://[user[:pass]@]DsnName[/db][?k=v&...]`
    if let Some(rest) = strip_scheme_ci(trimmed, "dsn://") {
        return build_dsn_url(rest);
    }

    // `odbc://...` or `odbc:...`
    if let Some(rest) = strip_scheme_ci(trimmed, "odbc://") {
        // Direct Microsoft Access database file shortcut: `odbc:///C:/data/northwind.accdb`
        if let Some(file_path) = rest.strip_prefix('/') {
            let (path_part, query_part) = split_query(file_path);
            let decoded = percent_decode(path_part)?;
            let lower = decoded.to_ascii_lowercase();
            if lower.ends_with(".accdb") || lower.ends_with(".mdb") {
                return build_access_conn(&decoded, query_part);
            }
        }
        // Raw ODBC key=value string wrapped with `odbc://` (e.g. `odbc://DSN=Foo;UID=sa`)
        if is_raw_kv_conn_str(rest) {
            return Ok(rest.to_string());
        }
        return build_odbc_host_url(rest);
    }
    if let Some(rest) = strip_scheme_ci(trimmed, "odbc:") {
        let rest = rest.trim();
        if rest.is_empty() {
            return Err(OdbcError::Url("empty connection string after odbc:".into()));
        }
        return Ok(rest.to_string());
    }

    // Bare ODBC key=value connection string (`DSN=...` / `DRIVER=...`).
    if trimmed.contains('=') {
        return Ok(trimmed.to_string());
    }

    Err(OdbcError::Url(
        "expected an odbc:// URL, dsn:// URL, or key=value ODBC connection string".into(),
    ))
}

/// Derive a best-effort ODBC connection string from a report table's decoded [`ConnectionInfo`].
///
/// Reads standard report connection attributes (`ConnectionString`, `DSN`, `QE_ServerDescription`,
/// `Server`, `PreQEServerName`, `QE_DatabaseName`, `Database`, `Driver`, `Trusted_Connection`,
/// `Integrated Security`, `SSO_Enabled`) plus [`ConnectionInfo::user_name`]. Passwords are never
/// retained in [`ConnectionInfo`], so callers using SQL authentication should append `PWD=…` (or
/// override via an environment URL). Returns `None` when the connection carries neither a DSN,
/// driver, server, nor raw connection string.
pub fn connection_string_from_model(conn: &ConnectionInfo) -> Option<String> {
    let attr = |names: &[&str]| -> Option<&str> {
        names.iter().find_map(|want| {
            conn.attributes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(want))
                .map(|(_, v)| v.trim())
                .filter(|v| !v.is_empty())
        })
    };

    if let Some(raw) = attr(&["ConnectionString", "Connection String"]) {
        return Some(raw.to_string());
    }

    let dsn = attr(&[
        "DSN",
        "Data Source",
        "QE_ServerDescription",
        "PreQEServerName",
    ]);
    let driver = attr(&["Driver", "ODBC Driver"]);
    let server = attr(&["Server"]);
    let database = attr(&["QE_DatabaseName", "Database", "Initial Catalog"]);

    let mut parts: Vec<String> = Vec::new();
    if let Some(drv) = driver {
        parts.push(format!("DRIVER={}", odbc_escape_driver(drv)));
        if let Some(srv) = server.or(dsn) {
            parts.push(format!("SERVER={}", odbc_escape_value(srv)));
        }
    } else if let Some(d) = dsn {
        parts.push(format!("DSN={}", odbc_escape_value(d)));
    } else {
        let srv = server?;
        parts.push(format!("SERVER={}", odbc_escape_value(srv)));
    }

    if let Some(db) = database {
        parts.push(format!("DATABASE={}", odbc_escape_value(db)));
    }
    if let Some(user) = conn
        .user_name
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
    {
        parts.push(format!("UID={}", odbc_escape_value(user)));
    }
    let trusted =
        attr(&["Trusted_Connection", "Integrated Security", "SSO_Enabled"]).is_some_and(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "sspi"
            )
        });
    if trusted {
        parts.push("Trusted_Connection=yes".to_string());
    }

    Some(parts.join(";"))
}

/// Choose the best [`Dialect`] for a connected ODBC driver based on its reported `SQL_DBMS_NAME`
/// (or a connection string's `DRIVER=…` hint).
///
/// - SQL Server → [`Dialect::MsSql`] (`[…]` quoting + T-SQL `CONVERT` + `WHERE` push-down)
/// - PostgreSQL → [`Dialect::Postgres`]
/// - MySQL / MariaDB → [`Dialect::Mysql`]
/// - SQLite → [`Dialect::Sqlite`]
/// - Everything else (Access, Oracle, DB2, Sybase, generic ODBC) → [`Dialect::Odbc`] (ANSI
///   quoting, uncast columns converted on fetch by the ODBC driver, ODBC escape-sequence literals)
pub fn detect_dialect(dbms_or_hint: &str) -> Dialect {
    let lower = dbms_or_hint.to_ascii_lowercase();
    if lower.contains("sql server") || lower.contains("mssql") {
        Dialect::MsSql
    } else if lower.contains("postgres") {
        Dialect::Postgres
    } else if lower.contains("mysql") || lower.contains("mariadb") {
        Dialect::Mysql
    } else if lower.contains("sqlite") {
        Dialect::Sqlite
    } else {
        Dialect::Odbc
    }
}

/// Escape an ODBC connection-string attribute value per the ODBC specification: if the value
/// contains `;`, `{`, `}`, or leading/trailing whitespace, wrap it in `{…}` and double any
/// embedded `}`.
pub(crate) fn odbc_escape_value(v: &str) -> String {
    let needs_braces = v.contains([';', '{', '}']) || v.starts_with(' ') || v.ends_with(' ');
    if needs_braces {
        format!("{{{}}}", v.replace('}', "}}"))
    } else {
        v.to_string()
    }
}

/// Wrap an ODBC `DRIVER=` value in `{…}` unless it is already brace-enclosed.
fn odbc_escape_driver(driver: &str) -> String {
    let d = driver.trim();
    if d.starts_with('{') && d.ends_with('}') {
        d.to_string()
    } else {
        format!("{{{}}}", d.replace('}', "}}"))
    }
}

fn strip_scheme_ci<'a>(s: &'a str, scheme: &str) -> Option<&'a str> {
    if s.len() >= scheme.len() && s[..scheme.len()].eq_ignore_ascii_case(scheme) {
        Some(&s[scheme.len()..])
    } else {
        None
    }
}

fn split_query(s: &str) -> (&str, Option<&str>) {
    match s.split_once('?') {
        Some((a, b)) => (a, Some(b)),
        None => (s, None),
    }
}

/// Heuristic: `odbc://DSN=Foo;UID=Bar` has `=` before any `/` or `?` or `@`.
fn is_raw_kv_conn_str(rest: &str) -> bool {
    let head = rest.split(['/', '?', '@']).next().unwrap_or(rest);
    head.contains('=')
}

fn build_dsn_url(rest: &str) -> Result<String, OdbcError> {
    let (authority_and_path, query) = split_query(rest);
    let (authority, db) = match authority_and_path.split_once('/') {
        Some((a, d)) => (a, (!d.is_empty()).then_some(d)),
        None => (authority_and_path, None),
    };
    let (creds, dsn_raw) = match authority.rsplit_once('@') {
        Some((c, h)) => (Some(c), h),
        None => (None, authority),
    };
    let dsn = percent_decode(dsn_raw)?;
    if dsn.trim().is_empty() {
        return Err(OdbcError::Url("missing DSN name in dsn:// URL".into()));
    }

    let mut parts = vec![format!("DSN={}", odbc_escape_value(&dsn))];
    append_credentials(&mut parts, creds)?;
    if let Some(db_raw) = db {
        let db_name = percent_decode(db_raw)?;
        if !db_name.is_empty() {
            parts.push(format!("DATABASE={}", odbc_escape_value(&db_name)));
        }
    }
    append_query_attrs(&mut parts, query)?;
    Ok(parts.join(";"))
}

fn build_odbc_host_url(rest: &str) -> Result<String, OdbcError> {
    let (authority_and_path, query) = split_query(rest);
    let (authority, db) = match authority_and_path.split_once('/') {
        Some((a, d)) => (a, (!d.is_empty()).then_some(d)),
        None => (authority_and_path, None),
    };
    let (creds, host_port) = match authority.rsplit_once('@') {
        Some((c, h)) => (Some(c), h),
        None => (None, authority),
    };
    if host_port.trim().is_empty() {
        return Err(OdbcError::Url("missing server host in odbc:// URL".into()));
    }
    // ODBC SQL Server / generic convention: `host:port` → `host,port` when a numeric port is given.
    let server = match host_port.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => {
            format!("{h},{p}")
        }
        _ => percent_decode(host_port)?,
    };

    let mut driver: Option<String> = None;
    let mut extra: Vec<(String, String)> = Vec::new();
    if let Some(q) = query {
        for pair in q.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let key = percent_decode_query(k)?;
            let val = percent_decode_query(v)?;
            if key.eq_ignore_ascii_case("driver") {
                driver = Some(val);
            } else if !key.is_empty() {
                extra.push((key, val));
            }
        }
    }

    let mut parts = Vec::new();
    if let Some(drv) = driver {
        parts.push(format!("DRIVER={}", odbc_escape_driver(&drv)));
    }
    parts.push(format!("SERVER={}", odbc_escape_value(&server)));
    if let Some(db_raw) = db {
        let db_name = percent_decode(db_raw)?;
        if !db_name.is_empty() {
            parts.push(format!("DATABASE={}", odbc_escape_value(&db_name)));
        }
    }
    append_credentials(&mut parts, creds)?;
    for (k, v) in extra {
        parts.push(format!("{k}={}", odbc_escape_value(&v)));
    }
    Ok(parts.join(";"))
}

fn build_access_conn(path: &str, query: Option<&str>) -> Result<String, OdbcError> {
    let win_path = path.replace('/', "\\");
    let mut parts = vec![
        "DRIVER={Microsoft Access Driver (*.mdb, *.accdb)}".to_string(),
        format!("DBQ={}", odbc_escape_value(&win_path)),
    ];
    append_query_attrs(&mut parts, query)?;
    Ok(parts.join(";"))
}

fn append_credentials(parts: &mut Vec<String>, creds: Option<&str>) -> Result<(), OdbcError> {
    let Some(c) = creds else {
        return Ok(());
    };
    let (user_raw, pass_raw) = match c.split_once(':') {
        Some((u, p)) => (u, Some(p)),
        None => (c, None),
    };
    let user = percent_decode(user_raw)?;
    if !user.is_empty() {
        parts.push(format!("UID={}", odbc_escape_value(&user)));
    }
    if let Some(p_raw) = pass_raw {
        let pass = percent_decode(p_raw)?;
        parts.push(format!("PWD={}", odbc_escape_value(&pass)));
    }
    Ok(())
}

fn append_query_attrs(parts: &mut Vec<String>, query: Option<&str>) -> Result<(), OdbcError> {
    let Some(q) = query else {
        return Ok(());
    };
    for pair in q.split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode_query(k)?;
        let val = percent_decode_query(v)?;
        if key.is_empty() {
            continue;
        }
        if key.eq_ignore_ascii_case("driver") {
            parts.push(format!("DRIVER={}", odbc_escape_driver(&val)));
        } else {
            parts.push(format!("{key}={}", odbc_escape_value(&val)));
        }
    }
    Ok(())
}

fn percent_decode_query(s: &str) -> Result<String, OdbcError> {
    percent_decode(&s.replace('+', " "))
}

fn percent_decode(s: &str) -> Result<String, OdbcError> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(OdbcError::Url("truncated percent-escape in URL".into()));
            }
            let hi = hex_nibble(bytes[i + 1])
                .ok_or_else(|| OdbcError::Url("invalid hex escape in URL".into()))?;
            let lo = hex_nibble(bytes[i + 2])
                .ok_or_else(|| OdbcError::Url("invalid hex escape in URL".into()))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| OdbcError::Url("non-UTF-8 percent-escape in URL".into()))
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dsn_url_builds_escaped_connection_string() {
        let cs = connection_string_from_url(
            "dsn://sa:p%3Ba%7Ds@SalesDSN/Reporting?Trusted_Connection=no",
        )
        .unwrap();
        assert_eq!(
            cs,
            "DSN=SalesDSN;UID=sa;PWD={p;a}}s};DATABASE=Reporting;Trusted_Connection=no"
        );
    }

    #[test]
    fn odbc_host_url_builds_dsn_less_connection_string() {
        let cs = connection_string_from_url(
            "odbc://reporter:secret@db.corp.local:1433/Meridian?driver=ODBC+Driver+18+for+SQL+Server&Encrypt=yes",
        )
        .unwrap();
        assert_eq!(
            cs,
            "DRIVER={ODBC Driver 18 for SQL Server};SERVER=db.corp.local,1433;DATABASE=Meridian;UID=reporter;PWD=secret;Encrypt=yes"
        );
    }

    #[test]
    fn odbc_access_file_url_builds_ace_connection_string() {
        let cs = connection_string_from_url("odbc:///C:/Reports/Xtreme.accdb").unwrap();
        assert_eq!(
            cs,
            "DRIVER={Microsoft Access Driver (*.mdb, *.accdb)};DBQ=C:\\Reports\\Xtreme.accdb"
        );
    }

    #[test]
    fn raw_connection_strings_pass_through_with_or_without_scheme() {
        let raw = "DSN=Xtreme Sample Database;Trusted_Connection=yes";
        assert_eq!(connection_string_from_url(raw).unwrap(), raw);
        assert_eq!(
            connection_string_from_url(&format!("odbc://{raw}")).unwrap(),
            raw
        );
        assert_eq!(
            connection_string_from_url(&format!("odbc:{raw}")).unwrap(),
            raw
        );
    }

    #[test]
    fn invalid_urls_error_without_echoing_credentials() {
        let err = connection_string_from_url("dsn://user:TopSecretPass@/db").unwrap_err();
        assert!(!err.to_string().contains("TopSecretPass"));
        assert!(connection_string_from_url("").is_err());
        assert!(connection_string_from_url("just-a-word").is_err());
    }

    #[test]
    fn connection_string_from_report_model_reads_qe_attributes() {
        let ci = ConnectionInfo {
            user_name: Some("report_user".into()),
            attributes: vec![
                ("QE_ServerDescription".into(), "FinanceDSN".into()),
                ("QE_DatabaseName".into(), "Ledger".into()),
                ("SSO_Enabled".into(), "true".into()),
            ],
            ..Default::default()
        };
        assert_eq!(
            connection_string_from_model(&ci).as_deref(),
            Some("DSN=FinanceDSN;DATABASE=Ledger;UID=report_user;Trusted_Connection=yes")
        );
    }

    #[test]
    fn dialect_detection_maps_known_odbc_drivers() {
        assert_eq!(detect_dialect("Microsoft SQL Server"), Dialect::MsSql);
        assert_eq!(detect_dialect("PostgreSQL"), Dialect::Postgres);
        assert_eq!(detect_dialect("MySQL"), Dialect::Mysql);
        assert_eq!(detect_dialect("MariaDB"), Dialect::Mysql);
        assert_eq!(detect_dialect("SQLite3"), Dialect::Sqlite);
        assert_eq!(detect_dialect("ACCESS"), Dialect::Odbc);
        assert_eq!(detect_dialect("Oracle"), Dialect::Odbc);
    }
}
