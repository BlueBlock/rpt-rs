use super::*;

/// A cross-tab pivots the detail rows into a grid: region (rows) × quarter (cols), Sum(amt) cells,
/// rendered as native draw-ops.
#[test]
fn crosstab_renders_a_grid_from_data() {
    use rpt_pages::{DrawOp, ObjectKind};

    let saved = saved_data(
        &[
            ("t.region", FieldValueType::String),
            ("t.quarter", FieldValueType::String),
            ("t.amt", FieldValueType::Number),
        ],
        &[
            &["East", "Q1", "10"],
            &["West", "Q1", "20"],
            &["East", "Q2", "30"],
            &["West", "Q2", "40"],
        ],
    );
    let mut report = Report::default();
    report.data_definition.field_definitions = vec![crosstab_measure_def()];
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![
        area(
            AreaSectionKind::ReportHeader,
            vec![section(
                AreaSectionKind::ReportHeader,
                "RH",
                4200,
                vec![crosstab_object("CT1")],
            )],
        ),
        area(
            AreaSectionKind::Detail,
            vec![section(
                AreaSectionKind::Detail,
                "D",
                200,
                vec![text_object("row", "x", 0)],
            )],
        ),
    ];
    let src = SavedDataSource::new(&saved);
    let ds = build_dataset(&src, &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    // Collect the cross-tab-sourced draw-ops and their text.
    let texts: Vec<String> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t)
                if t.source
                    .as_ref()
                    .is_some_and(|s| s.kind == ObjectKind::CrossTab) =>
            {
                Some(t.text.clone())
            }
            _ => None,
        })
        .collect();
    // Headers (East/West rows, Q1/Q2 cols) + the four cell sums (2-decimal formatted) must be present.
    for expected in [
        "East", "West", "Q1", "Q2", "10.00", "20.00", "30.00", "40.00",
    ] {
        assert!(
            texts.iter().any(|t| t == expected),
            "cross-tab grid missing {expected:?}: {texts:?}"
        );
    }
}

/// A cross-tab's decomposed cell objects (the decoder surfaces them flat in the section, inside the
/// cross-tab box) must not be drawn on top of the native grid; a real object outside the box still is.
#[test]
fn crosstab_decomposed_cell_objects_are_not_double_drawn() {
    let ct = crosstab_object("CT1"); // box: left 100, top 0, 8000 × 4000
    let inside = text_object("", "INSIDE_CELL", 500); // top-left (100, 500): within the cross-tab box
    let mut outside = text_object("Title", "OUTSIDE_TITLE", 0);
    outside.bounds.top = Twips(4500); // below the cross-tab box bottom (4000)

    let saved = saved_data(
        &[
            ("t.region", FieldValueType::String),
            ("t.quarter", FieldValueType::String),
            ("t.amt", FieldValueType::Number),
        ],
        &[&["East", "Q1", "10"]],
    );
    let mut report = Report::default();
    report.data_definition.field_definitions = vec![crosstab_measure_def()];
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(
        AreaSectionKind::ReportHeader,
        vec![section(
            AreaSectionKind::ReportHeader,
            "RH",
            5000,
            vec![ct, inside, outside],
        )],
    )];
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let texts: Vec<&str> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        !texts.contains(&"INSIDE_CELL"),
        "a cell object inside the cross-tab box must be suppressed (drawn by the grid): {texts:?}"
    );
    assert!(
        texts.contains(&"OUTSIDE_TITLE"),
        "an object outside the cross-tab box must still render: {texts:?}"
    );
}

/// A cross-tab with Crystal's decomposed template children sizes cells from the template, honours
/// right/bottom grand-total placement, formats Currency measures, grows vertically, splits wide
/// columns onto horizontal overflow pages (honouring `repeat_row_labels`), and splits tall rows
/// across vertical pages with repeated column headers.
#[test]
fn crosstab_template_sizes_cells_and_paginates_horizontally_and_vertically() {
    use rpt_model::{
        CrossTabDimension, CrossTabObject, CurrencySymbolFormat, FieldFormat, FieldObject,
        FieldRefKind, Font, FontColor, TextObject,
    };

    // Build a 3x3 cross-tab template at (0, 0), margin=100:
    //   row_label_w = 1000 + 200 = 1200, data_col_w = 1000 + 200 = 1200, total_col_w = 1000 + 200 = 1200
    //   Total column on RIGHT (left=2500 > data_col_left=1300)
    //   Total row at BOTTOM (top=900 > data_row_top=500)
    //   row heights = 200 + 200 = 400 each.
    let mut ct = CrossTabObject::default();
    ct.options.show_grid = true;
    ct.options.show_cell_margins = true;
    ct.rows = vec![CrossTabDimension {
        field_ref: "t.region".into(),
        ..Default::default()
    }];
    ct.columns = vec![CrossTabDimension {
        field_ref: "t.cat".into(),
        ..Default::default()
    }];
    let mut ct_obj = ReportObject::default();
    ct_obj.name = "CT1".into();
    ct_obj.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(3600),
        height: Twips(1200),
    };
    ct_obj.kind = ReportObjectKind::CrossTab(ct);

    let make_field = |l, t, w, h, ref_kind, vt, fmt: Option<FieldFormat>| {
        let mut o = ReportObject::default();
        o.bounds = Rect {
            left: Twips(l),
            top: Twips(t),
            width: Twips(w),
            height: Twips(h),
        };
        o.kind = ReportObjectKind::Field(Box::new(FieldObject {
            ref_kind,
            value_type: vt,
            font_color: FontColor {
                font: Font {
                    name: "Arial".into(),
                    size_pt: 10.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            format: fmt,
            ..Default::default()
        }));
        o
    };
    let make_text = |l, t, w, h| {
        let mut o = ReportObject::default();
        o.bounds = Rect {
            left: Twips(l),
            top: Twips(t),
            width: Twips(w),
            height: Twips(h),
        };
        o.kind = ReportObjectKind::Text(TextObject::default());
        o
    };

    let mut cur_fmt = FieldFormat::default();
    cur_fmt.common.use_system_defaults = false;
    cur_fmt.currency_numeric.currency_symbol = CurrencySymbolFormat::FloatingSymbol;
    cur_fmt.currency_numeric.currency_symbol_text = "$".into();
    cur_fmt.currency_numeric.decimal_places = 2;

    let col_hdr = make_field(
        1300,
        100,
        1000,
        200,
        FieldRefKind::GroupName,
        FieldValueType::Unknown,
        None,
    );
    let gt_col_hdr = make_text(2500, 100, 1000, 200);
    let row_hdr = make_field(
        100,
        500,
        1000,
        200,
        FieldRefKind::GroupName,
        FieldValueType::Unknown,
        None,
    );
    let gt_row_hdr = make_text(100, 900, 1000, 200);
    let data_cell = make_field(
        1300,
        500,
        1000,
        200,
        FieldRefKind::Summary,
        FieldValueType::Currency,
        Some(cur_fmt),
    );

    // Narrow page (width=3800 → fits col0 [1200] + 2 data cols [2400] = 3600; 3rd col + Total spill to p2).
    let mut report = Report::default();
    report.data_definition.field_definitions = vec![crosstab_measure_def()];
    report.print_options.content_width = Twips(3800);
    report.print_options.content_height = Twips(4000);
    report.report_definition.areas = vec![area(
        AreaSectionKind::ReportHeader,
        vec![section(
            AreaSectionKind::ReportHeader,
            "RH",
            1200,
            vec![ct_obj, col_hdr, gt_col_hdr, row_hdr, gt_row_hdr, data_cell],
        )],
    )];

    // Unsorted inputs confirm ascending sort on both axes.
    let saved = saved_data(
        &[
            ("t.region", FieldValueType::String),
            ("t.cat", FieldValueType::String),
            ("t.amt", FieldValueType::Number),
        ],
        &[
            &["West", "C3", "30"],
            &["East", "C1", "10"],
            &["East", "C2", "20"],
        ],
    );
    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    assert_eq!(
        doc.pages.len(),
        2,
        "wide crosstab spills onto 1 horizontal overflow page"
    );
    let page_texts = |pg: &rpt_pages::Page| -> Vec<String> {
        pg.ops
            .iter()
            .filter_map(|op| match op {
                DrawOp::Text(t) => Some(t.text.clone()),
                _ => None,
            })
            .collect()
    };
    let p1 = page_texts(&doc.pages[0]);
    let p2 = page_texts(&doc.pages[1]);
    // Page 1 carries row labels (ascending: East, West, Total) + C1, C2 formatted as Currency,
    // with left-aligned unshaded headers and an open top-left corner cell (top line starts at
    // x=1200, left line starts at y=400).
    assert!(p1.contains(&"C1".to_string()) && p1.contains(&"C2".to_string()));
    assert!(
        !p1.contains(&"C3".to_string()),
        "C3 should spill to p2: {p1:?}"
    );
    assert!(
        p1.contains(&"$10.00".to_string()),
        "Currency format applied: {p1:?}"
    );
    assert!(
        doc.pages[0]
            .ops
            .iter()
            .all(|op| !matches!(op, DrawOp::Rect(_))),
        "unstyled template headers draw no default grey fills"
    );
    assert!(
        doc.pages[0].ops.iter().any(|op| matches!(
            op,
            DrawOp::Line(l) if l.from.x.0 == 1200 && l.from.y.0 == 0 && l.to.y.0 == 0
        )),
        "top border starts past open (0, 0) corner"
    );
    assert!(
        doc.pages[0].ops.iter().any(|op| matches!(
            op,
            DrawOp::Line(l) if l.from.x.0 == 0 && l.from.y.0 == 400 && l.to.x.0 == 0
        )),
        "left border starts below open (0, 0) corner"
    );
    assert!(
        doc.pages[0].ops.iter().any(|op| matches!(
            op,
            DrawOp::Text(t) if t.text == "C1" && t.align == rpt_pages::TextAlign::Left
        )),
        "column header defaults to left alignment"
    );
    // Page 2 carries C3 + right-side Total, without repeating row labels (`repeat_row_labels=false`).
    assert!(p2.contains(&"C3".to_string()) && p2.contains(&"Total".to_string()));
    assert!(
        !p2.contains(&"East".to_string()),
        "row labels omitted on overflow: {p2:?}"
    );
    assert!(
        p2.contains(&"$60.00".to_string()),
        "grand total on right/bottom: {p2:?}"
    );

    // Enabling `repeat_row_labels` repeats East/West on the horizontal overflow page.
    if let ReportObjectKind::CrossTab(ref mut ct) =
        report.report_definition.areas[0].sections[0].objects[0].kind
    {
        ct.options.repeat_row_labels = true;
    }
    let doc_rep = layout(&report, &ds, &formulas);
    let p2_rep = page_texts(&doc_rep.pages[1]);
    assert!(
        p2_rep.contains(&"East".to_string()) && p2_rep.contains(&"West".to_string()),
        "repeat_row_labels repeats row labels on overflow: {p2_rep:?}"
    );

    // Short page height (900 twips → header 400 + 1 row 400 = 800 fits per vertical page) splits
    // the 4 logical rows (hdr + East + West + Total) across 3 vertical pages (each with 2
    // horizontal strips → 6 physical pages total), repeating column headers on each vertical page.
    report.print_options.content_height = Twips(900);
    let doc_v = layout(&report, &ds, &formulas);
    assert_eq!(
        doc_v.pages.len(),
        6,
        "3 vertical pages × 2 horizontal strips"
    );
    let v2 = page_texts(&doc_v.pages[2]);
    assert!(
        v2.contains(&"C1".to_string()) && v2.contains(&"West".to_string()),
        "vertical continuation repeats column header and continues with West: {v2:?}"
    );

    // An overlong 1-line row label is clipped to the cell's inner width rather than bleeding into
    // the adjacent numeric column.
    report.print_options.content_height = Twips(4000);
    let long_saved = saved_data(
        &[
            ("t.region", FieldValueType::String),
            ("t.cat", FieldValueType::String),
            ("t.amt", FieldValueType::Number),
        ],
        &[&["Pedal Pusher Bikes Incorporated Unlimited", "C1", "10"]],
    );
    let long_ds = build_dataset(&SavedDataSource::new(&long_saved), &report.data_definition);
    let long_doc = layout(&report, &long_ds, &formulas);
    let long_texts = page_texts(&long_doc.pages[0]);
    let clipped = long_texts
        .iter()
        .find(|t| t.starts_with("Pedal"))
        .expect("clipped row label emitted");
    assert!(
        clipped.len() < "Pedal Pusher Bikes Incorporated Unlimited".len(),
        "overlong 1-line label should clip to cell width, got {clipped:?}"
    );
}

/// Multi-level nested row × column cross-tab renders deduplicated outer headers, intermediate
/// subtotals, and stacked `% of Sum` percentage measures cleanly in both fixed-box and
/// template-sized paginated modes.
#[test]
fn crosstab_multilevel_axes_render_nested_headers_subtotals_and_percent_measure() {
    use rpt_model::{
        CrossTabDimension, CrossTabObject, FieldDef, FieldKindData, FieldObject, FieldRefKind,
        Font, FontColor, SummaryField, SummaryOperation, TextObject,
    };

    let saved = saved_data(
        &[
            ("t.region", FieldValueType::String),
            ("t.city", FieldValueType::String),
            ("t.year", FieldValueType::String),
            ("t.quarter", FieldValueType::String),
            ("t.amt", FieldValueType::Number),
        ],
        &[
            &["East", "Boston", "2024", "Q1", "10"],
            &["East", "New York", "2024", "Q2", "30"],
            &["West", "Seattle", "2025", "Q1", "60"],
        ],
    );

    let mut ct = CrossTabObject::default();
    ct.options.show_grid = true;
    ct.rows = vec![
        CrossTabDimension::default(),
        CrossTabDimension {
            field_ref: "t.region".into(),
            ..Default::default()
        },
        CrossTabDimension {
            field_ref: "t.city".into(),
            ..Default::default()
        },
    ];
    ct.columns = vec![
        CrossTabDimension::default(),
        CrossTabDimension {
            field_ref: "t.year".into(),
            ..Default::default()
        },
        CrossTabDimension {
            field_ref: "t.quarter".into(),
            ..Default::default()
        },
    ];

    let mut ct_obj = ReportObject::default();
    ct_obj.name = "CT_MULTI".into();
    ct_obj.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(10000),
        height: Twips(4000),
    };
    ct_obj.kind = ReportObjectKind::CrossTab(ct);

    let pct_measure = FieldDef {
        name: "Pct of Sum".into(),
        kind: FieldKindData::Summary(SummaryField {
            operation: SummaryOperation::Sum,
            summarized_field: "t.amt".into(),
            is_percentage_summary: true,
            ..Default::default()
        }),
        ..Default::default()
    };

    let mut report = Report::default();
    report.data_definition.field_definitions = vec![crosstab_measure_def(), pct_measure];
    report.print_options.content_width = Twips(12240);
    report.print_options.content_height = Twips(15840);
    report.report_definition.areas = vec![area(
        AreaSectionKind::ReportHeader,
        vec![section(
            AreaSectionKind::ReportHeader,
            "RH",
            4200,
            vec![ct_obj.clone()],
        )],
    )];

    let ds = build_dataset(&SavedDataSource::new(&saved), &report.data_definition);
    let formulas = rpt_data::compile_formulas(&report.data_definition);
    let doc = layout(&report, &ds, &formulas);

    let texts: Vec<String> = doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect();

    // Outer labels appear once per contiguous group (not repeated on inner rows/columns).
    assert_eq!(texts.iter().filter(|t| t.as_str() == "East").count(), 1);
    assert_eq!(texts.iter().filter(|t| t.as_str() == "West").count(), 1);
    assert_eq!(texts.iter().filter(|t| t.as_str() == "2024").count(), 1);
    assert_eq!(texts.iter().filter(|t| t.as_str() == "2025").count(), 1);
    // Inner labels, intermediate subtotals (East/2024 = 40.00 / 40.00%), and grand total (100.00 / 100.00%).
    for expected in [
        "Boston", "New York", "Seattle", "Q1", "Q2", "10.00", "10.00%", "30.00", "30.00%", "40.00",
        "40.00%", "60.00", "60.00%", "100.00", "100.00%",
    ] {
        assert!(
            texts.iter().any(|t| t == expected),
            "multi-level cross-tab missing {expected:?}: {texts:?}"
        );
    }

    // Also exercise the template-sized CrossTabPlan path with horizontal + vertical pagination.
    let make_field = |l, t, w, h, ref_kind| {
        let mut o = ReportObject::default();
        o.bounds = Rect {
            left: Twips(l),
            top: Twips(t),
            width: Twips(w),
            height: Twips(h),
        };
        o.kind = ReportObjectKind::Field(Box::new(FieldObject {
            ref_kind,
            value_type: FieldValueType::Unknown,
            font_color: FontColor {
                font: Font {
                    name: "Arial".into(),
                    size_pt: 9.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        }));
        o
    };
    let make_text = |l, t, w, h| {
        let mut o = ReportObject::default();
        o.bounds = Rect {
            left: Twips(l),
            top: Twips(t),
            width: Twips(w),
            height: Twips(h),
        };
        o.kind = ReportObjectKind::Text(TextObject::default());
        o
    };
    let mut tpl_ct = ct_obj;
    tpl_ct.bounds = Rect {
        left: Twips(0),
        top: Twips(0),
        width: Twips(4800),
        height: Twips(1600),
    };
    if let ReportObjectKind::CrossTab(ref mut c) = tpl_ct.kind {
        c.options.repeat_row_labels = true;
    }
    let col_hdr_outer = make_field(2400, 0, 1200, 300, FieldRefKind::GroupName);
    let col_hdr_inner = make_field(2400, 300, 1200, 300, FieldRefKind::GroupName);
    let gt_col_hdr = make_text(3600, 0, 1200, 300);
    let row_hdr_outer = make_field(0, 600, 1200, 400, FieldRefKind::GroupName);
    let row_hdr_inner = make_field(1200, 600, 1200, 400, FieldRefKind::GroupName);
    let gt_row_hdr = make_text(0, 1000, 1200, 400);

    report.print_options.content_width = Twips(4800);
    report.print_options.content_height = Twips(1600);
    report.report_definition.areas = vec![area(
        AreaSectionKind::ReportHeader,
        vec![section(
            AreaSectionKind::ReportHeader,
            "RH",
            1600,
            vec![
                tpl_ct,
                col_hdr_outer,
                col_hdr_inner,
                gt_col_hdr,
                row_hdr_outer,
                row_hdr_inner,
                gt_row_hdr,
            ],
        )],
    )];
    let tpl_doc = layout(&report, &ds, &formulas);
    assert!(
        tpl_doc.pages.len() >= 2,
        "template-sized multi-level cross-tab should paginate across multiple pages, got {}",
        tpl_doc.pages.len()
    );
    let all_tpl_texts: Vec<String> = tpl_doc
        .pages
        .iter()
        .flat_map(|p| &p.ops)
        .filter_map(|op| match op {
            DrawOp::Text(t) => Some(t.text.clone()),
            _ => None,
        })
        .collect();
    for expected in ["East", "Boston", "2024", "Q1", "40.00%", "100.00%"] {
        assert!(
            all_tpl_texts.iter().any(|t| t == expected),
            "paginated multi-level cross-tab missing {expected:?}: {all_tpl_texts:?}"
        );
    }
}
