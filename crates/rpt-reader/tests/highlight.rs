//! Structural decode test for Highlighting Expert conditions (`HighlightCondition`, `0x00bf`)
//! attached to field objects. Skips cleanly if the corpus fixtures are absent.

use rpt_reader::model::{Color, HighlightOperator, LineStyle, ReportObjectKind};

fn open(name: &str) -> Option<rpt_reader::Rpt> {
    let path = rpt_test_support::fixture(format!("tests/fixtures/reports/benbrahim777/{name}.rpt"));
    rpt_reader::Rpt::open(&path).ok()
}

#[test]
fn decodes_sales_by_customer_highlight_conditions() {
    let Some(rpt) = open("Sales By Customer_grouped") else {
        eprintln!("[skip] benbrahim777/Sales By Customer_grouped.rpt absent");
        return;
    };
    let rules: Vec<_> = rpt
        .report()
        .objects()
        .filter_map(|o| match &o.kind {
            ReportObjectKind::Field(f) if !f.highlights.is_empty() => {
                Some((o.name.as_str(), &f.highlights))
            }
            _ => None,
        })
        .collect();

    assert_eq!(rules.len(), 1, "one summary field carries highlight rules");
    let (_, hl) = rules[0];
    assert_eq!(hl.len(), 2);

    assert_eq!(hl[0].operator, HighlightOperator::LessOrEqual);
    assert_eq!(hl[0].value1, "1000.00");
    assert_eq!(
        hl[0].font_color,
        Some(Color {
            a: 255,
            r: 255,
            g: 0,
            b: 0
        })
    );
    assert_eq!(
        hl[0].background_color,
        Some(Color {
            a: 255,
            r: 192,
            g: 192,
            b: 192
        })
    );
    assert_eq!(hl[0].border_style, LineStyle::NoLine);

    assert_eq!(hl[1].operator, HighlightOperator::GreaterOrEqual);
    assert_eq!(hl[1].value1, "100000.00");
    assert_eq!(
        hl[1].font_color,
        Some(Color {
            a: 255,
            r: 0,
            g: 128,
            b: 0
        })
    );
    assert_eq!(hl[1].background_color, None);
    assert_eq!(hl[1].border_style, LineStyle::NoLine);
}

#[test]
fn decodes_usa_orders_subreport_highlight_condition() {
    let Some(rpt) = open("Top5USAwithSub") else {
        eprintln!("[skip] benbrahim777/Top5USAwithSub.rpt absent");
        return;
    };
    let sub = &rpt.report().subreports[0].report;
    let rules: Vec<_> = sub
        .objects()
        .filter_map(|o| match &o.kind {
            ReportObjectKind::Field(f) if !f.highlights.is_empty() => {
                Some((o.name.as_str(), &f.highlights))
            }
            _ => None,
        })
        .collect();

    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].0, "SumofOrderAmount1");
    assert_eq!(rules[0].1.len(), 1);
    assert_eq!(rules[0].1[0].operator, HighlightOperator::GreaterOrEqual);
    assert_eq!(rules[0].1[0].value1, "100000.00");
    assert_eq!(
        rules[0].1[0].font_color,
        Some(Color {
            a: 255,
            r: 0,
            g: 128,
            b: 0
        })
    );
    assert_eq!(rules[0].1[0].background_color, None);
}
