//! Integration tests for `rpt-render-svg`.

use std::collections::BTreeMap;

use rpt_model::{Color, Rect, Twips};
use rpt_pages::{
    DrawOp, EllipseOp, Fill, FontSpec, HatchPattern, ImageAsset, ImageFit, ImageOp, LineOp,
    LineStyle, ObjectKind, ObjectRef, Page, PageBackend, PageSize, PagedDocument, Point, PolygonOp,
    RectOp, Stroke, TextAlign, TextMetrics, TextRun,
};
use rpt_render_svg::{HtmlBackend, HtmlOptions, SvgBackend, SvgOptions};

fn sample_doc() -> PagedDocument {
    let mut page1 = Page::new(
        1,
        PageSize {
            width: Twips(12240),  // 612 pt (Letter)
            height: Twips(15840), // 792 pt
        },
    );
    page1.origin = Point::new(720, 720); // 36 pt margin

    // Gradient rounded rect with double border
    page1.push(DrawOp::Rect(RectOp {
        bounds: Rect {
            left: Twips(0),
            top: Twips(0),
            width: Twips(4000),
            height: Twips(1200),
        },
        fill: Some(Fill::LinearGradient {
            stops: vec![
                (
                    0.0,
                    Color {
                        a: 255,
                        r: 37,
                        g: 99,
                        b: 235,
                    },
                ),
                (
                    1.0,
                    Color {
                        a: 128,
                        r: 147,
                        g: 197,
                        b: 253,
                    },
                ),
            ],
            angle_deg: 90.0,
        }),
        stroke: Some(Stroke {
            color: Color {
                a: 255,
                r: 15,
                g: 23,
                b: 42,
            },
            width: Twips(20),
            style: LineStyle::Double,
        }),
        corner_radius: Twips(120),
        source: Some(ObjectRef::new("ReportHeader", ObjectKind::Box).named("HeaderBox")),
    }));

    // Hatch-filled ellipse
    page1.push(DrawOp::Ellipse(EllipseOp {
        bounds: Rect {
            left: Twips(4200),
            top: Twips(0),
            width: Twips(800),
            height: Twips(800),
        },
        fill: Some(Fill::Hatch {
            fg: Color {
                a: 255,
                r: 22,
                g: 163,
                b: 74,
            },
            bg: Color {
                a: 255,
                r: 240,
                g: 253,
                b: 244,
            },
            pattern: HatchPattern::DiagonalCross,
        }),
        stroke: Some(Stroke {
            color: Color {
                a: 255,
                r: 21,
                g: 128,
                b: 61,
            },
            width: Twips(20),
            style: LineStyle::Dashed,
        }),
        source: None,
    }));

    // Styled, rotated text with XML special chars and character spacing
    page1.push(DrawOp::Text(TextRun {
        bounds: Rect {
            left: Twips(100),
            top: Twips(200),
            width: Twips(3600),
            height: Twips(400),
        },
        text: "Q4 Revenue <2026> & Margin".to_string(),
        font: FontSpec {
            family: "Liberation Sans".to_string(),
            size_pt: 14.0,
            bold: true,
            italic: true,
            underline: true,
            strikethrough: true,
        },
        color: Color {
            a: 255,
            r: 15,
            g: 23,
            b: 42,
        },
        align: TextAlign::Center,
        rotation: 90.0,
        metrics: Some(TextMetrics {
            advance: Twips(2400),
            ascent: Twips(220),
            line_height: Twips(320),
        }),
        character_spacing: Twips(10),
        source: Some(ObjectRef::new("ReportHeader", ObjectKind::Text).named("Title1")),
    }));

    // Double line + dotted line
    page1.push(DrawOp::Line(LineOp {
        from: Point::new(0, 1400),
        to: Point::new(5000, 1400),
        stroke: Stroke {
            color: Color {
                a: 255,
                r: 51,
                g: 65,
                b: 85,
            },
            width: Twips(20),
            style: LineStyle::Double,
        },
        source: Some(ObjectRef::new("Details", ObjectKind::Line)),
    }));

    // Closed polygon + open polyline
    page1.push(DrawOp::Polygon(PolygonOp {
        points: vec![
            Point::new(0, 1600),
            Point::new(400, 1600),
            Point::new(200, 2000),
        ],
        closed: true,
        fill: Some(Fill::Solid(Color {
            a: 255,
            r: 239,
            g: 68,
            b: 68,
        })),
        stroke: None,
        source: None,
    }));
    page1.push(DrawOp::Polygon(PolygonOp {
        points: vec![
            Point::new(600, 1600),
            Point::new(900, 1800),
            Point::new(1200, 1600),
        ],
        closed: false,
        fill: None,
        stroke: Some(Stroke {
            color: Color {
                a: 255,
                r: 37,
                g: 99,
                b: 235,
            },
            width: Twips(30),
            style: LineStyle::Dotted,
        }),
        source: None,
    }));

    // Embedded image + missing-asset placeholder
    page1.push(DrawOp::Image(ImageOp {
        bounds: Rect {
            left: Twips(0),
            top: Twips(2200),
            width: Twips(1200),
            height: Twips(800),
        },
        image_id: "logo".to_string(),
        fit: ImageFit::Contain,
        source: Some(ObjectRef::new("ReportHeader", ObjectKind::Image).named("Logo")),
    }));
    page1.push(DrawOp::Image(ImageOp {
        bounds: Rect {
            left: Twips(1400),
            top: Twips(2200),
            width: Twips(1200),
            height: Twips(800),
        },
        image_id: "missing".to_string(),
        fit: ImageFit::Fill,
        source: None,
    }));

    let mut page2 = Page::new(
        2,
        PageSize {
            width: Twips(12240),
            height: Twips(15840),
        },
    );
    page2.push(DrawOp::Rect(RectOp {
        bounds: Rect {
            left: Twips(0),
            top: Twips(0),
            width: Twips(1000),
            height: Twips(400),
        },
        fill: Some(Fill::LinearGradient {
            stops: vec![(
                0.0,
                Color {
                    a: 255,
                    r: 0,
                    g: 0,
                    b: 0,
                },
            )],
            angle_deg: 0.0,
        }),
        stroke: None,
        corner_radius: Twips(0),
        source: None,
    }));

    let mut assets = BTreeMap::new();
    assets.insert(
        "logo".to_string(),
        ImageAsset {
            media_type: "image/png".to_string(),
            bytes: vec![0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a],
        },
    );

    PagedDocument {
        pages: vec![page1, page2],
        assets,
        ..PagedDocument::default()
    }
}

#[test]
fn svg_backend_renders_all_draw_ops_and_metadata() {
    let doc = sample_doc();
    let svgs = SvgBackend.render(&doc, &SvgOptions::default());
    assert_eq!(svgs.len(), 2);

    let p1 = &svgs[0];
    assert!(p1.contains(r#"viewBox="0 0 612 792""#));
    assert!(p1.contains(r#"<linearGradient id="p1-lg0""#));
    assert!(p1.contains(r#"<pattern id="p1-hp1""#));
    assert!(p1.contains(r#"data-section="ReportHeader" data-kind="box" data-object="HeaderBox""#));
    assert!(p1.contains(r#"Q4 Revenue &lt;2026&gt; &amp; Margin"#));
    assert!(p1.contains(
        r#"font-weight="bold" font-style="italic" text-decoration="underline line-through""#
    ));
    assert!(p1.contains(r#"transform="rotate(-90 "#));
    assert!(p1.contains(r#"<polygon points="#));
    assert!(p1.contains(r#"<polyline points="#));
    assert!(p1.contains(
        r#"preserveAspectRatio="xMidYMid meet" href="data:image/png;base64,iVBORw0KGgo=""#
    ));
    assert!(p1.contains(r#"stroke-dasharray="3,2""#)); // missing image placeholder

    // Page 2 uses a distinct defs prefix so IDs never collide when embedded together.
    assert!(svgs[1].contains(r#"<linearGradient id="p2-lg0""#));
}

#[test]
fn svg_backend_respects_disabled_metadata_and_background() {
    let doc = sample_doc();
    let opts = SvgOptions {
        include_object_metadata: false,
        white_page_background: false,
        id_prefix: String::new(),
    };
    let svgs = SvgBackend.render(&doc, &opts);
    assert!(!svgs[0].contains("data-section="));
    assert!(!svgs[0].contains(r##"fill="#ffffff""##));
}

#[test]
fn html_backend_renders_multipage_preview_with_print_css() {
    let doc = sample_doc();
    let html = HtmlBackend.render(
        &doc,
        &HtmlOptions {
            title: "Sales & Margin <Q4>".to_string(),
            svg: SvgOptions::default(),
        },
    );
    assert!(html.starts_with("<!DOCTYPE html>"));
    assert!(html.contains("<title>Sales &amp; Margin &lt;Q4&gt;</title>"));
    assert!(html.contains("@media print"));
    assert!(html.contains(r#"<section class="rpt-page" data-page="1">"#));
    assert!(html.contains(r#"<section class="rpt-page" data-page="2">"#));
    assert!(html.contains(r#"id="p1-lg0""#));
    assert!(html.contains(r#"id="p2-lg0""#));
}
