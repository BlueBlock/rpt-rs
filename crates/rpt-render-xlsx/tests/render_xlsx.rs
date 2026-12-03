//! Integration tests for `rpt-render-xlsx`.

use std::collections::BTreeMap;

use miniz_oxide::inflate::decompress_to_vec;
use rpt_model::{Color, Rect, Twips};
use rpt_pages::{
    DrawOp, FontSpec, ObjectKind, ObjectRef, Page, PageBackend, PageSize, PagedDocument, TextAlign,
    TextRun,
};
use rpt_render_xlsx::{XlsxBackend, XlsxMode, XlsxOptions};

fn text_op(
    left: i32,
    top: i32,
    text: &str,
    section: &str,
    bold: bool,
    instance: Option<u32>,
) -> DrawOp {
    let mut src = ObjectRef::new(section, ObjectKind::Field);
    if let Some(id) = instance {
        src = src.with_instance(id);
    }
    DrawOp::Text(TextRun {
        bounds: Rect {
            left: Twips(left),
            top: Twips(top),
            width: Twips(1200),
            height: Twips(240),
        },
        text: text.to_string(),
        font: FontSpec {
            bold,
            ..FontSpec::default()
        },
        color: Color::default(),
        align: TextAlign::Left,
        rotation: 0.0,
        metrics: None,
        character_spacing: Twips(0),
        source: Some(src),
    })
}

fn sample_doc() -> PagedDocument {
    let mut page = Page::new(
        1,
        PageSize {
            width: Twips(12240),
            height: Twips(15840),
        },
    );
    page.push(text_op(0, 0, "Customer", "PageHeader", true, Some(1)));
    page.push(text_op(2000, 0, "Revenue", "PageHeader", true, Some(2)));
    page.push(text_op(0, 400, "Acme & Co", "Details", false, Some(10)));
    page.push(text_op(2000, 400, "$1,250.50", "Details", false, Some(11)));
    PagedDocument {
        pages: vec![page],
        ..PagedDocument::default()
    }
}

/// Minimal ZIP local-header reader to inflate and inspect every entry in the generated `.xlsx`.
fn read_zip_entries(bytes: &[u8]) -> BTreeMap<String, String> {
    let mut entries = BTreeMap::new();
    let mut pos = 0;
    while pos + 30 <= bytes.len() && &bytes[pos..pos + 4] == b"PK\x03\x04" {
        let comp_size = u32::from_le_bytes(bytes[pos + 18..pos + 22].try_into().unwrap()) as usize;
        let name_len = u16::from_le_bytes(bytes[pos + 26..pos + 28].try_into().unwrap()) as usize;
        let extra_len = u16::from_le_bytes(bytes[pos + 28..pos + 30].try_into().unwrap()) as usize;
        let name = String::from_utf8(bytes[pos + 30..pos + 30 + name_len].to_vec()).unwrap();
        let data_start = pos + 30 + name_len + extra_len;
        let data_end = data_start + comp_size;
        let inflated = decompress_to_vec(&bytes[data_start..data_end]).expect("valid DEFLATE");
        entries.insert(name, String::from_utf8(inflated).expect("valid UTF-8 XML"));
        pos = data_end;
    }
    entries
}

#[test]
fn xlsx_formatted_mode_produces_valid_deterministic_ooxml_zip() {
    let doc = sample_doc();
    let a = XlsxBackend.render(&doc, &XlsxOptions::default());
    let b = XlsxBackend.render(&doc, &XlsxOptions::default());
    assert_eq!(a, b, "XLSX output must be byte-deterministic");
    assert_eq!(&a[0..4], b"PK\x03\x04");

    let entries = read_zip_entries(&a);
    assert_eq!(entries.len(), 6);
    assert!(entries.contains_key("[Content_Types].xml"));
    assert!(entries.contains_key("_rels/.rels"));
    assert!(entries.contains_key("xl/workbook.xml"));
    assert!(entries.contains_key("xl/_rels/workbook.xml.rels"));
    assert!(entries.contains_key("xl/styles.xml"));

    let sheet = &entries["xl/worksheets/sheet1.xml"];
    assert!(sheet.contains(r#"state="frozen""#));
    assert!(sheet.contains(r#"<cols>"#));
    assert!(sheet.contains(r#"<c r="A1" s="1" t="inlineStr"><is><t>Customer</t></is></c>"#));
    assert!(sheet.contains(r#"<c r="A2" t="inlineStr"><is><t>Acme &amp; Co</t></is></c>"#));
    assert!(sheet.contains(r#"<c r="B2"><v>1250.5</v></c>"#));
}

#[test]
fn xlsx_data_only_mode_omits_formatting_and_filters_sections() {
    let doc = sample_doc();
    let bytes = XlsxBackend.render(
        &doc,
        &XlsxOptions {
            sheet_name: "Q4:Sales/Summary".to_string(),
            mode: XlsxMode::DataOnly,
            section_prefixes: Some(vec!["Details".to_string()]),
            ..XlsxOptions::default()
        },
    );
    let entries = read_zip_entries(&bytes);
    assert!(entries["xl/workbook.xml"].contains(r#"name="Q4SalesSummary""#));

    let sheet = &entries["xl/worksheets/sheet1.xml"];
    assert!(!sheet.contains(r#"state="frozen""#));
    assert!(!sheet.contains(r#"<cols>"#));
    assert!(!sheet.contains("Customer"));
    assert!(sheet.contains(r#"<c r="A1" t="inlineStr"><is><t>Acme &amp; Co</t></is></c>"#));
    assert!(sheet.contains(r#"<c r="B1"><v>1250.5</v></c>"#));
}
