//! Per-page SVG renderer implementing [`PageBackend`].

use std::collections::BTreeMap;
use std::fmt::Write as _;

use rpt_model::{Color, Twips};
use rpt_pages::{
    DrawOp, EllipseOp, Fill, HatchPattern, ImageAsset, ImageFit, ImageOp, LineOp, LineStyle,
    ObjectKind, ObjectRef, Page, PageBackend, PagedDocument, PolygonOp, RectOp, Stroke, TextAlign,
    TextRun, TWIPS_PER_PT,
};

/// Options controlling SVG output from [`SvgBackend`], [`render_document_svg`], and
/// [`render_page_svg`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SvgOptions {
    /// Emit `data-section`, `data-object`, and `data-kind` attributes on SVG elements from each
    /// op's [`ObjectRef`] for browser hit-testing and inspection. Default: `true`.
    pub include_object_metadata: bool,
    /// Paint a solid white background `<rect>` covering the full paper box. Default: `true`.
    pub white_page_background: bool,
    /// Prefix for generated `<defs>` ids (`linearGradient` / `pattern`), useful when embedding
    /// multiple pages into a single HTML document so ids never collide. Default: `""`.
    pub id_prefix: String,
}

impl Default for SvgOptions {
    fn default() -> Self {
        Self {
            include_object_metadata: true,
            white_page_background: true,
            id_prefix: String::new(),
        }
    }
}

/// [`PageBackend`] that renders each page of a [`PagedDocument`] as a standalone `<svg>` document.
#[derive(Debug, Default, Clone, Copy)]
pub struct SvgBackend;

impl PageBackend for SvgBackend {
    type Output = Vec<String>;
    type Options = SvgOptions;

    fn render(&self, doc: &PagedDocument, opts: &Self::Options) -> Self::Output {
        render_document_svg(doc, opts)
    }
}

/// Render every page in `doc` to a standalone SVG string.
pub fn render_document_svg(doc: &PagedDocument, opts: &SvgOptions) -> Vec<String> {
    doc.pages
        .iter()
        .map(|page| {
            let mut page_opts = opts.clone();
            if page_opts.id_prefix.is_empty() {
                page_opts.id_prefix = format!("p{}-", page.number);
            }
            render_page_svg(page, &doc.assets, &page_opts)
        })
        .collect()
}

/// Render a single [`Page`] (with out-of-band `assets` for [`ImageOp`]s) to an SVG string.
pub fn render_page_svg(
    page: &Page,
    assets: &BTreeMap<String, ImageAsset>,
    opts: &SvgOptions,
) -> String {
    let w_pt = twips_to_pt(page.size.width);
    let h_pt = twips_to_pt(page.size.height);
    let ox_pt = twips_to_pt(page.origin.x);
    let oy_pt = twips_to_pt(page.origin.y);

    let mut defs = String::new();
    let mut body = String::new();
    let mut def_counter: usize = 0;

    for op in &page.ops {
        emit_op(
            op,
            ox_pt,
            oy_pt,
            assets,
            opts,
            &mut defs,
            &mut body,
            &mut def_counter,
        );
    }

    let mut svg = String::with_capacity(defs.len() + body.len() + 256);
    let _ = writeln!(
        svg,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}pt" height="{h}pt" viewBox="0 0 {w} {h}" data-page="{num}">"#,
        w = fmt_num(w_pt),
        h = fmt_num(h_pt),
        num = page.number,
    );
    if !defs.is_empty() {
        svg.push_str("<defs>\n");
        svg.push_str(&defs);
        svg.push_str("</defs>\n");
    }
    if opts.white_page_background {
        let _ = writeln!(
            svg,
            r##"<rect x="0" y="0" width="{w}" height="{h}" fill="#ffffff"/>"##,
            w = fmt_num(w_pt),
            h = fmt_num(h_pt),
        );
    }
    svg.push_str(&body);
    svg.push_str("</svg>\n");
    svg
}

#[allow(clippy::too_many_arguments)]
fn emit_op(
    op: &DrawOp,
    ox: f64,
    oy: f64,
    assets: &BTreeMap<String, ImageAsset>,
    opts: &SvgOptions,
    defs: &mut String,
    body: &mut String,
    def_counter: &mut usize,
) {
    match op {
        DrawOp::Rect(r) => emit_rect(r, ox, oy, opts, defs, body, def_counter),
        DrawOp::Ellipse(e) => emit_ellipse(e, ox, oy, opts, defs, body, def_counter),
        DrawOp::Line(l) => emit_line(l, ox, oy, opts, body),
        DrawOp::Polygon(p) => emit_polygon(p, ox, oy, opts, defs, body, def_counter),
        DrawOp::Text(t) => emit_text(t, ox, oy, opts, body),
        DrawOp::Image(img) => emit_image(img, ox, oy, assets, opts, body),
    }
}

fn emit_rect(
    r: &RectOp,
    ox: f64,
    oy: f64,
    opts: &SvgOptions,
    defs: &mut String,
    body: &mut String,
    def_counter: &mut usize,
) {
    let x = ox + twips_to_pt(r.bounds.left);
    let y = oy + twips_to_pt(r.bounds.top);
    let w = twips_to_pt(r.bounds.width).max(0.0);
    let h = twips_to_pt(r.bounds.height).max(0.0);
    let rx = twips_to_pt(r.corner_radius).max(0.0);

    let fill_attr = resolve_fill(r.fill.as_ref(), &opts.id_prefix, defs, def_counter);
    let stroke_attr = resolve_stroke(r.stroke.as_ref());
    let meta = format_meta(r.source.as_ref(), opts.include_object_metadata);

    let _ = write!(
        body,
        r#"<rect x="{x}" y="{y}" width="{w}" height="{h}""#,
        x = fmt_num(x),
        y = fmt_num(y),
        w = fmt_num(w),
        h = fmt_num(h),
    );
    if rx > 0.0 {
        let _ = write!(body, r#" rx="{rx}" ry="{rx}""#, rx = fmt_num(rx));
    }
    let _ = writeln!(body, "{fill_attr}{stroke_attr}{meta}/>");

    if let Some(stroke) = r.stroke {
        if stroke.style == LineStyle::Double && w > 2.0 && h > 2.0 {
            let inset = (twips_to_pt(stroke.width).max(0.5)) * 1.5;
            if w > inset * 2.0 && h > inset * 2.0 {
                let inner_stroke = resolve_stroke(Some(&Stroke {
                    style: LineStyle::Single,
                    ..stroke
                }));
                let _ = writeln!(
                    body,
                    r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="none"{inner_stroke}/>"#,
                    x = fmt_num(x + inset),
                    y = fmt_num(y + inset),
                    w = fmt_num(w - inset * 2.0),
                    h = fmt_num(h - inset * 2.0),
                );
            }
        }
    }
}

fn emit_ellipse(
    e: &EllipseOp,
    ox: f64,
    oy: f64,
    opts: &SvgOptions,
    defs: &mut String,
    body: &mut String,
    def_counter: &mut usize,
) {
    let w = twips_to_pt(e.bounds.width).max(0.0);
    let h = twips_to_pt(e.bounds.height).max(0.0);
    let cx = ox + twips_to_pt(e.bounds.left) + w / 2.0;
    let cy = oy + twips_to_pt(e.bounds.top) + h / 2.0;

    let fill_attr = resolve_fill(e.fill.as_ref(), &opts.id_prefix, defs, def_counter);
    let stroke_attr = resolve_stroke(e.stroke.as_ref());
    let meta = format_meta(e.source.as_ref(), opts.include_object_metadata);

    let _ = writeln!(
        body,
        r#"<ellipse cx="{cx}" cy="{cy}" rx="{rx}" ry="{ry}"{fill_attr}{stroke_attr}{meta}/>"#,
        cx = fmt_num(cx),
        cy = fmt_num(cy),
        rx = fmt_num(w / 2.0),
        ry = fmt_num(h / 2.0),
    );
}

fn emit_line(l: &LineOp, ox: f64, oy: f64, opts: &SvgOptions, body: &mut String) {
    let x1 = ox + twips_to_pt(l.from.x);
    let y1 = oy + twips_to_pt(l.from.y);
    let x2 = ox + twips_to_pt(l.to.x);
    let y2 = oy + twips_to_pt(l.to.y);
    let stroke_attr = resolve_stroke(Some(&l.stroke));
    let meta = format_meta(l.source.as_ref(), opts.include_object_metadata);

    if l.stroke.style == LineStyle::Double {
        let dx = x2 - x1;
        let dy = y2 - y1;
        let len = (dx * dx + dy * dy).sqrt().max(1e-6);
        let offset = twips_to_pt(l.stroke.width).max(0.5);
        let nx = -dy / len * offset;
        let ny = dx / len * offset;
        let single = resolve_stroke(Some(&Stroke {
            style: LineStyle::Single,
            ..l.stroke
        }));
        let _ = writeln!(
            body,
            r#"<g{meta}><line x1="{x1a}" y1="{y1a}" x2="{x2a}" y2="{y2a}"{single}/><line x1="{x1b}" y1="{y1b}" x2="{x2b}" y2="{y2b}"{single}/></g>"#,
            x1a = fmt_num(x1 + nx),
            y1a = fmt_num(y1 + ny),
            x2a = fmt_num(x2 + nx),
            y2a = fmt_num(y2 + ny),
            x1b = fmt_num(x1 - nx),
            y1b = fmt_num(y1 - ny),
            x2b = fmt_num(x2 - nx),
            y2b = fmt_num(y2 - ny),
        );
    } else {
        let _ = writeln!(
            body,
            r#"<line x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}"{stroke_attr}{meta}/>"#,
            x1 = fmt_num(x1),
            y1 = fmt_num(y1),
            x2 = fmt_num(x2),
            y2 = fmt_num(y2),
        );
    }
}

fn emit_polygon(
    p: &PolygonOp,
    ox: f64,
    oy: f64,
    opts: &SvgOptions,
    defs: &mut String,
    body: &mut String,
    def_counter: &mut usize,
) {
    if p.points.is_empty() {
        return;
    }
    let mut pts = String::new();
    for (i, pt) in p.points.iter().enumerate() {
        if i > 0 {
            pts.push(' ');
        }
        let _ = write!(
            pts,
            "{},{}",
            fmt_num(ox + twips_to_pt(pt.x)),
            fmt_num(oy + twips_to_pt(pt.y))
        );
    }
    let fill_attr = if p.closed {
        resolve_fill(p.fill.as_ref(), &opts.id_prefix, defs, def_counter)
    } else {
        r#" fill="none""#.to_string()
    };
    let stroke_attr = resolve_stroke(p.stroke.as_ref());
    let meta = format_meta(p.source.as_ref(), opts.include_object_metadata);
    let tag = if p.closed { "polygon" } else { "polyline" };
    let _ = writeln!(
        body,
        r#"<{tag} points="{pts}"{fill_attr}{stroke_attr}{meta}/>"#
    );
}

fn emit_text(t: &TextRun, ox: f64, oy: f64, opts: &SvgOptions, body: &mut String) {
    let left = ox + twips_to_pt(t.bounds.left);
    let top = oy + twips_to_pt(t.bounds.top);
    let width = twips_to_pt(t.bounds.width).max(0.0);

    let ascent = t
        .metrics
        .map(|m| twips_to_pt(m.ascent))
        .unwrap_or_else(|| f64::from(t.font.size_pt) * 0.85);
    let baseline_y = top + ascent;

    let (x, anchor) = match t.align {
        TextAlign::Left | TextAlign::Justified => (left, "start"),
        TextAlign::Center => (left + width / 2.0, "middle"),
        TextAlign::Right => (left + width, "end"),
    };

    let meta = format_meta(t.source.as_ref(), opts.include_object_metadata);
    let _ = write!(
        body,
        r#"<text x="{x}" y="{y}" font-family="{fam}" font-size="{sz}" fill="{col}""#,
        x = fmt_num(x),
        y = fmt_num(baseline_y),
        fam = escape_xml_attr(&t.font.family),
        sz = fmt_num(f64::from(t.font.size_pt)),
        col = hex_color(t.color),
    );
    if t.color.a < 255 {
        let _ = write!(
            body,
            r#" fill-opacity="{}""#,
            fmt_num(f64::from(t.color.a) / 255.0)
        );
    }
    if anchor != "start" {
        let _ = write!(body, r#" text-anchor="{anchor}""#);
    }
    if t.font.bold {
        body.push_str(r#" font-weight="bold""#);
    }
    if t.font.italic {
        body.push_str(r#" font-style="italic""#);
    }
    match (t.font.underline, t.font.strikethrough) {
        (true, true) => body.push_str(r#" text-decoration="underline line-through""#),
        (true, false) => body.push_str(r#" text-decoration="underline""#),
        (false, true) => body.push_str(r#" text-decoration="line-through""#),
        (false, false) => {}
    }
    if t.character_spacing.0 != 0 {
        let _ = write!(
            body,
            r#" letter-spacing="{}""#,
            fmt_num(twips_to_pt(t.character_spacing))
        );
    }
    if t.align == TextAlign::Justified && width > 0.0 && t.text.contains(' ') {
        let _ = write!(
            body,
            r#" textLength="{}" lengthAdjust="spacing""#,
            fmt_num(width)
        );
    }
    if t.rotation.abs() > f32::EPSILON {
        // Page IR rotation is counter-clockwise; SVG rotate() is clockwise.
        let _ = write!(
            body,
            r#" transform="rotate({deg} {rx} {ry})""#,
            deg = fmt_num(-f64::from(t.rotation)),
            rx = fmt_num(left),
            ry = fmt_num(top),
        );
    }
    let _ = writeln!(
        body,
        r#"{meta} xml:space="preserve">{}</text>"#,
        escape_xml_text(&t.text)
    );
}

fn emit_image(
    img: &ImageOp,
    ox: f64,
    oy: f64,
    assets: &BTreeMap<String, ImageAsset>,
    opts: &SvgOptions,
    body: &mut String,
) {
    let x = ox + twips_to_pt(img.bounds.left);
    let y = oy + twips_to_pt(img.bounds.top);
    let w = twips_to_pt(img.bounds.width).max(0.0);
    let h = twips_to_pt(img.bounds.height).max(0.0);
    let meta = format_meta(img.source.as_ref(), opts.include_object_metadata);

    if let Some(asset) = assets.get(&img.image_id) {
        let par = match img.fit {
            ImageFit::Fill => "none",
            ImageFit::Contain => "xMidYMid meet",
        };
        let b64 = crate::base64::encode(&asset.bytes);
        let _ = writeln!(
            body,
            r#"<image x="{x}" y="{y}" width="{w}" height="{h}" preserveAspectRatio="{par}" href="data:{mime};base64,{b64}"{meta}/>"#,
            x = fmt_num(x),
            y = fmt_num(y),
            w = fmt_num(w),
            h = fmt_num(h),
            mime = escape_xml_attr(&asset.media_type),
        );
    } else {
        let _ = writeln!(
            body,
            r##"<rect x="{x}" y="{y}" width="{w}" height="{h}" fill="#f1f5f9" stroke="#94a3b8" stroke-width="0.75" stroke-dasharray="3,2"{meta}/>"##,
            x = fmt_num(x),
            y = fmt_num(y),
            w = fmt_num(w),
            h = fmt_num(h),
        );
    }
}

fn resolve_fill(
    fill: Option<&Fill>,
    prefix: &str,
    defs: &mut String,
    def_counter: &mut usize,
) -> String {
    match fill {
        None => r#" fill="none""#.to_string(),
        Some(Fill::Solid(c)) => {
            if c.a < 255 {
                format!(
                    r#" fill="{}" fill-opacity="{}""#,
                    hex_color(*c),
                    fmt_num(f64::from(c.a) / 255.0)
                )
            } else {
                format!(r#" fill="{}""#, hex_color(*c))
            }
        }
        Some(Fill::LinearGradient { stops, angle_deg }) => {
            let id = format!("{prefix}lg{}", *def_counter);
            *def_counter += 1;
            let rad = f64::from(*angle_deg).to_radians();
            let dx = rad.cos() * 0.5;
            let dy = rad.sin() * 0.5;
            let _ = writeln!(
                defs,
                r#"<linearGradient id="{id}" x1="{x1}" y1="{y1}" x2="{x2}" y2="{y2}">"#,
                x1 = fmt_num(0.5 - dx),
                y1 = fmt_num(0.5 - dy),
                x2 = fmt_num(0.5 + dx),
                y2 = fmt_num(0.5 + dy),
            );
            for (offset, color) in stops {
                let _ = write!(
                    defs,
                    r#"  <stop offset="{}%" stop-color="{}""#,
                    fmt_num(f64::from(*offset) * 100.0),
                    hex_color(*color),
                );
                if color.a < 255 {
                    let _ = write!(
                        defs,
                        r#" stop-opacity="{}""#,
                        fmt_num(f64::from(color.a) / 255.0)
                    );
                }
                defs.push_str("/>\n");
            }
            defs.push_str("</linearGradient>\n");
            format!(r#" fill="url(#{id})""#)
        }
        Some(Fill::Hatch { fg, bg, pattern }) => {
            let id = format!("{prefix}hp{}", *def_counter);
            *def_counter += 1;
            let fg_hex = hex_color(*fg);
            let bg_hex = hex_color(*bg);
            let _ = writeln!(
                defs,
                r#"<pattern id="{id}" width="6" height="6" patternUnits="userSpaceOnUse">"#
            );
            let _ = writeln!(defs, r#"  <rect width="6" height="6" fill="{bg_hex}"/>"#);
            match pattern {
                HatchPattern::Horizontal => {
                    let _ = writeln!(
                        defs,
                        r#"  <line x1="0" y1="3" x2="6" y2="3" stroke="{fg_hex}" stroke-width="0.75"/>"#
                    );
                }
                HatchPattern::Vertical => {
                    let _ = writeln!(
                        defs,
                        r#"  <line x1="3" y1="0" x2="3" y2="6" stroke="{fg_hex}" stroke-width="0.75"/>"#
                    );
                }
                HatchPattern::ForwardDiagonal => {
                    let _ = writeln!(
                        defs,
                        r#"  <path d="M0,6 L6,0 M-1,1 L1,-1 M5,7 L7,5" stroke="{fg_hex}" stroke-width="0.75"/>"#
                    );
                }
                HatchPattern::BackwardDiagonal => {
                    let _ = writeln!(
                        defs,
                        r#"  <path d="M0,0 L6,6 M-1,5 L1,7 M5,-1 L7,1" stroke="{fg_hex}" stroke-width="0.75"/>"#
                    );
                }
                HatchPattern::Cross => {
                    let _ = writeln!(
                        defs,
                        r#"  <path d="M0,3 L6,3 M3,0 L3,6" stroke="{fg_hex}" stroke-width="0.75"/>"#
                    );
                }
                HatchPattern::DiagonalCross => {
                    let _ = writeln!(
                        defs,
                        r#"  <path d="M0,0 L6,6 M0,6 L6,0" stroke="{fg_hex}" stroke-width="0.75"/>"#
                    );
                }
            }
            defs.push_str("</pattern>\n");
            format!(r#" fill="url(#{id})""#)
        }
    }
}

fn resolve_stroke(stroke: Option<&Stroke>) -> String {
    let Some(s) = stroke else {
        return String::new();
    };
    let w = twips_to_pt(s.width).max(0.25);
    let mut out = format!(
        r#" stroke="{}" stroke-width="{}""#,
        hex_color(s.color),
        fmt_num(w)
    );
    if s.color.a < 255 {
        let _ = write!(
            out,
            r#" stroke-opacity="{}""#,
            fmt_num(f64::from(s.color.a) / 255.0)
        );
    }
    match s.style {
        LineStyle::Single | LineStyle::Double => {}
        LineStyle::Dashed => {
            let _ = write!(
                out,
                r#" stroke-dasharray="{},{}""#,
                fmt_num(w * 4.0),
                fmt_num(w * 2.0)
            );
        }
        LineStyle::Dotted => {
            let _ = write!(
                out,
                r#" stroke-dasharray="{},{}""#,
                fmt_num(w),
                fmt_num(w * 2.0)
            );
        }
    }
    out
}

fn format_meta(source: Option<&ObjectRef>, include: bool) -> String {
    if !include {
        return String::new();
    }
    let Some(src) = source else {
        return String::new();
    };
    let kind = match src.kind {
        ObjectKind::Text => "text",
        ObjectKind::Field => "field",
        ObjectKind::Line => "line",
        ObjectKind::Box => "box",
        ObjectKind::Image => "image",
        ObjectKind::Chart => "chart",
        ObjectKind::CrossTab => "crosstab",
        ObjectKind::Subreport => "subreport",
        ObjectKind::Section => "section",
        ObjectKind::Other => "other",
    };
    let mut out = format!(
        r#" data-section="{}" data-kind="{kind}""#,
        escape_xml_attr(&src.section)
    );
    if let Some(name) = &src.object_name {
        let _ = write!(out, r#" data-object="{}""#, escape_xml_attr(name));
    }
    out
}

pub(crate) fn twips_to_pt(t: Twips) -> f64 {
    f64::from(t.0) / TWIPS_PER_PT
}

fn hex_color(c: Color) -> String {
    format!("#{:02x}{:02x}{:02x}", c.r, c.g, c.b)
}

fn fmt_num(v: f64) -> String {
    let rounded = (v * 100.0).round() / 100.0;
    if (rounded - rounded.trunc()).abs() < 1e-6 {
        format!("{}", rounded as i64)
    } else {
        let s = format!("{rounded:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

pub(crate) fn escape_xml_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            _ => out.push(ch),
        }
    }
    out
}

pub(crate) fn escape_xml_attr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            _ => out.push(ch),
        }
    }
    out
}
