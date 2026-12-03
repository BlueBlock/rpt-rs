//! Self-contained multi-page HTML5 preview renderer implementing [`PageBackend`].

use std::fmt::Write as _;

use rpt_pages::{PageBackend, PagedDocument};

use crate::svg::{escape_xml_text, render_page_svg, SvgOptions};

/// Options controlling HTML preview output from [`HtmlBackend`] and [`render_document_html`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HtmlOptions {
    /// Document `<title>` shown in the browser tab. Default: `"Report Preview"`.
    pub title: String,
    /// Per-page SVG rendering options.
    pub svg: SvgOptions,
}

impl Default for HtmlOptions {
    fn default() -> Self {
        Self {
            title: "Report Preview".to_string(),
            svg: SvgOptions::default(),
        }
    }
}

/// [`PageBackend`] that renders a [`PagedDocument`] into a single self-contained HTML5 document
/// with embedded per-page SVGs and print-ready CSS.
#[derive(Debug, Default, Clone, Copy)]
pub struct HtmlBackend;

impl PageBackend for HtmlBackend {
    type Output = String;
    type Options = HtmlOptions;

    fn render(&self, doc: &PagedDocument, opts: &Self::Options) -> Self::Output {
        render_document_html(doc, opts)
    }
}

/// Render `doc` into a self-contained HTML5 multi-page preview document.
pub fn render_document_html(doc: &PagedDocument, opts: &HtmlOptions) -> String {
    let mut html = String::with_capacity(doc.pages.len() * 2048 + 1024);
    let _ = writeln!(
        html,
        r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8"/>
<meta name="viewport" content="width=device-width, initial-scale=1"/>
<title>{title}</title>
<style>
  body {{ margin: 0; padding: 24px 16px; background: #e2e8f0; font-family: system-ui, -apple-system, sans-serif; display: flex; flex-direction: column; align-items: center; gap: 20px; }}
  .rpt-page {{ background: #ffffff; box-shadow: 0 2px 10px rgba(15, 23, 42, 0.14); line-height: 0; }}
  .rpt-page svg {{ display: block; max-width: 100%; height: auto; }}
  @media print {{
    body {{ margin: 0; padding: 0; background: #ffffff; gap: 0; }}
    .rpt-page {{ box-shadow: none; break-after: page; page-break-after: always; }}
    .rpt-page:last-child {{ break-after: auto; page-break-after: auto; }}
  }}
</style>
</head>
<body>"#,
        title = escape_xml_text(&opts.title),
    );

    for page in &doc.pages {
        let mut page_svg_opts = opts.svg.clone();
        page_svg_opts.id_prefix = format!("p{}-", page.number);
        let svg = render_page_svg(page, &doc.assets, &page_svg_opts);
        let _ = writeln!(
            html,
            r#"<section class="rpt-page" data-page="{}">{svg}</section>"#,
            page.number
        );
    }

    html.push_str("</body>\n</html>\n");
    html
}
