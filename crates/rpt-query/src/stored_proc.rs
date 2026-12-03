//! Dialect-aware Stored Procedure call SQL generation.
//!
//! Crystal Reports backed by stored procedures (`QE_Table` SP sources) invoke the procedure with
//! bound parameter values rather than `SELECT ... FROM ...`. [`build_stored_proc_call`] emits the
//! appropriate call syntax for each [`Dialect`] with dialect-correct identifier quoting and typed
//! literal formatting.

use rpt_formula::eval::{Date, Time, Value};

use crate::Dialect;

/// Build a dialect-appropriate stored-procedure invocation statement for `proc_name` with bound
/// `(name, value)` parameters.
///
/// - [`Dialect::Postgres`]: `SELECT * FROM "schema"."proc"(v1, v2)`
/// - [`Dialect::Mysql`]: ``CALL `schema`.`proc`(v1, v2)``
/// - [`Dialect::MsSql`]: `EXEC [schema].[proc] @p1 = v1, @p2 = v2`
/// - [`Dialect::Sqlite`]: `SELECT * FROM "proc"(v1, v2)`
pub fn build_stored_proc_call(
    proc_name: &str,
    params: &[(String, Value)],
    dialect: Dialect,
) -> String {
    let quoted_proc = quote_qualified(proc_name, dialect);
    match dialect {
        Dialect::MsSql => {
            if params.is_empty() {
                format!("EXEC {quoted_proc}")
            } else {
                let args: Vec<String> = params
                    .iter()
                    .map(|(name, val)| {
                        let clean = name.trim_start_matches(['?', '@']);
                        format!("@{clean} = {}", sql_literal(val, dialect))
                    })
                    .collect();
                format!("EXEC {quoted_proc} {}", args.join(", "))
            }
        }
        Dialect::Mysql => {
            let args: Vec<String> = params
                .iter()
                .map(|(_, val)| sql_literal(val, dialect))
                .collect();
            format!("CALL {quoted_proc}({})", args.join(", "))
        }
        Dialect::Postgres | Dialect::Sqlite => {
            let args: Vec<String> = params
                .iter()
                .map(|(_, val)| sql_literal(val, dialect))
                .collect();
            format!("SELECT * FROM {quoted_proc}({})", args.join(", "))
        }
    }
}

fn quote_qualified(name: &str, dialect: Dialect) -> String {
    name.split('.')
        .map(|part| dialect.quote_ident(part.trim()))
        .collect::<Vec<_>>()
        .join(".")
}

fn sql_literal(val: &Value, dialect: Dialect) -> String {
    match val {
        Value::Null => "NULL".to_string(),
        Value::Bool(b) => match dialect {
            Dialect::MsSql => if *b { "1" } else { "0" }.to_string(),
            Dialect::Postgres | Dialect::Mysql | Dialect::Sqlite => {
                if *b { "TRUE" } else { "FALSE" }.to_string()
            }
        },
        Value::Number(n) | Value::Currency(n) => {
            if n.is_finite() {
                n.to_string()
            } else {
                "NULL".to_string()
            }
        }
        Value::Str(s) => {
            let escaped = s.replace('\'', "''");
            if matches!(dialect, Dialect::MsSql) && !s.is_ascii() {
                format!("N'{escaped}'")
            } else {
                format!("'{escaped}'")
            }
        }
        Value::Date(d) => format_date(*d, dialect),
        Value::Time(t) => format_time(*t, dialect),
        Value::DateTime(d, t) => format_datetime(*d, *t, dialect),
        Value::Array(items) => {
            let inner: Vec<String> = items.iter().map(|v| sql_literal(v, dialect)).collect();
            format!("({})", inner.join(", "))
        }
        Value::Range { .. } | Value::Bytes(_) => "NULL".to_string(),
    }
}

fn format_date(d: Date, dialect: Dialect) -> String {
    let iso = format!("{:04}-{:02}-{:02}", d.year, d.month, d.day);
    match dialect {
        Dialect::MsSql => format!("CAST('{iso}' AS date)"),
        Dialect::Sqlite => format!("'{iso}'"),
        Dialect::Postgres | Dialect::Mysql => format!("DATE '{iso}'"),
    }
}

fn format_time(t: Time, dialect: Dialect) -> String {
    let iso = format!("{:02}:{:02}:{:02}", t.hour, t.minute, t.second);
    match dialect {
        Dialect::MsSql => format!("CAST('{iso}' AS time)"),
        Dialect::Sqlite => format!("'{iso}'"),
        Dialect::Postgres | Dialect::Mysql => format!("TIME '{iso}'"),
    }
}

fn format_datetime(d: Date, t: Time, dialect: Dialect) -> String {
    let iso = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        d.year, d.month, d.day, t.hour, t.minute, t.second
    );
    match dialect {
        Dialect::MsSql => format!("CAST('{iso}' AS datetime2)"),
        Dialect::Sqlite => format!("'{iso}'"),
        Dialect::Postgres | Dialect::Mysql => format!("TIMESTAMP '{iso}'"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generates_dialect_specific_stored_proc_calls() {
        let params = vec![
            ("?Region".to_string(), Value::Str("East".into())),
            ("@Since".to_string(), Value::Date(Date::new(2026, 1, 15))),
            ("Active".to_string(), Value::Bool(true)),
        ];

        assert_eq!(
            build_stored_proc_call("dbo.sp_Sales", &params, Dialect::MsSql),
            "EXEC [dbo].[sp_Sales] @Region = 'East', @Since = CAST('2026-01-15' AS date), @Active = 1"
        );
        assert_eq!(
            build_stored_proc_call("sales.sp_monthly", &params, Dialect::Mysql),
            "CALL `sales`.`sp_monthly`('East', DATE '2026-01-15', TRUE)"
        );
        assert_eq!(
            build_stored_proc_call("public.fn_sales", &params, Dialect::Postgres),
            r#"SELECT * FROM "public"."fn_sales"('East', DATE '2026-01-15', TRUE)"#
        );
    }
}
