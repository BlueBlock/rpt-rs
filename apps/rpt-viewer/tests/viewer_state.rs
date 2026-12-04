//! Layer 1 — Cross-platform integration tests for `rpt-viewer` state, CLI binary flags,
//! print-preview state machine (including printer dropdown), PDF export, and real `.rpt` fixture
//! loading.

use rpt_formula::eval::{Date, Time, Value};
use rpt_model::{AreaSectionKind, Color, ParameterValueKind, Rect, Twips};
use rpt_pages::{
    DrawOp, FontSpec, ObjectKind, ObjectRef, Page, PageSize, PagedDocument, Point, SectionInfo,
    TextAlign, TextRun,
};
use rpt_render_winprint::PrinterInfo;
use rpt_viewer::state::{
    coerce_param_value, parse_args, CliAction, PreviewSpread, PrintPageSelection,
    PrintPreviewState, SidebarTab, ViewerState, ZoomMode, MAX_ZOOM_PCT, MIN_ZOOM_PCT,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("apps/")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

fn fixture_path(rel: &str) -> Option<PathBuf> {
    let p = repo_root()
        .join("tests")
        .join("fixtures")
        .join("reports")
        .join(rel);
    p.is_file().then_some(p)
}

fn synthetic_multipage_doc() -> PagedDocument {
    let make_page = |num: u32, section: &str, name: &str, label: &str| {
        let mut p = Page::new(
            num,
            PageSize {
                width: Twips(12_240),
                height: Twips(15_840),
            },
        );
        p.origin = Point::new(720, 720);
        p.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(120),
                top: Twips(120),
                width: Twips(4_000),
                height: Twips(300),
            },
            text: label.to_string(),
            font: FontSpec::default(),
            color: Color::default(),
            align: TextAlign::Left,
            rotation: 0.0,
            metrics: None,
            character_spacing: Twips(0),
            source: Some(ObjectRef::new(section, ObjectKind::Field).named(name)),
        }));
        p
    };
    let mut sections = BTreeMap::new();
    sections.insert(
        "GroupHeader1".into(),
        SectionInfo {
            band: AreaSectionKind::GroupHeader,
            group_level: Some(0),
        },
    );
    sections.insert(
        "Details".into(),
        SectionInfo {
            band: AreaSectionKind::Detail,
            group_level: None,
        },
    );
    PagedDocument {
        pages: vec![
            make_page(1, "GroupHeader1", "Region", "North Region"),
            make_page(2, "Details", "OrderRow", "Order #1001 - Widget"),
            make_page(3, "GroupHeader1", "Region", "South Region"),
            make_page(4, "Details", "OrderRow", "Order #1002 - WIDGET"),
        ],
        sections,
        ..PagedDocument::default()
    }
}

#[test]
fn empty_welcome_state_and_error_paths() {
    let CliAction::Run(args) = parse_args::<[&str; 0], _>([]).unwrap() else {
        panic!("expected Run");
    };
    let mut st = ViewerState::empty(&args);
    assert!(st.source_path.is_none());
    assert_eq!(st.page_count(), 0);
    assert_eq!(st.paper_label(), "");
    assert!(st.window_title().contains("rpt-viewer"));
    assert!(!st.next_page());
    assert!(!st.prev_page());

    // Missing file returns Load error cleanly without panicking.
    let err = st
        .load_file(&std::env::temp_dir().join("does-not-exist-987654.rpt"))
        .unwrap_err();
    assert!(err.to_string().contains("failed to open report"));

    // Invalid (non-OLE) file returns Load error cleanly.
    let bogus = std::env::temp_dir().join(format!("rpt-viewer-bogus-{}.rpt", std::process::id()));
    std::fs::write(&bogus, b"not a valid rpt file").unwrap();
    let err2 = st.load_file(&bogus).unwrap_err();
    let _ = std::fs::remove_file(&bogus);
    assert!(err2.to_string().contains("failed to open report"));
}

#[test]
fn navigation_zoom_search_and_inspector_full_cycle() {
    let CliAction::Run(args) = parse_args(["synthetic.rpt"]).unwrap() else {
        unreachable!()
    };
    let mut st = ViewerState::with_document(
        PathBuf::from("synthetic.rpt"),
        synthetic_multipage_doc(),
        &args,
    );
    assert_eq!(st.page_count(), 4);
    assert_eq!(st.page_index, 0);
    assert_eq!(st.sidebar_tab, SidebarTab::Pages);

    // Page navigation & clamping.
    assert!(!st.prev_page());
    assert!(st.next_page());
    assert_eq!(st.page_index, 1);
    assert!(st.last_page());
    assert_eq!(st.page_index, 3);
    assert!(!st.next_page());
    assert!(st.first_page());
    assert_eq!(st.page_index, 0);
    assert!(st.goto_page(999));
    assert_eq!(st.page_index, 3);
    assert!(st.goto_page(0));
    assert_eq!(st.page_index, 0);

    // Zoom step bounds & modes.
    st.reset_zoom();
    assert_eq!(st.zoom_mode, ZoomMode::Custom(100));
    for _ in 0..20 {
        st.zoom_in();
    }
    assert_eq!(st.zoom_pct, MAX_ZOOM_PCT);
    for _ in 0..20 {
        st.zoom_out();
    }
    assert_eq!(st.zoom_pct, MIN_ZOOM_PCT);
    st.set_fit_width();
    assert_eq!(st.zoom_mode, ZoomMode::FitWidth);
    st.set_fit_page();
    assert_eq!(st.zoom_mode, ZoomMode::FitPage);

    // Outline extraction from GroupHeader sections.
    assert_eq!(st.outline.len(), 2);
    assert_eq!(st.outline[0].label, "North Region");
    assert_eq!(st.outline[1].label, "South Region");
    assert_eq!(st.outline[1].page_index, 2);

    // Case-insensitive search across multiple pages + wraparound.
    assert_eq!(st.search("widget"), 2);
    assert_eq!(st.page_index, 1);
    assert_eq!(st.active_match, Some(0));
    assert!(st.next_match());
    assert_eq!(st.page_index, 3);
    assert_eq!(st.active_match, Some(1));
    assert!(st.next_match()); // wraps back to match 0
    assert_eq!(st.page_index, 1);
    assert_eq!(st.active_match, Some(0));
    assert!(st.prev_match()); // wraps back to match 1
    assert_eq!(st.page_index, 3);

    // Clearing search resets matches cleanly.
    assert_eq!(st.search("   "), 0);
    assert!(st.search_query.is_none());
    assert!(st.matches.is_empty());

    // Hover & click-to-inspect hit-testing.
    st.goto_page(1);
    assert!(st.hover_at(200, 200).is_some());
    let insp = st.inspect_at(200, 200).expect("hits North Region text op");
    assert_eq!(insp.section, "GroupHeader1");
    assert_eq!(insp.object_name, "Region");
    assert!(
        insp.detail.contains("North Region"),
        "detail={}",
        insp.detail
    );
    assert_eq!(st.selected_copy_text(), Some("North Region"));
}

#[test]
fn cli_params_coercion_and_live_parameter_rerender() {
    let CliAction::Run(args) =
        parse_args(["report.rpt", "-p", "Country=Canada", "--param", "Limit=25"]).unwrap()
    else {
        panic!("expected Run");
    };
    assert_eq!(
        args.params,
        vec![
            ("Country".to_string(), "Canada".to_string()),
            ("Limit".to_string(), "25".to_string()),
        ]
    );
    assert!(parse_args(["report.rpt", "-p", "MissingEquals"]).is_err());

    // Typed parameter coercion checks.
    assert_eq!(
        coerce_param_value(ParameterValueKind::NumberParameter, "1,234.5"),
        Value::Number(1234.5)
    );
    assert_eq!(
        coerce_param_value(ParameterValueKind::CurrencyParameter, "42.50"),
        Value::Currency(42.5)
    );
    assert_eq!(
        coerce_param_value(ParameterValueKind::BooleanParameter, "yes"),
        Value::Bool(true)
    );
    assert_eq!(
        coerce_param_value(ParameterValueKind::DateParameter, "2026-04-15"),
        Value::Date(Date::new(2026, 4, 15))
    );
    assert_eq!(
        coerce_param_value(ParameterValueKind::TimeParameter, "14:30:05"),
        Value::Time(Time::new(14, 30, 5))
    );
    assert_eq!(
        coerce_param_value(ParameterValueKind::StringParameter, ""),
        Value::Null
    );

    if let Some(p_rpt) = fixture_path("synthetic/param_kind_discrete.rpt") {
        let CliAction::Run(a) = parse_args::<[&str; 0], _>([]).unwrap() else {
            unreachable!()
        };
        let mut st = ViewerState::empty(&a);
        st.load_file(&p_rpt).expect("loads parameterized report");
        assert!(
            !st.params.is_empty(),
            "expected declared parameters on param_kind_discrete.rpt"
        );
        let gen0 = st.doc_generation;
        st.set_param_value(0, "UpdatedValue");
        assert!(st.params[0].modified);
        assert!(st.apply_parameters());
        assert!(st.doc_generation > gen0);
        assert!(!st.params[0].modified);
        assert!(st.reset_parameters());
    }
}

#[test]
fn print_preview_dropdown_ranges_and_copies_boundaries() {
    let printers: Vec<PrinterInfo> = (0..8)
        .map(|i| PrinterInfo {
            name: format!("Printer #{i}"),
            driver: format!("Driver {i}"),
            port: format!("PORT{i}:"),
            is_default: i == 6,
        })
        .collect();
    let mut pp = PrintPreviewState::with_printers(4, 1, printers, 6);
    assert!(!pp.printer_dropdown_open);
    assert_eq!(pp.selected_printer_name().as_deref(), Some("Printer #6"));
    // Initial scroll ensures index 6 is visible inside the 6-item dropdown window.
    assert!(pp.selected_printer >= pp.printer_scroll);
    assert!(pp.selected_printer < pp.printer_scroll + 6);

    // Toggle dropdown open, select Printer #1, confirm dropdown closes.
    pp.toggle_printer_dropdown();
    assert!(pp.printer_dropdown_open);
    pp.select_printer(1);
    assert!(!pp.printer_dropdown_open);
    assert_eq!(pp.selected_printer_name().as_deref(), Some("Printer #1"));

    // Re-opening dropdown adjusts scroll to keep Printer #1 visible.
    pp.toggle_printer_dropdown();
    assert!(pp.printer_dropdown_open);
    assert!(pp.selected_printer >= pp.printer_scroll);
    assert!(pp.selected_printer < pp.printer_scroll + 6);

    // Custom range steppers clamp properly and preserve from <= to.
    pp.set_selection(PrintPageSelection::Range { from: 2, to: 3 });
    pp.adjust_from(5); // pushes from to 4 and drags to up to 4
    assert_eq!(pp.page_range(), Some(4..=4));
    pp.adjust_to(-10); // pulls to to 1 and drags from down to 1
    assert_eq!(pp.page_range(), Some(1..=1));

    // Copies clamp strictly to 1..=99.
    pp.adjust_copies(-50);
    assert_eq!(pp.copies, 1);
    pp.adjust_copies(500);
    assert_eq!(pp.copies, 99);

    // 2-Up spread navigation over all 4 pages.
    pp.set_selection(PrintPageSelection::All);
    pp.spread = PreviewSpread::TwoUp;
    pp.preview_pos = 0;
    assert!(pp.step_next());
    assert_eq!(pp.preview_pos, 2);
    assert!(!pp.step_next());
    assert!(pp.step_prev());
    assert_eq!(pp.preview_pos, 0);
}

#[test]
fn cli_binary_help_version_and_headless_pdf_export() {
    let exe = env!("CARGO_BIN_EXE_rpt-viewer");

    let help = Command::new(exe).arg("--help").output().unwrap();
    assert!(help.status.success());
    let stdout = String::from_utf8_lossy(&help.stdout);
    assert!(stdout.contains("USAGE:"));
    assert!(stdout.contains("Print Preview"));

    let ver = Command::new(exe).arg("--version").output().unwrap();
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).starts_with("rpt-viewer "));

    if let Some(rpt) = fixture_path("benbrahim777/Canada - Cross Tab.rpt") {
        let out_pdf =
            std::env::temp_dir().join(format!("rpt-viewer-cli-export-{}.pdf", std::process::id()));
        let exp = Command::new(exe)
            .arg(&rpt)
            .arg("--export-pdf")
            .arg(&out_pdf)
            .output()
            .unwrap();
        assert!(
            exp.status.success(),
            "export failed: {}",
            String::from_utf8_lossy(&exp.stderr)
        );
        let bytes = std::fs::read(&out_pdf).unwrap();
        let _ = std::fs::remove_file(&out_pdf);
        assert!(bytes.starts_with(b"%PDF-"));
        assert!(bytes.len() > 1000);
    }
}

#[test]
fn real_fixtures_outline_search_and_inspect_smoke() {
    let CliAction::Run(args) = parse_args::<[&str; 0], _>([]).unwrap() else {
        unreachable!()
    };

    if let Some(grouped) = fixture_path("benbrahim777/China Orders, Grouped with dsct.rpt") {
        let mut st = ViewerState::empty(&args);
        st.load_file(&grouped).expect("loads grouped report");
        assert!(st.page_count() >= 1);
        assert!(
            st.outline.len() >= 5,
            "expected >=5 province groups, got {:?}",
            st.outline
        );
        assert!(st.search("Guangdong") >= 1);
        assert!(st.search("Shanghai") >= 1);
    }

    if let Some(crosstab) = fixture_path("benbrahim777/Canada - Cross Tab.rpt") {
        let mut st = ViewerState::empty(&args);
        st.load_file(&crosstab).expect("loads crosstab report");
        assert_eq!(st.page_count(), 2);
        assert!(st.search("Competition") >= 1);
        assert_eq!(st.page_index, 0);
        assert!(st.search("Saddles") >= 1);
        assert_eq!(st.page_index, 1);
    }
}
