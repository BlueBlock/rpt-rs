//! # SVG & HTML Preview Backend for `rpt-pages`
//!
//! Pure-Rust, zero-unsafe, `wasm32-unknown-unknown`-portable [`PageBackend`] implementations that
//! turn a [`PagedDocument`] into:
//!
//! - **Per-page standalone SVG documents** via [`SvgBackend`] / [`render_document_svg`] /
//!   [`render_page_svg`].
//! - **A self-contained multi-page HTML5 preview** (with print-ready `@media print` CSS and
//!   embedded SVG pages) via [`HtmlBackend`] / [`render_document_html`].
//!
//! Coordinates are emitted in typographic points (`1 pt = 20 twips`) with a `viewBox` matching the
//! page's physical dimensions. Every [`rpt_pages::DrawOp`] variant is supported, including
//! linear gradients, hatch patterns, dashed/dotted/double strokes, rotated text, base64-embedded
//! raster images, and optional `data-section` / `data-object` / `data-kind` attributes for
//! interactive browser hit-testing.

mod base64;
mod html;
mod svg;

pub use html::{render_document_html, HtmlBackend, HtmlOptions};
pub use svg::{render_document_svg, render_page_svg, SvgBackend, SvgOptions};
