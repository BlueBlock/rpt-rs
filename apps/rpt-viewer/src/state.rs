//! Cross-platform viewer state, CLI argument parsing, page navigation, zoom, text search, PDF
//! export, and print dispatch for `rpt-viewer`.

use rpt_model::Rect;
use rpt_pages::{DrawOp, PageBackend, PagedDocument};
use rpt_render_pdf::{FontSource, PdfBackend, PdfOptions};
use rpt_render_winprint::{PrintSummary, WinPrintBackend, WinPrintOptions};
use std::path::{Path, PathBuf};

/// Minimum zoom percentage (`25%`).
pub const MIN_ZOOM_PCT: u32 = 25;
/// Maximum zoom percentage (`400%`).
pub const MAX_ZOOM_PCT: u32 = 400;
/// Discrete zoom presets stepped through by `zoom_in` / `zoom_out`.
const ZOOM_STEPS: &[u32] = &[25, 50, 75, 100, 125, 150, 200, 300, 400];

/// Parsed command-line arguments for `rpt-viewer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    /// Path to the `.rpt` file to open.
    pub file: PathBuf,
    /// Initial 1-based page number.
    pub initial_page: usize,
    /// Initial zoom percentage (`25..=400`).
    pub zoom_pct: u32,
    /// Optional initial case-insensitive text search query.
    pub find: Option<String>,
    /// Optional headless PDF export destination (skips opening the GUI window).
    pub export_pdf: Option<PathBuf>,
    /// Print immediately via Windows Print Spooler (skips opening the GUI window).
    pub print: bool,
    /// Explicit Windows printer name for printing (`None` = system default).
    pub printer: Option<String>,
    /// Use host system fonts for PDF export rather than bundled Liberation faces.
    pub system_fonts: bool,
    /// Optional render locale tag (e.g. `en-US`, `de-DE`).
    pub locale: Option<String>,
}

/// Action returned by [`parse_args`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliAction {
    /// Launch viewer / export / print with parsed arguments.
    Run(CliArgs),
    /// Print usage text and exit 0.
    Help,
    /// Print version line and exit 0.
    Version,
}

/// Errors produced by `rpt-viewer`.
#[derive(Debug, thiserror::Error)]
pub enum ViewerError {
    /// Invalid command-line flags.
    #[error("{0}")]
    Usage(String),
    /// Reading or decoding the `.rpt` file failed.
    #[error("failed to open report: {0}")]
    Load(String),
    /// Exporting the document to PDF failed.
    #[error("PDF export failed: {0}")]
    Export(String),
    /// Printing via Windows Print Spooler failed.
    #[error("print failed")]
    Print(#[from] rpt_render_winprint::WinPrintError),
    /// GUI window creation failed (or attempted on non-Windows).
    #[error("viewer window error: {0}")]
    Window(String),
}

/// Short CLI help text.
pub fn usage_text() -> String {
    format!(
        "rpt-viewer {ver} — Native Windows Crystal Reports (.rpt) viewer\n\
         \n\
         USAGE:\n\
         \trpt-viewer <file.rpt> [OPTIONS]\n\
         \n\
         OPTIONS:\n\
         \t--page <N>           start on 1-based page N (default: 1)\n\
         \t--zoom <PCT>         initial zoom percentage 25..400 (default: 100)\n\
         \t--find <TEXT>        highlight and jump to matching text\n\
         \t--export-pdf <PATH>  export to PDF and exit without opening a window\n\
         \t--print              print to Windows printer and exit\n\
         \t--printer <NAME>     target Windows printer name (default: system default)\n\
         \t--locale <TAG>       render locale (e.g. en-US, de-DE)\n\
         \t--system-fonts       use installed OS fonts for PDF export\n\
         \t-h, --help           show this help\n\
         \t-V, --version        show version\n\
         \n\
         KEYBOARD SHORTCUTS (inside viewer window):\n\
         \tPgDn / Right / N     next page\n\
         \tPgUp / Left / P      previous page\n\
         \tHome / End           first / last page\n\
         \tCtrl++ / Ctrl+- / 0  zoom in / zoom out / reset 100%\n\
         \tF3 / Shift+F3        next / previous search match\n\
         \tCtrl+S               export PDF alongside the report\n\
         \tCtrl+P               print to Windows printer\n\
         \tEsc                  close window\n",
        ver = env!("CARGO_PKG_VERSION")
    )
}

/// Parse command-line arguments (excluding `argv[0]`).
///
/// # Errors
///
/// Returns [`ViewerError::Usage`] on missing `<file.rpt>`, unknown flags, or invalid numbers.
pub fn parse_args<I, S>(args: I) -> Result<CliAction, ViewerError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut file: Option<PathBuf> = None;
    let mut initial_page = 1usize;
    let mut zoom_pct = 100u32;
    let mut find = None;
    let mut export_pdf = None;
    let mut print = false;
    let mut printer = None;
    let mut system_fonts = false;
    let mut locale = None;

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "-h" | "--help" => return Ok(CliAction::Help),
            "-V" | "--version" => return Ok(CliAction::Version),
            "--page" => {
                let v = iter
                    .next()
                    .ok_or_else(|| ViewerError::Usage("--page requires a number".into()))?;
                initial_page = v
                    .parse::<usize>()
                    .ok()
                    .filter(|&n| n >= 1)
                    .ok_or_else(|| ViewerError::Usage(format!("invalid --page value {v:?}")))?;
            }
            "--zoom" => {
                let v = iter
                    .next()
                    .ok_or_else(|| ViewerError::Usage("--zoom requires a percentage".into()))?;
                let z = v
                    .parse::<u32>()
                    .map_err(|_| ViewerError::Usage(format!("invalid --zoom value {v:?}")))?;
                zoom_pct = z.clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT);
            }
            "--find" => {
                let v = iter
                    .next()
                    .ok_or_else(|| ViewerError::Usage("--find requires search text".into()))?;
                if !v.is_empty() {
                    find = Some(v);
                }
            }
            "--export-pdf" => {
                let v = iter.next().ok_or_else(|| {
                    ViewerError::Usage("--export-pdf requires a file path".into())
                })?;
                export_pdf = Some(PathBuf::from(v));
            }
            "--print" => print = true,
            "--printer" => {
                let v = iter.next().ok_or_else(|| {
                    ViewerError::Usage("--printer requires a printer name".into())
                })?;
                printer = Some(v);
            }
            "--locale" => {
                let v = iter
                    .next()
                    .ok_or_else(|| ViewerError::Usage("--locale requires a locale tag".into()))?;
                locale = Some(v);
            }
            "--system-fonts" => system_fonts = true,
            other if other.starts_with('-') => {
                return Err(ViewerError::Usage(format!("unknown option {other:?}")));
            }
            other => {
                if file.is_some() {
                    return Err(ViewerError::Usage(format!(
                        "unexpected extra positional argument {other:?}"
                    )));
                }
                file = Some(PathBuf::from(other));
            }
        }
    }

    let file = file.ok_or_else(|| {
        ViewerError::Usage("missing <file.rpt> argument (run with --help for usage)".into())
    })?;
    Ok(CliAction::Run(CliArgs {
        file,
        initial_page,
        zoom_pct,
        find,
        export_pdf,
        print,
        printer,
        system_fonts,
        locale,
    }))
}

/// One case-insensitive text search match inside a [`PagedDocument`].
#[derive(Debug, Clone, PartialEq)]
pub struct SearchMatch {
    /// 0-based page index containing this match.
    pub page_index: usize,
    /// Printable-relative bounds of the matching [`DrawOp::Text`] run, in twips.
    pub bounds: Rect,
    /// Matched run text.
    pub text: String,
}

/// Interactive state of an open report in `rpt-viewer`.
#[derive(Debug)]
pub struct ViewerState {
    /// Source `.rpt` file path.
    pub source_path: PathBuf,
    /// Rendered Page IR document.
    pub doc: PagedDocument,
    /// Current 0-based page index.
    pub page_index: usize,
    /// Current zoom level in percent (`25..=400`).
    pub zoom_pct: u32,
    /// Horizontal viewport scroll offset in pixels.
    pub scroll_x: i32,
    /// Vertical viewport scroll offset in pixels.
    pub scroll_y: i32,
    /// Current search query and all matches across the document.
    pub search_query: Option<String>,
    /// All matches for [`Self::search_query`].
    pub matches: Vec<SearchMatch>,
    /// Index into [`Self::matches`] for the currently focused match.
    pub active_match: Option<usize>,
    /// Transient status message shown in the window title (e.g. PDF exported / printed).
    pub status_banner: Option<String>,
    /// Preferred Windows printer name (`None` = system default).
    pub printer: Option<String>,
    /// Whether PDF export embeds system fonts.
    pub system_fonts: bool,
}

impl ViewerState {
    /// Create viewer state for an already-rendered [`PagedDocument`].
    pub fn new(source_path: PathBuf, doc: PagedDocument, args: &CliArgs) -> Self {
        let max_idx = doc.pages.len().saturating_sub(1);
        let page_index = args.initial_page.saturating_sub(1).min(max_idx);
        let mut state = Self {
            source_path,
            doc,
            page_index,
            zoom_pct: args.zoom_pct.clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT),
            scroll_x: 0,
            scroll_y: 0,
            search_query: None,
            matches: Vec::new(),
            active_match: None,
            status_banner: None,
            printer: args.printer.clone(),
            system_fonts: args.system_fonts,
        };
        if let Some(q) = &args.find {
            state.search(q);
        }
        state
    }

    /// Total number of pages in the loaded document.
    pub fn page_count(&self) -> usize {
        self.doc.pages.len()
    }

    /// Advance to the next page (clamped at the last page). Returns `true` if the page changed.
    pub fn next_page(&mut self) -> bool {
        if self.page_index + 1 < self.doc.pages.len() {
            self.page_index += 1;
            self.scroll_y = 0;
            self.status_banner = None;
            true
        } else {
            false
        }
    }

    /// Move to the previous page (clamped at page 0). Returns `true` if the page changed.
    pub fn prev_page(&mut self) -> bool {
        if self.page_index > 0 {
            self.page_index -= 1;
            self.scroll_y = 0;
            self.status_banner = None;
            true
        } else {
            false
        }
    }

    /// Jump to the first page.
    pub fn first_page(&mut self) -> bool {
        self.goto_page(1)
    }

    /// Jump to the last page.
    pub fn last_page(&mut self) -> bool {
        let total = self.doc.pages.len();
        if total == 0 {
            false
        } else {
            self.goto_page(total)
        }
    }

    /// Jump to a 1-based page number (clamped to `1..=page_count`).
    pub fn goto_page(&mut self, page_1based: usize) -> bool {
        if self.doc.pages.is_empty() {
            return false;
        }
        let target = page_1based.saturating_sub(1).min(self.doc.pages.len() - 1);
        if target != self.page_index {
            self.page_index = target;
            self.scroll_y = 0;
            self.status_banner = None;
            true
        } else {
            false
        }
    }

    /// Step zoom up to the next preset in [`ZOOM_STEPS`].
    pub fn zoom_in(&mut self) -> bool {
        let next = ZOOM_STEPS
            .iter()
            .copied()
            .find(|&z| z > self.zoom_pct)
            .unwrap_or(MAX_ZOOM_PCT);
        if next != self.zoom_pct {
            self.zoom_pct = next;
            true
        } else {
            false
        }
    }

    /// Step zoom down to the previous preset in [`ZOOM_STEPS`].
    pub fn zoom_out(&mut self) -> bool {
        let prev = ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < self.zoom_pct)
            .unwrap_or(MIN_ZOOM_PCT);
        if prev != self.zoom_pct {
            self.zoom_pct = prev;
            true
        } else {
            false
        }
    }

    /// Reset zoom to `100%` and reset scroll offsets.
    pub fn reset_zoom(&mut self) -> bool {
        let changed = self.zoom_pct != 100 || self.scroll_x != 0 || self.scroll_y != 0;
        self.zoom_pct = 100;
        self.scroll_x = 0;
        self.scroll_y = 0;
        changed
    }

    /// Perform a case-insensitive search across every [`DrawOp::Text`] run in the document,
    /// jumping to the first match if any. Returns the total number of matches found.
    pub fn search(&mut self, query: &str) -> usize {
        let needle = query.trim().to_lowercase();
        self.matches.clear();
        self.active_match = None;
        if needle.is_empty() {
            self.search_query = None;
            return 0;
        }
        self.search_query = Some(query.trim().to_string());
        for (pi, page) in self.doc.pages.iter().enumerate() {
            for op in &page.ops {
                if let DrawOp::Text(run) = op {
                    if run.text.to_lowercase().contains(&needle) {
                        self.matches.push(SearchMatch {
                            page_index: pi,
                            bounds: run.bounds,
                            text: run.text.clone(),
                        });
                    }
                }
            }
        }
        if !self.matches.is_empty() {
            self.active_match = Some(0);
            self.page_index = self.matches[0].page_index;
            self.scroll_y = 0;
        }
        self.matches.len()
    }

    /// Focus the next search match (wrapping around) and jump to its page.
    pub fn next_match(&mut self) -> bool {
        if self.matches.is_empty() {
            return false;
        }
        let next = match self.active_match {
            Some(i) => (i + 1) % self.matches.len(),
            None => 0,
        };
        self.active_match = Some(next);
        self.page_index = self.matches[next].page_index;
        true
    }

    /// Focus the previous search match (wrapping around) and jump to its page.
    pub fn prev_match(&mut self) -> bool {
        if self.matches.is_empty() {
            return false;
        }
        let prev = match self.active_match {
            Some(0) | None => self.matches.len() - 1,
            Some(i) => i - 1,
        };
        self.active_match = Some(prev);
        self.page_index = self.matches[prev].page_index;
        true
    }

    /// The currently active [`SearchMatch`] if it sits on the currently visible page.
    pub fn active_match_on_page(&self) -> Option<&SearchMatch> {
        let m = self.matches.get(self.active_match?)?;
        (m.page_index == self.page_index).then_some(m)
    }

    /// Effective screen DPI for rendering the current zoom percentage (`96 * zoom / 100`).
    pub fn effective_dpi(&self) -> u32 {
        ((96.0 * self.zoom_pct as f64 / 100.0).round() as u32).max(16)
    }

    /// Format the window title bar text.
    pub fn window_title(&self) -> String {
        let name = self
            .source_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("report.rpt");
        let total = self.doc.pages.len();
        let cur = if total == 0 { 0 } else { self.page_index + 1 };
        let mut title = format!("{name} — Page {cur} / {total} — {}%", self.zoom_pct);
        if let Some(q) = &self.search_query {
            if let Some(idx) = self.active_match {
                title.push_str(&format!(
                    " — Find {q:?} ({}/{})",
                    idx + 1,
                    self.matches.len()
                ));
            } else {
                title.push_str(&format!(" — Find {q:?} (0 matches)"));
            }
        }
        if let Some(status) = &self.status_banner {
            title.push_str(&format!(" — {status}"));
        }
        title.push_str(" — rpt-viewer");
        title
    }

    /// Default PDF export path alongside [`Self::source_path`] (`<stem>.pdf`).
    pub fn default_pdf_path(&self) -> PathBuf {
        self.source_path.with_extension("pdf")
    }

    /// Export the loaded document to PDF bytes and write them to `dest`.
    ///
    /// # Errors
    ///
    /// Returns [`ViewerError::Export`] if writing the PDF file fails.
    pub fn export_pdf(&mut self, dest: &Path) -> Result<usize, ViewerError> {
        let opts = PdfOptions {
            fonts: if self.system_fonts {
                FontSource::System
            } else {
                FontSource::Bundled
            },
            ..PdfOptions::default()
        };
        let bytes = PdfBackend.render(&self.doc, &opts);
        std::fs::write(dest, &bytes)
            .map_err(|e| ViewerError::Export(format!("{}: {e}", dest.display())))?;
        self.status_banner = Some(format!(
            "Exported {}",
            dest.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("output.pdf")
        ));
        Ok(bytes.len())
    }

    /// Spool the loaded document directly to Windows printing via [`WinPrintBackend`].
    ///
    /// # Errors
    ///
    /// Returns [`ViewerError::Print`] if Windows printing fails or on non-Windows targets.
    pub fn print_document(&mut self) -> Result<PrintSummary, ViewerError> {
        let job_name = self
            .source_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("rpt-rs Document")
            .to_string();
        let opts = WinPrintOptions {
            printer_name: self.printer.clone(),
            job_name,
            ..WinPrintOptions::default()
        };
        let summary = WinPrintBackend.render(&self.doc, &opts)?;
        self.status_banner = Some(format!(
            "Printed {}p to {}",
            summary.pages_printed, summary.printer_name
        ));
        Ok(summary)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rpt_model::{Color, Twips};
    use rpt_pages::{FontSpec, Page, PageSize, TextAlign, TextRun};

    fn sample_doc() -> PagedDocument {
        let make_page = |num: u32, text: &str| {
            let mut p = Page::new(
                num,
                PageSize {
                    width: Twips(12240),
                    height: Twips(15840),
                },
            );
            p.push(DrawOp::Text(TextRun {
                bounds: Rect {
                    left: Twips(720),
                    top: Twips(720),
                    width: Twips(5000),
                    height: Twips(240),
                },
                text: text.to_string(),
                font: FontSpec::default(),
                color: Color::default(),
                align: TextAlign::Left,
                rotation: 0.0,
                metrics: None,
                character_spacing: Twips(0),
                source: None,
            }));
            p
        };
        PagedDocument {
            pages: vec![
                make_page(1, "Invoice #1001 — Acme Corp"),
                make_page(2, "Line Items Summary"),
                make_page(3, "Grand Total for ACME CORP: $500.00"),
            ],
            ..PagedDocument::default()
        }
    }

    #[test]
    fn cli_parser_handles_flags_and_errors() {
        assert_eq!(parse_args(["--help"]).unwrap(), CliAction::Help);
        assert_eq!(parse_args(["-V"]).unwrap(), CliAction::Version);
        let CliAction::Run(a) = parse_args([
            "report.rpt",
            "--page",
            "2",
            "--zoom",
            "150",
            "--find",
            "Acme",
            "--system-fonts",
        ])
        .unwrap() else {
            panic!("expected Run");
        };
        assert_eq!(a.file, PathBuf::from("report.rpt"));
        assert_eq!(a.initial_page, 2);
        assert_eq!(a.zoom_pct, 150);
        assert_eq!(a.find.as_deref(), Some("Acme"));
        assert!(a.system_fonts);

        assert!(parse_args::<[&str; 0], _>([]).is_err());
        assert!(parse_args(["report.rpt", "--page", "0"]).is_err());
        assert!(parse_args(["report.rpt", "--unknown"]).is_err());
    }

    #[test]
    fn navigation_zoom_and_case_insensitive_search_work() {
        let CliAction::Run(args) = parse_args(["demo.rpt"]).unwrap() else {
            unreachable!()
        };
        let mut st = ViewerState::new(PathBuf::from("demo.rpt"), sample_doc(), &args);
        assert_eq!(st.page_count(), 3);
        assert_eq!(st.page_index, 0);
        assert!(st.next_page());
        assert_eq!(st.page_index, 1);
        assert!(st.last_page());
        assert_eq!(st.page_index, 2);
        assert!(!st.next_page());
        assert!(st.first_page());
        assert_eq!(st.page_index, 0);

        assert!(st.zoom_in());
        assert_eq!(st.zoom_pct, 125);
        assert!(st.zoom_out());
        assert_eq!(st.zoom_pct, 100);
        assert!(st.zoom_out());
        assert_eq!(st.zoom_pct, 75);
        assert!(st.reset_zoom());
        assert_eq!(st.zoom_pct, 100);

        // Search across pages 1 and 3 case-insensitively.
        assert_eq!(st.search("acme"), 2);
        assert_eq!(st.page_index, 0);
        assert!(st.active_match_on_page().is_some());
        assert!(st.next_match());
        assert_eq!(st.page_index, 2);
        assert!(st.window_title().contains("Page 3 / 3"));
        assert!(st.window_title().contains("(2/2)"));
        assert!(st.prev_match());
        assert_eq!(st.page_index, 0);
    }

    #[test]
    fn export_pdf_writes_valid_pdf_bytes() {
        let CliAction::Run(args) = parse_args(["demo.rpt"]).unwrap() else {
            unreachable!()
        };
        let mut st = ViewerState::new(PathBuf::from("demo.rpt"), sample_doc(), &args);
        let out = std::env::temp_dir().join(format!("rpt-viewer-test-{}.pdf", std::process::id()));
        let n = st.export_pdf(&out).expect("PDF export writes cleanly");
        assert!(n > 100);
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        let _ = std::fs::remove_file(&out);
    }
}
