//! Integration tests for `rpt-render-csv`.

use rpt_model::{Color, Rect, Twips};
use rpt_pages::{
    DrawOp, FontSpec, ObjectKind, ObjectRef, Page, PageBackend, PageSize, PagedDocument, TextAlign,
    TextRun,
};
use rpt_render_csv::{
    CsvBackend, CsvOptions, ExtractOptions, ExtractedRow, JsonBackend, JsonOptions,
};

fn text_op(
    left: i32,
    top: i32,
    text: &str,
    section: &str,
    name: &str,
    instance: Option<u32>,
) -> DrawOp {
    let mut src = ObjectRef::new(section, ObjectKind::Field).named(name);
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
        font: FontSpec::default(),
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
    // Page header
    page.push(text_op(0, 0, "Customer", "PageHeader", "Hdr1", Some(1)));
    page.push(text_op(2000, 0, "Amount", "PageHeader", "Hdr2", Some(2)));

    // Row 1: out-of-order columns + wrapped 2-line description sharing instance=10 + comma/quote
    page.push(text_op(2000, 400, "$1,250.00", "Details", "Amt", Some(11)));
    page.push(text_op(
        0,
        400,
        "Acme, \"North\"",
        "Details",
        "Name",
        Some(10),
    ));
    page.push(text_op(0, 620, "Division", "Details", "Name", Some(10)));

    // Row 2: slightly jittered Y (+40 twips within 120 twips tolerance)
    page.push(text_op(0, 1000, "Beta Corp", "Details", "Name", Some(20)));
    page.push(text_op(2000, 1040, "$400.00", "Details", "Amt", Some(21)));

    PagedDocument {
        pages: vec![page],
        ..PagedDocument::default()
    }
}

#[test]
fn csv_backend_stitches_wrapped_instances_and_escapes_rfc4180() {
    let doc = sample_doc();
    let csv = CsvBackend.render(&doc, &CsvOptions::default());
    assert_eq!(
        csv,
        "Customer,Amount\r\n\"Acme, \"\"North\"\" Division\",\"$1,250.00\"\r\nBeta Corp,$400.00\r\n"
    );
}

#[test]
fn csv_backend_supports_tsv_bom_and_section_filter() {
    let doc = sample_doc();
    let opts = CsvOptions {
        include_bom: true,
        extract: ExtractOptions {
            section_prefixes: Some(vec!["Details".to_string()]),
            ..ExtractOptions::default()
        },
        ..CsvOptions::tsv()
    };
    let tsv = CsvBackend.render(&doc, &opts);
    assert_eq!(
        tsv,
        "\u{feff}\"Acme, \"\"North\"\" Division\"\t$1,250.00\nBeta Corp\t$400.00\n"
    );
}

#[test]
fn json_backend_round_trips_structured_rows() {
    let doc = sample_doc();
    let json = JsonBackend.render(
        &doc,
        &JsonOptions {
            pretty: false,
            extract: ExtractOptions {
                section_prefixes: Some(vec!["details".to_string()]),
                ..ExtractOptions::default()
            },
        },
    );
    let rows: Vec<ExtractedRow> = serde_json::from_str(&json).expect("valid JSON");
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].page, 1);
    assert_eq!(rows[0].section.as_deref(), Some("Details"));
    assert_eq!(rows[0].cells[0].text, "Acme, \"North\" Division");
    assert_eq!(rows[0].cells[1].text, "$1,250.00");
    assert_eq!(rows[1].cells[0].text, "Beta Corp");
}
