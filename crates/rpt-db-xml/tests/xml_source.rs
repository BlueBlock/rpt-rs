//! Integration tests for `rpt-db-xml`.

use rpt_data::{build_dataset, RowSource};
use rpt_db_xml::{XmlDataSet, XmlError, XmlRowSource};
use rpt_formula::eval::{Date, Time, Value};
use rpt_model::{DataDefinition, FieldValueType};

const ADONET_DATASET: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<!-- Sample ADO.NET DataSet.WriteXml export -->
<NewDataSet xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
  <xs:schema id="NewDataSet" xmlns:xs="http://www.w3.org/2001/XMLSchema">
    <xs:element name="Orders"/>
  </xs:schema>
  <Orders>
    <OrderId>101</OrderId>
    <Customer>Acme &amp; Co</Customer>
    <Amount>1250.50</Amount>
    <Paid>true</Paid>
    <OrderDate>2026-12-01</OrderDate>
    <ShippedAt>2026-12-02T14:30:00Z</ShippedAt>
    <Notes><![CDATA[Urgent <priority>]]></Notes>
  </Orders>
  <Orders>
    <OrderId>102</OrderId>
    <Customer>Beta Corp</Customer>
    <Amount>400.00</Amount>
    <Paid>false</Paid>
    <OrderDate>2026-12-03</OrderDate>
    <ShippedAt xsi:nil="true"/>
    <Notes xsi:nil="true"/>
  </Orders>
  <Customers id="1">
    <Name>Acme &amp; Co</Name>
  </Customers>
</NewDataSet>"#;

#[test]
fn parses_adonet_dataset_with_types_nulls_cdata_and_runs_pipeline() {
    let ds = XmlDataSet::parse(ADONET_DATASET).expect("valid dataset");
    assert_eq!(ds.table_names(), vec!["Customers", "Orders"]);

    let orders = ds.table("orders").expect("case-insensitive lookup");
    assert_eq!(orders.columns().len(), 7);
    let col_type = |name: &str| {
        orders
            .columns()
            .iter()
            .find(|c| c.name == name)
            .map(|c| c.value_type)
    };
    assert_eq!(col_type("Orders.OrderId"), Some(FieldValueType::Number));
    assert_eq!(col_type("Orders.Customer"), Some(FieldValueType::String));
    assert_eq!(col_type("Orders.Paid"), Some(FieldValueType::Boolean));
    assert_eq!(col_type("Orders.OrderDate"), Some(FieldValueType::Date));
    assert_eq!(col_type("Orders.ShippedAt"), Some(FieldValueType::DateTime));

    let rows = orders.rows();
    assert_eq!(rows.len(), 2);
    assert_eq!(
        rows[0].get("Orders.Customer"),
        Some(&Value::Str("Acme & Co".into()))
    );
    assert_eq!(
        rows[0].get("customer"),
        Some(&Value::Str("Acme & Co".into()))
    );
    assert_eq!(rows[0].get("amount"), Some(&Value::Number(1250.5)));
    assert_eq!(rows[0].get("paid"), Some(&Value::Bool(true)));
    assert_eq!(
        rows[0].get("orderdate"),
        Some(&Value::Date(Date::new(2026, 12, 1)))
    );
    assert_eq!(
        rows[0].get("shippedat"),
        Some(&Value::DateTime(
            Date::new(2026, 12, 2),
            Time::new(14, 30, 0),
        ))
    );
    assert_eq!(
        rows[0].get("notes"),
        Some(&Value::Str("Urgent <priority>".into()))
    );
    assert_eq!(rows[1].get("shippedat"), Some(&Value::Null));
    assert_eq!(rows[1].get("notes"), Some(&Value::Null));

    // Feed directly into rpt-data pipeline.
    let dataset = build_dataset(orders, &DataDefinition::default());
    assert_eq!(dataset.iter_detail_rows().len(), 2);

    // Row attributes also become columns.
    let customers = ds.table("Customers").expect("Customers table");
    assert_eq!(customers.rows()[0].get("id"), Some(&Value::Number(1.0)));
}

#[test]
fn from_xml_errors_on_missing_table_or_empty_dataset() {
    let err = XmlRowSource::from_xml(ADONET_DATASET, Some("NoSuchTable")).unwrap_err();
    assert!(matches!(err, XmlError::TableNotFound(_)));

    let err = XmlRowSource::from_xml("<Root></Root>", None).unwrap_err();
    assert!(matches!(err, XmlError::EmptyDataSet));

    let err = XmlRowSource::from_xml("<Root><Unclosed></Root>", None).unwrap_err();
    assert!(matches!(err, XmlError::Parse(_)));
}
