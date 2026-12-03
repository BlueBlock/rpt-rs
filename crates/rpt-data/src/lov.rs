//! Dynamic & cascading List-of-Values (LOV) resolution over any [`RowSource`].
//!
//! Crystal Reports dynamic and cascading parameters populate their prompt choices from a database
//! column (with an optional description column), filtered by any already-selected parent parameter
//! levels (e.g. `Country` → `State` → `City`). [`resolve_dynamic_lov`] provides a backend-agnostic,
//! WASM-portable helper that UI embedders can call against any [`RowSource`] (Postgres, SQLite,
//! SQL Server, XML, JSON, or saved data).

use std::cmp::Ordering;
use std::collections::BTreeMap;

use rpt_formula::eval::Value;

use crate::source::RowSource;
use crate::value_order::{compare_values, value_key};

/// Sort order for resolved [`LovEntry`] items.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LovSort {
    /// Sort ascending by [`LovEntry::value`] (the default).
    #[default]
    ValueAsc,
    /// Sort descending by [`LovEntry::value`].
    ValueDesc,
    /// Sort ascending by [`LovEntry::description`] (falling back to value order).
    DescriptionAsc,
    /// Sort descending by [`LovEntry::description`] (falling back to value order).
    DescriptionDesc,
}

/// Specification for resolving one dynamic (or cascading) parameter level's List of Values.
#[derive(Debug, Clone, PartialEq)]
pub struct LovQuery<'a> {
    /// Column name (full `table.field` or bare `field`) supplying each option's value.
    pub value_column: &'a str,
    /// Optional column name supplying each option's human-readable description.
    pub description_column: Option<&'a str>,
    /// Parent-level `(column, selected_value)` equality filters for cascading prompts.
    /// A row must match every filter to contribute to the resolved list.
    pub parent_filters: Vec<(&'a str, Value)>,
    /// Sort order applied to the deduplicated entries.
    pub sort: LovSort,
    /// Whether to include [`Value::Null`] values in the returned list. Default: `false`.
    pub include_nulls: bool,
}

impl<'a> LovQuery<'a> {
    /// Create a query for `value_column` with default ascending value sort and no parent filters.
    pub fn new(value_column: &'a str) -> Self {
        Self {
            value_column,
            description_column: None,
            parent_filters: Vec::new(),
            sort: LovSort::ValueAsc,
            include_nulls: false,
        }
    }

    /// Attach an optional description column.
    pub fn with_description(mut self, column: &'a str) -> Self {
        self.description_column = Some(column);
        self
    }

    /// Add a parent-level `(column, value)` filter for cascading prompt resolution.
    pub fn with_parent_filter(mut self, column: &'a str, value: Value) -> Self {
        self.parent_filters.push((column, value));
        self
    }

    /// Set the sort order for the resolved entries.
    pub fn with_sort(mut self, sort: LovSort) -> Self {
        self.sort = sort;
        self
    }
}

/// One deduplicated choice in a resolved List of Values.
#[derive(Debug, Clone, PartialEq)]
pub struct LovEntry {
    /// The parameter value submitted when this choice is picked.
    pub value: Value,
    /// Optional human-readable label from [`LovQuery::description_column`].
    pub description: Option<String>,
}

/// Resolve a deduplicated, sorted List of Values for `query` from `source`.
pub fn resolve_dynamic_lov(source: &dyn RowSource, query: &LovQuery<'_>) -> Vec<LovEntry> {
    let mut seen: BTreeMap<String, LovEntry> = BTreeMap::new();

    for row in source.rows() {
        let passes_parents = query.parent_filters.iter().all(|(col, expected)| {
            row.get(col)
                .is_some_and(|actual| compare_values(actual, expected) == Ordering::Equal)
        });
        if !passes_parents {
            continue;
        }

        let val = row.get(query.value_column).cloned().unwrap_or(Value::Null);
        if matches!(val, Value::Null) && !query.include_nulls {
            continue;
        }

        let desc = query.description_column.and_then(|col| match row.get(col) {
            Some(Value::Null) | None => None,
            Some(Value::Str(s)) => Some(s.clone()),
            Some(Value::Number(n)) => Some(n.to_string()),
            Some(Value::Bool(b)) => Some(b.to_string()),
            Some(other) => Some(format!("{other:?}")),
        });

        let key = value_key(&val);
        seen.entry(key).or_insert(LovEntry {
            value: val,
            description: desc,
        });
    }

    let mut entries: Vec<LovEntry> = seen.into_values().collect();
    entries.sort_by(|a, b| match query.sort {
        LovSort::ValueAsc => compare_values(&a.value, &b.value),
        LovSort::ValueDesc => compare_values(&b.value, &a.value),
        LovSort::DescriptionAsc => a
            .description
            .as_deref()
            .unwrap_or("")
            .cmp(b.description.as_deref().unwrap_or(""))
            .then_with(|| compare_values(&a.value, &b.value)),
        LovSort::DescriptionDesc => b
            .description
            .as_deref()
            .unwrap_or("")
            .cmp(a.description.as_deref().unwrap_or(""))
            .then_with(|| compare_values(&b.value, &a.value)),
    });
    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{Column, Row};
    use rpt_model::FieldValueType;

    struct MemSource {
        cols: Vec<Column>,
        rows: Vec<Row>,
    }

    impl RowSource for MemSource {
        fn columns(&self) -> &[Column] {
            &self.cols
        }
        fn rows(&self) -> Vec<Row> {
            self.rows.clone()
        }
    }

    fn geo_source() -> MemSource {
        let cols = vec![
            Column {
                name: "geo.country".into(),
                value_type: FieldValueType::String,
            },
            Column {
                name: "geo.state".into(),
                value_type: FieldValueType::String,
            },
            Column {
                name: "geo.state_name".into(),
                value_type: FieldValueType::String,
            },
        ];
        let mut rows = Vec::new();
        for (c, s, name) in [
            ("US", "NY", "New York"),
            ("US", "CA", "California"),
            ("US", "NY", "New York"), // duplicate
            ("CA", "ON", "Ontario"),
            ("US", "", ""),
        ] {
            let mut r = Row::default();
            r.insert("geo.country", Value::Str(c.into()));
            r.insert(
                "geo.state",
                if s.is_empty() {
                    Value::Null
                } else {
                    Value::Str(s.into())
                },
            );
            r.insert(
                "geo.state_name",
                if name.is_empty() {
                    Value::Null
                } else {
                    Value::Str(name.into())
                },
            );
            rows.push(r);
        }
        MemSource { cols, rows }
    }

    #[test]
    fn resolves_cascading_lov_with_dedup_descriptions_and_sort() {
        let src = geo_source();
        let q = LovQuery::new("geo.state")
            .with_description("geo.state_name")
            .with_parent_filter("geo.country", Value::Str("US".into()))
            .with_sort(LovSort::DescriptionDesc);

        let entries = resolve_dynamic_lov(&src, &q);
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].value, Value::Str("NY".into()));
        assert_eq!(entries[0].description.as_deref(), Some("New York"));
        assert_eq!(entries[1].value, Value::Str("CA".into()));
        assert_eq!(entries[1].description.as_deref(), Some("California"));
    }
}
