//! Integration tests for `rpt-db-json`.

use rpt_data::{build_dataset, RowSource};
use rpt_db_json::{CsvRowSource, CsvSourceOptions, JsonDataSet, JsonRowSource};
use rpt_formula::eval::{Date, Time, Value};
use rpt_model::{DataDefinition, FieldValueType};

#[test]
fn json_dataset_parses_multitable_types_nested_objects_and_runs_pipeline() {
    let payload = r#"{
        "Orders": [
            {
                "id": 101,
                "amount": 1250.5,
                "paid": true,
                "order_date": "2026-12-01",
                "shipped_at": "2026-12-02T14:30:00Z",
                "customer": { "name": "Acme Corp" }
            },
            {
                "id": 102,
                "amount": 400,
                "paid": false,
                "order_date": "2026-12-03",
                "shipped_at": null,
                "customer": { "name": "Beta LLC" }
            }
        ],
        "Meta": [{ "version": 2 }]
    }"#;

    let ds = JsonDataSet::parse(payload).expect("valid JSON dataset");
    assert_eq!(ds.table_names(), vec!["Meta", "Orders"]);

    let orders = ds.table("orders").expect("case-insensitive lookup");
    let rows = orders.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].get("amount"), Some(&Value::Number(1250.5)));
    assert_eq!(rows[0].get("paid"), Some(&Value::Bool(true)));
    assert_eq!(
        rows[0].get("order_date"),
        Some(&Value::Date(Date::new(2026, 12, 1)))
    );
    assert_eq!(
        rows[0].get("shipped_at"),
        Some(&Value::DateTime(
            Date::new(2026, 12, 2),
            Time::new(14, 30, 0)
        ))
    );
    assert_eq!(
        rows[0].get("customer_name"),
        Some(&Value::Str("Acme Corp".into()))
    );
    assert_eq!(rows[1].get("shipped_at"), Some(&Value::Null));

    let dataset = build_dataset(orders, &DataDefinition::default());
    assert_eq!(dataset.iter_detail_rows().len(), 2);
}

#[test]
fn json_row_source_parses_top_level_array() {
    let src = JsonRowSource::from_json_str("Items", r#"[{"sku":"A1","qty":3}]"#).expect("ok");
    assert_eq!(src.columns().len(), 2);
    assert_eq!(
        src.rows()[0].get("Items.sku"),
        Some(&Value::Str("A1".into()))
    );
    assert_eq!(src.rows()[0].get("qty"), Some(&Value::Number(3.0)));
}

#[test]
fn csv_row_source_parses_rfc4180_bom_quotes_nulls_and_types() {
    let csv = "\u{feff}id,customer,amount,active,created\r\n\
               1,\"Acme, \"\"North\"\"\",1250.50,true,2026-12-01\r\n\
               2,Beta,,false,2026-12-02\r\n";
    let src = CsvRowSource::from_csv_str("Orders", csv, &CsvSourceOptions::default()).expect("ok");
    assert_eq!(src.columns()[0].value_type, FieldValueType::Number);
    assert_eq!(src.columns()[1].value_type, FieldValueType::String);
    assert_eq!(src.columns()[2].value_type, FieldValueType::Number);
    assert_eq!(src.columns()[3].value_type, FieldValueType::Boolean);
    assert_eq!(src.columns()[4].value_type, FieldValueType::Date);

    let rows = src.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].get("customer"),
        Some(&Value::Str("Acme, \"North\"".into()))
    );
    assert_eq!(rows[0].get("amount"), Some(&Value::Number(1250.5)));
    assert_eq!(rows[1].get("amount"), Some(&Value::Null));

    let dataset = build_dataset(&src, &DataDefinition::default());
    assert_eq!(dataset.iter_detail_rows().len(), 2);
}
