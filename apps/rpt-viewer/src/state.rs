//! Cross-platform viewer state, CLI argument parsing, page navigation, zoom modes, group-tree
//! outline extraction, object hit-test inspection, text search, PDF export, and print dispatch.

use rpt_data::{normalize_param_name, Parameters};
use rpt_formula::eval::{Date, Time, Value};
use rpt_model::{AreaSectionKind, ParameterValueKind, Rect};
use rpt_pages::{DrawOp, PageBackend, PagedDocument, Point};
use rpt_render::{Locale, RenderOptions, ReportDocument};
use rpt_render_pdf::{FontSource, PdfBackend, PdfOptions};
use rpt_render_winprint::{
    default_printer, list_printers, PrintSummary, PrinterInfo, WinPrintBackend, WinPrintOptions,
};
use std::fmt;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

/// Minimum zoom percentage (`25%`).
pub const MIN_ZOOM_PCT: u32 = 25;
/// Maximum zoom percentage (`400%`).
pub const MAX_ZOOM_PCT: u32 = 400;
/// Discrete zoom presets stepped through by `zoom_in` / `zoom_out`.
const ZOOM_STEPS: &[u32] = &[25, 50, 75, 100, 125, 150, 200, 300, 400];

/// Viewport zoom mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ZoomMode {
    /// Automatically scale the current page to fit the viewport width.
    FitWidth,
    /// Automatically scale the whole current page to fit inside the viewport.
    FitPage,
    /// Fixed zoom percentage (`25..=400`).
    Custom(u32),
}

/// Page selection mode inside the interactive Print Preview overlay.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrintPageSelection {
    /// Print every page in the report.
    All,
    /// Print only the page that was active when Print Preview opened.
    Current,
    /// Print a custom 1-based inclusive range (`from..=to`).
    Range {
        /// 1-based starting page number.
        from: usize,
        /// 1-based ending page number.
        to: usize,
    },
}

/// Sheet layout inside the live Print Preview stage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PreviewSpread {
    /// Single full-size sheet centered in the preview stage.
    #[default]
    OneUp,
    /// Two consecutive sheets side by side.
    TwoUp,
}

/// State of the interactive Chrome/Acrobat-style Print Preview overlay.
#[derive(Debug, Clone)]
pub struct PrintPreviewState {
    /// Installed Windows printers enumerated from the Print Spooler.
    pub printers: Vec<PrinterInfo>,
    /// Index into [`Self::printers`] of the selected printer.
    pub selected_printer: usize,
    /// Whether the printer dropdown popover menu is currently expanded.
    pub printer_dropdown_open: bool,
    /// Scroll offset inside the expanded printer dropdown menu when many printers are installed.
    pub printer_scroll: usize,
    /// Selected page mode (`All`, `Current`, or `Range`).
    pub selection: PrintPageSelection,
    /// 0-based viewer page index when Print Preview was opened (used by [`PrintPageSelection::Current`]).
    pub origin_page_index: usize,
    /// Total pages in the loaded report.
    pub total_pages: usize,
    /// Current 0-based offset into [`Self::selected_page_indices`].
    pub preview_pos: usize,
    /// Number of copies (`1..=99`).
    pub copies: u16,
    /// Preview in luminance grayscale (simulates monochrome laser printers).
    pub grayscale: bool,
    /// Overlay dashed printable-margin guides onto the live preview sheet(s).
    pub show_margins: bool,
    /// 1-Up single sheet or 2-Up side-by-side spread.
    pub spread: PreviewSpread,
}

impl PrintPreviewState {
    /// Open Print Preview populated from the host Windows Print Spooler.
    pub fn open(
        total_pages: usize,
        current_page_index: usize,
        preferred_printer: Option<&str>,
    ) -> Self {
        let printers = list_printers().unwrap_or_default();
        let default_name = preferred_printer
            .map(ToOwned::to_owned)
            .or_else(|| default_printer().ok().flatten());
        let selected_printer = default_name
            .as_deref()
            .and_then(|want| {
                printers
                    .iter()
                    .position(|p| p.name.eq_ignore_ascii_case(want))
            })
            .unwrap_or(0);
        Self::with_printers(total_pages, current_page_index, printers, selected_printer)
    }

    /// Construct Print Preview with an explicit printer list (useful for unit tests).
    pub fn with_printers(
        total_pages: usize,
        current_page_index: usize,
        printers: Vec<PrinterInfo>,
        selected_printer: usize,
    ) -> Self {
        let clamped_total = total_pages.max(1);
        let origin = current_page_index.min(clamped_total - 1);
        let sel = if printers.is_empty() {
            0
        } else {
            selected_printer.min(printers.len() - 1)
        };
        Self {
            printers,
            selected_printer: sel,
            printer_dropdown_open: false,
            printer_scroll: sel.saturating_sub(5),
            selection: PrintPageSelection::All,
            origin_page_index: origin,
            total_pages: clamped_total,
            preview_pos: origin,
            copies: 1,
            grayscale: false,
            show_margins: true,
            spread: PreviewSpread::OneUp,
        }
    }

    /// Currently selected Windows printer name (`None` = system default).
    pub fn selected_printer_name(&self) -> Option<String> {
        self.printers
            .get(self.selected_printer)
            .map(|p| p.name.clone())
    }

    /// Toggle the printer dropdown menu open or closed.
    pub fn toggle_printer_dropdown(&mut self) {
        if self.printers.is_empty() {
            self.printer_dropdown_open = false;
            return;
        }
        self.printer_dropdown_open = !self.printer_dropdown_open;
        if self.printer_dropdown_open {
            // Ensure the selected printer is visible inside the 6-item dropdown window.
            if self.selected_printer < self.printer_scroll {
                self.printer_scroll = self.selected_printer;
            } else if self.selected_printer >= self.printer_scroll + 6 {
                self.printer_scroll = self.selected_printer.saturating_sub(5);
            }
        }
    }

    /// Select a printer by index and close the printer dropdown menu.
    pub fn select_printer(&mut self, index: usize) {
        if index < self.printers.len() {
            self.selected_printer = index;
        }
        self.printer_dropdown_open = false;
    }

    /// 0-based page indices included in the active print selection.
    pub fn selected_page_indices(&self) -> Vec<usize> {
        match self.selection {
            PrintPageSelection::All => (0..self.total_pages).collect(),
            PrintPageSelection::Current => vec![self.origin_page_index.min(self.total_pages - 1)],
            PrintPageSelection::Range { from, to } => {
                let lo = from.clamp(1, self.total_pages);
                let hi = to.clamp(lo, self.total_pages);
                ((lo - 1)..hi).collect()
            }
        }
    }

    /// 1-based inclusive page range to pass to [`ViewerState::print_document`] (`None` = all pages).
    pub fn page_range(&self) -> Option<RangeInclusive<usize>> {
        match self.selection {
            PrintPageSelection::All => None,
            PrintPageSelection::Current => {
                let p = self.origin_page_index.min(self.total_pages - 1) + 1;
                Some(p..=p)
            }
            PrintPageSelection::Range { from, to } => {
                let lo = from.clamp(1, self.total_pages);
                let hi = to.clamp(lo, self.total_pages);
                Some(lo..=hi)
            }
        }
    }

    /// Total physical sheets that will be printed (`selected_pages * copies`).
    pub fn total_sheets(&self) -> usize {
        self.selected_page_indices().len() * self.copies as usize
    }

    /// Clamp [`Self::preview_pos`] after changing the page selection or spread.
    pub fn clamp_preview_pos(&mut self) {
        let len = self.selected_page_indices().len();
        if len == 0 {
            self.preview_pos = 0;
        } else {
            self.preview_pos = self.preview_pos.min(len - 1);
            if self.spread == PreviewSpread::TwoUp && self.preview_pos % 2 == 1 {
                self.preview_pos -= 1;
            }
        }
    }

    /// Switch page selection mode and keep the preview position valid.
    pub fn set_selection(&mut self, sel: PrintPageSelection) {
        self.selection = sel;
        self.preview_pos = 0;
        self.clamp_preview_pos();
    }

    /// Step the custom range `from` endpoint by `delta` (`+1` / `-1`).
    pub fn adjust_from(&mut self, delta: isize) {
        let (cur_from, cur_to) = match self.selection {
            PrintPageSelection::Range { from, to } => (from, to),
            _ => (1, self.total_pages),
        };
        let next_from = (cur_from as isize + delta).clamp(1, self.total_pages as isize) as usize;
        let next_to = cur_to.max(next_from);
        self.selection = PrintPageSelection::Range {
            from: next_from,
            to: next_to,
        };
        self.clamp_preview_pos();
    }

    /// Step the custom range `to` endpoint by `delta` (`+1` / `-1`).
    pub fn adjust_to(&mut self, delta: isize) {
        let (cur_from, cur_to) = match self.selection {
            PrintPageSelection::Range { from, to } => (from, to),
            _ => (1, self.total_pages),
        };
        let next_to = (cur_to as isize + delta).clamp(1, self.total_pages as isize) as usize;
        let next_from = cur_from.min(next_to);
        self.selection = PrintPageSelection::Range {
            from: next_from,
            to: next_to,
        };
        self.clamp_preview_pos();
    }

    /// Adjust copies (`1..=99`).
    pub fn adjust_copies(&mut self, delta: i32) {
        self.copies = (self.copies as i32 + delta).clamp(1, 99) as u16;
    }

    /// Advance to the next page (or next 2-Up spread) in the selected range.
    pub fn step_next(&mut self) -> bool {
        let len = self.selected_page_indices().len();
        let step = match self.spread {
            PreviewSpread::OneUp => 1,
            PreviewSpread::TwoUp => 2,
        };
        if self.preview_pos + step < len {
            self.preview_pos += step;
            true
        } else {
            false
        }
    }

    /// Step back to the previous page (or previous 2-Up spread) in the selected range.
    pub fn step_prev(&mut self) -> bool {
        let step = match self.spread {
            PreviewSpread::OneUp => 1,
            PreviewSpread::TwoUp => 2,
        };
        if self.preview_pos > 0 {
            self.preview_pos = self.preview_pos.saturating_sub(step);
            true
        } else {
            false
        }
    }
}

/// Active tab inside the left navigation sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SidebarTab {
    /// Miniature rendered page thumbnails.
    #[default]
    Pages,
    /// Crystal-style Group Tree outline built from `GroupHeader` sections.
    Outline,
    /// Interactive report parameters editor with live re-render.
    Params,
    /// Report metadata, diagnostics, and clicked-object inspector.
    Inspect,
}

/// One editable report parameter shown in the sidebar **Params** tab.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewerParam {
    /// Declared parameter name (e.g. `"Country"`).
    pub name: String,
    /// Optional prompt description shown to the user.
    pub prompt: String,
    /// Declared Crystal parameter value kind (`String`, `Number`, `Date`, …).
    pub value_kind: ParameterValueKind,
    /// Current editable string representation.
    pub value_text: String,
    /// Initial/default value captured when the report loaded (for Reset).
    pub default_text: String,
    /// Pick-list default choices extracted from `ParameterField::default_values`.
    pub choices: Vec<String>,
    /// Whether the user modified this parameter since the last Apply/Reset.
    pub modified: bool,
}

impl ViewerParam {
    /// Short human-readable type badge (`String`, `Number`, `Date`, …).
    pub fn kind_label(&self) -> &'static str {
        match self.value_kind {
            ParameterValueKind::NumberParameter => "Number",
            ParameterValueKind::CurrencyParameter => "Currency",
            ParameterValueKind::BooleanParameter => "Boolean",
            ParameterValueKind::DateParameter => "Date",
            ParameterValueKind::TimeParameter => "Time",
            ParameterValueKind::DateTimeParameter => "DateTime",
            _ => "String",
        }
    }
}

/// Parsed command-line arguments for `rpt-viewer`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliArgs {
    /// Optional path to the `.rpt` file to open (`None` opens the welcome screen).
    pub file: Option<PathBuf>,
    /// Initial 1-based page number.
    pub initial_page: usize,
    /// Optional explicit initial zoom percentage (`None` = Fit Width).
    pub zoom_pct: Option<u32>,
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
    /// Initial parameter overrides supplied via `-p Name=Value` / `--param Name=Value`.
    pub params: Vec<(String, String)>,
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
         \trpt-viewer [file.rpt] [OPTIONS]\n\
         \n\
         OPTIONS:\n\
         \t--page <N>           start on 1-based page N (default: 1)\n\
         \t--zoom <PCT>         initial zoom percentage 25..400 (default: fit width)\n\
         \t--find <TEXT>        highlight and jump to matching text\n\
         \t--export-pdf <PATH>  export to PDF and exit without opening a window\n\
         \t--print              print to Windows printer and exit\n\
         \t--printer <NAME>     target Windows printer name (default: system default)\n\
         \t-p, --param K=V      set report parameter K to V (repeatable)\n\
         \t--locale <TAG>       render locale (e.g. en-US, de-DE)\n\
         \t--system-fonts       use installed OS fonts for PDF export\n\
         \t-h, --help           show this help\n\
         \t-V, --version        show version\n\
         \n\
         KEYBOARD SHORTCUTS:\n\
         \tCtrl+O               open .rpt file (or drag & drop onto window)\n\
         \tCtrl+S               export to PDF (Save As dialog)\n\
         \tCtrl+P               open interactive Print Preview\n\
         \tCtrl+F / F3          focus Find bar / next match (Shift+F3 previous)\n\
         \tCtrl+C               copy selected object text to clipboard\n\
         \tF1                   toggle keyboard shortcuts help overlay\n\
         \tCtrl+B               toggle navigation sidebar (Pages / Outline / Inspect)\n\
         \tPgDn / PgUp / Home / End   navigate pages\n\
         \tCtrl++ / Ctrl+- / Ctrl+0   zoom in / out / 100%\n\
         \tCtrl+1 / Ctrl+2            fit width / fit page\n",
        ver = env!("CARGO_PKG_VERSION")
    )
}

/// Parse command-line arguments (excluding `argv[0]`).
///
/// # Errors
///
/// Returns [`ViewerError::Usage`] on unknown flags, missing option values, or invalid numbers.
pub fn parse_args<I, S>(args: I) -> Result<CliAction, ViewerError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let mut iter = args.into_iter().map(Into::into);
    let mut file: Option<PathBuf> = None;
    let mut initial_page = 1usize;
    let mut zoom_pct = None;
    let mut find = None;
    let mut export_pdf = None;
    let mut print = false;
    let mut printer = None;
    let mut system_fonts = false;
    let mut locale = None;
    let mut params: Vec<(String, String)> = Vec::new();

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
                zoom_pct = Some(z.clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT));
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
            "-p" | "--param" => {
                let v = iter
                    .next()
                    .ok_or_else(|| ViewerError::Usage("-p/--param requires Name=Value".into()))?;
                let (k, val) = v.split_once('=').ok_or_else(|| {
                    ViewerError::Usage(format!("invalid parameter {v:?}; expected Name=Value"))
                })?;
                params.push((k.trim().to_string(), val.to_string()));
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

    if (export_pdf.is_some() || print) && file.is_none() {
        return Err(ViewerError::Usage(
            "<file.rpt> is required when using --export-pdf or --print".into(),
        ));
    }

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
        params,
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

/// One navigable entry in the sidebar Outline (Crystal Group Tree).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutlineEntry {
    /// Nesting level (`0` = outermost group or page heading).
    pub level: usize,
    /// Display label shown in the tree.
    pub label: String,
    /// 0-based target page index.
    pub page_index: usize,
    /// Printable-relative Y offset on that page, in twips.
    pub y_twips: i32,
}

/// Details of the draw-op currently selected via click-to-inspect.
#[derive(Debug, Clone, PartialEq)]
pub struct InspectedObject {
    /// 0-based page index.
    pub page_index: usize,
    /// Draw-op bounds in printable-relative twips.
    pub bounds: Rect,
    /// Section name (if known).
    pub section: String,
    /// Report object name (if known).
    pub object_name: String,
    /// Object kind label (`Field`, `Text`, `Chart`, `CrossTab`, …).
    pub kind: String,
    /// Summary detail (text content, font spec, or shape description).
    pub detail: String,
    /// Raw plain text suitable for copying to the clipboard (`None` for shapes/images).
    pub copy_text: Option<String>,
}

/// Interactive state of `rpt-viewer`.
pub struct ViewerState {
    /// Source `.rpt` file path (`None` on the empty welcome screen).
    pub source_path: Option<PathBuf>,
    /// Loaded report document retained for live parameter re-rendering.
    report_doc: Option<ReportDocument>,
    /// Rendered Page IR document.
    pub doc: PagedDocument,
    /// Monotonic generation counter bumped whenever a new document is loaded (invalidates thumbnail cache).
    pub doc_generation: u64,
    /// Current 0-based page index.
    pub page_index: usize,
    /// Active zoom mode (Fit Width, Fit Page, or Custom %).
    pub zoom_mode: ZoomMode,
    /// Resolved zoom percentage (`25..=400`), kept synced with viewport dimensions in Fit modes.
    pub zoom_pct: u32,
    /// Horizontal viewport scroll offset in pixels.
    pub scroll_x: i32,
    /// Vertical viewport scroll offset in pixels.
    pub scroll_y: i32,
    /// Whether the left navigation sidebar is visible.
    pub sidebar_open: bool,
    /// Active sidebar tab (`Pages`, `Outline`, `Params`, `Inspect`).
    pub sidebar_tab: SidebarTab,
    /// Vertical scroll offset of the sidebar list in pixels.
    pub sidebar_scroll: i32,
    /// Extracted Crystal-style Group Tree outline entries.
    pub outline: Vec<OutlineEntry>,
    /// Declared report parameters extracted from the loaded `.rpt` file.
    pub params: Vec<ViewerParam>,
    /// Currently selected parameter index in the **Params** sidebar tab.
    pub selected_param: Option<usize>,
    /// CLI parameter overrides (`-p Name=Value`) applied on initial load.
    pub cli_params: Vec<(String, String)>,
    /// Currently selected / inspected draw-op on the page.
    pub inspected: Option<InspectedObject>,
    /// Hovered object one-liner for the status bar.
    pub hover_summary: Option<String>,
    /// Current search query.
    pub search_query: Option<String>,
    /// All matches for [`Self::search_query`].
    pub matches: Vec<SearchMatch>,
    /// Index into [`Self::matches`] for the currently focused match.
    pub active_match: Option<usize>,
    /// Transient status toast shown in the status bar & title.
    pub status_banner: Option<String>,
    /// Preferred Windows printer name (`None` = system default).
    pub printer: Option<String>,
    /// Whether PDF export embeds system fonts.
    pub system_fonts: bool,
    /// Optional render locale tag for re-opening reports.
    pub locale: Option<String>,
    /// Active Print Preview overlay state (`None` when viewing normally).
    pub print_preview: Option<PrintPreviewState>,
    /// Whether the keyboard shortcuts help overlay (`F1` / `?`) is visible.
    pub help_open: bool,
}

impl fmt::Debug for ViewerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewerState")
            .field("source_path", &self.source_path)
            .field("page_count", &self.doc.pages.len())
            .field("page_index", &self.page_index)
            .field("zoom_mode", &self.zoom_mode)
            .field("zoom_pct", &self.zoom_pct)
            .field("sidebar_tab", &self.sidebar_tab)
            .field("params", &self.params.len())
            .field("print_preview", &self.print_preview.is_some())
            .field("help_open", &self.help_open)
            .finish()
    }
}

impl ViewerState {
    /// Create an empty viewer state (welcome screen, no report loaded yet).
    pub fn empty(args: &CliArgs) -> Self {
        let (zoom_mode, zoom_pct) = match args.zoom_pct {
            Some(z) => (ZoomMode::Custom(z), z),
            None => (ZoomMode::FitWidth, 100),
        };
        Self {
            source_path: None,
            report_doc: None,
            doc: PagedDocument::default(),
            doc_generation: 0,
            page_index: 0,
            zoom_mode,
            zoom_pct,
            scroll_x: 0,
            scroll_y: 0,
            sidebar_open: true,
            sidebar_tab: SidebarTab::Pages,
            sidebar_scroll: 0,
            outline: Vec::new(),
            params: Vec::new(),
            selected_param: None,
            cli_params: args.params.clone(),
            inspected: None,
            hover_summary: None,
            search_query: None,
            matches: Vec::new(),
            active_match: None,
            status_banner: None,
            printer: args.printer.clone(),
            system_fonts: args.system_fonts,
            locale: args.locale.clone(),
            print_preview: None,
            help_open: false,
        }
    }

    /// Create viewer state for an already-rendered [`PagedDocument`].
    pub fn with_document(source_path: PathBuf, doc: PagedDocument, args: &CliArgs) -> Self {
        let mut st = Self::empty(args);
        st.set_document(source_path, doc, args.initial_page);
        if let Some(q) = &args.find {
            st.search(q);
        }
        st
    }

    /// Replace the loaded document (used by File Open and drag-and-drop).
    pub fn set_document(&mut self, source_path: PathBuf, doc: PagedDocument, initial_page: usize) {
        let max_idx = doc.pages.len().saturating_sub(1);
        self.outline = extract_outline(&doc);
        self.source_path = Some(source_path);
        self.doc = doc;
        self.doc_generation = self.doc_generation.wrapping_add(1);
        self.page_index = initial_page.saturating_sub(1).min(max_idx);
        self.scroll_x = 0;
        self.scroll_y = 0;
        self.sidebar_scroll = 0;
        self.inspected = None;
        self.hover_summary = None;
        self.matches.clear();
        self.active_match = None;
        self.search_query = None;
        self.print_preview = None;
        self.status_banner = Some(format!("Loaded {} page(s)", self.doc.pages.len()));
    }

    /// Open and render a `.rpt` file from disk into this viewer state.
    ///
    /// # Errors
    ///
    /// Returns [`ViewerError::Load`] if the `.rpt` file cannot be opened or decoded.
    pub fn load_file(&mut self, path: &Path) -> Result<(), ViewerError> {
        let report_doc =
            ReportDocument::load(path).map_err(|e| ViewerError::Load(e.to_string()))?;
        let mut extracted: Vec<ViewerParam> = report_doc
            .report()
            .data_definition
            .parameter_fields()
            .map(|(fd, pf)| {
                let default_text = if pf.has_current_value && !pf.current_values.is_empty() {
                    pf.current_values[0].value.clone()
                } else if !pf.default_values.is_empty() {
                    pf.default_values[0].value.clone()
                } else {
                    String::new()
                };
                let choices: Vec<String> = pf
                    .default_values
                    .iter()
                    .map(|v| v.value.clone())
                    .filter(|s| !s.is_empty())
                    .take(8)
                    .collect();
                ViewerParam {
                    name: fd.name.clone(),
                    prompt: pf.prompt_text.clone().unwrap_or_default(),
                    value_kind: pf.value_kind,
                    value_text: default_text.clone(),
                    default_text,
                    choices,
                    modified: false,
                }
            })
            .collect();

        // Apply any CLI `-p Name=Value` overrides matching declared parameters.
        for (cli_k, cli_v) in &self.cli_params {
            let norm = normalize_param_name(cli_k);
            if let Some(p) = extracted
                .iter_mut()
                .find(|p| normalize_param_name(&p.name) == norm)
            {
                p.value_text = cli_v.clone();
                p.modified = p.value_text != p.default_text;
            }
        }

        let render_opts = self.build_render_options(&extracted);
        let paged = report_doc.render_with(render_opts);
        self.report_doc = Some(report_doc);
        self.params = extracted;
        self.selected_param = (!self.params.is_empty()).then_some(0);
        self.help_open = false;
        self.set_document(path.to_path_buf(), paged, 1);
        Ok(())
    }

    fn build_render_options(&self, params: &[ViewerParam]) -> RenderOptions<'_> {
        let mut opts = RenderOptions::default();
        if let Some(tag) = &self.locale {
            opts.locale = Locale::from_tag(tag);
        }
        let mut map = Parameters::new();
        for p in params {
            let key = normalize_param_name(&p.name);
            map.insert(key, coerce_param_value(p.value_kind, &p.value_text));
        }
        // Also forward any CLI overrides that might reference undeclared/dynamic names.
        for (k, v) in &self.cli_params {
            let key = normalize_param_name(k);
            map.entry(key).or_insert_with(|| Value::Str(v.clone()));
        }
        opts.params = map;
        opts
    }

    /// Update the editable text of parameter `index`.
    pub fn set_param_value(&mut self, index: usize, value: impl Into<String>) {
        if let Some(p) = self.params.get_mut(index) {
            p.value_text = value.into();
            p.modified = p.value_text != p.default_text;
        }
    }

    /// Re-render the currently loaded `.rpt` document using the edited parameter values.
    /// Returns `true` if a loaded report was re-rendered.
    pub fn apply_parameters(&mut self) -> bool {
        let Some(ref report_doc) = self.report_doc else {
            return false;
        };
        let opts = self.build_render_options(&self.params);
        let paged = report_doc.render_with(opts);
        let prev_page = self.page_index + 1;
        let prev_query = self.search_query.clone();
        if let Some(src) = self.source_path.clone() {
            self.set_document(src, paged, prev_page);
        }
        for p in &mut self.params {
            p.modified = false;
        }
        if let Some(q) = prev_query {
            self.search(&q);
        }
        self.status_banner = Some(format!(
            "Applied {} parameter(s) — {} page(s)",
            self.params.len(),
            self.doc.pages.len()
        ));
        true
    }

    /// Reset all edited parameters back to their report defaults and re-render live.
    pub fn reset_parameters(&mut self) -> bool {
        for p in &mut self.params {
            p.value_text = p.default_text.clone();
            p.modified = false;
        }
        self.apply_parameters()
    }

    /// Plain text of the currently inspected object for clipboard copy (`Ctrl+C`).
    pub fn selected_copy_text(&self) -> Option<&str> {
        self.inspected.as_ref().and_then(|i| i.copy_text.as_deref())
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
            self.inspected = None;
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
            self.inspected = None;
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
            self.inspected = None;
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
        let changed = next != self.zoom_pct || !matches!(self.zoom_mode, ZoomMode::Custom(_));
        self.zoom_mode = ZoomMode::Custom(next);
        self.zoom_pct = next;
        changed
    }

    /// Step zoom down to the previous preset in [`ZOOM_STEPS`].
    pub fn zoom_out(&mut self) -> bool {
        let prev = ZOOM_STEPS
            .iter()
            .rev()
            .copied()
            .find(|&z| z < self.zoom_pct)
            .unwrap_or(MIN_ZOOM_PCT);
        let changed = prev != self.zoom_pct || !matches!(self.zoom_mode, ZoomMode::Custom(_));
        self.zoom_mode = ZoomMode::Custom(prev);
        self.zoom_pct = prev;
        changed
    }

    /// Reset zoom to `100%` and reset scroll offsets.
    pub fn reset_zoom(&mut self) -> bool {
        let changed =
            self.zoom_mode != ZoomMode::Custom(100) || self.scroll_x != 0 || self.scroll_y != 0;
        self.zoom_mode = ZoomMode::Custom(100);
        self.zoom_pct = 100;
        self.scroll_x = 0;
        self.scroll_y = 0;
        changed
    }

    /// Switch to [`ZoomMode::FitWidth`].
    pub fn set_fit_width(&mut self) {
        self.zoom_mode = ZoomMode::FitWidth;
        self.scroll_x = 0;
    }

    /// Switch to [`ZoomMode::FitPage`].
    pub fn set_fit_page(&mut self) {
        self.zoom_mode = ZoomMode::FitPage;
        self.scroll_x = 0;
        self.scroll_y = 0;
    }

    /// Recompute [`Self::zoom_pct`] for the current [`ZoomMode`] given the viewport dimensions
    /// (`vp_w`, `vp_h`) in physical pixels and window DPI (`win_dpi`, e.g. 96 / 144 / 192).
    pub fn resolve_zoom_for_viewport(
        &mut self,
        vp_w: i32,
        vp_h: i32,
        win_dpi: u32,
        margin_px: i32,
    ) {
        match self.zoom_mode {
            ZoomMode::Custom(pct) => {
                self.zoom_pct = pct.clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT);
            }
            ZoomMode::FitWidth | ZoomMode::FitPage => {
                let Some(page) = self.doc.pages.get(self.page_index) else {
                    return;
                };
                let avail_w = (vp_w - 2 * margin_px).max(64) as f64;
                let avail_h = (vp_h - 2 * margin_px).max(64) as f64;
                let base_w = (page.size.width.0 as f64 / 1440.0) * win_dpi as f64;
                let base_h = (page.size.height.0 as f64 / 1440.0) * win_dpi as f64;
                if base_w <= 1.0 || base_h <= 1.0 {
                    return;
                }
                let scale = match self.zoom_mode {
                    ZoomMode::FitWidth => avail_w / base_w,
                    ZoomMode::FitPage => (avail_w / base_w).min(avail_h / base_h),
                    ZoomMode::Custom(_) => unreachable!(),
                };
                self.zoom_pct = ((scale * 100.0).floor() as u32).clamp(MIN_ZOOM_PCT, MAX_ZOOM_PCT);
            }
        }
    }

    /// Effective DPI for rendering the current page on a monitor at `win_dpi`.
    pub fn effective_dpi(&self, win_dpi: u32) -> u32 {
        ((win_dpi as f64 * self.zoom_pct as f64 / 100.0).round() as u32).max(16)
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

    /// Hit-test the current page at printable-relative twips `(x_tw, y_tw)`, updating
    /// [`Self::inspected`] and returning the inspected object if one was hit.
    pub fn inspect_at(&mut self, x_tw: i32, y_tw: i32) -> Option<InspectedObject> {
        let page = self.doc.pages.get(self.page_index)?;
        let op = page.hit_test(Point::new(x_tw, y_tw))?;
        let obj = describe_draw_op(self.page_index, op);
        self.inspected = Some(obj.clone());
        Some(obj)
    }

    /// Lightweight one-line hover summary at printable-relative twips `(x_tw, y_tw)`.
    pub fn hover_at(&self, x_tw: i32, y_tw: i32) -> Option<String> {
        let page = self.doc.pages.get(self.page_index)?;
        let op = page.hit_test(Point::new(x_tw, y_tw))?;
        let d = describe_draw_op(self.page_index, op);
        Some(format!("{} · {} ({})", d.section, d.object_name, d.kind))
    }

    /// Human-readable paper size label for the current page (e.g. `Letter 8.5×11.0"`).
    pub fn paper_label(&self) -> String {
        let Some(page) = self.doc.pages.get(self.page_index) else {
            return String::new();
        };
        let w_in = page.size.width.0 as f64 / 1440.0;
        let h_in = page.size.height.0 as f64 / 1440.0;
        let name = if (w_in - 8.5).abs() < 0.15 && (h_in - 11.0).abs() < 0.15 {
            "Letter"
        } else if (w_in - 11.0).abs() < 0.15 && (h_in - 8.5).abs() < 0.15 {
            "Letter Landscape"
        } else if (w_in - 8.27).abs() < 0.15 && (h_in - 11.69).abs() < 0.15 {
            "A4"
        } else if (w_in - 11.69).abs() < 0.15 && (h_in - 8.27).abs() < 0.15 {
            "A4 Landscape"
        } else if (w_in - 8.5).abs() < 0.15 && (h_in - 14.0).abs() < 0.15 {
            "Legal"
        } else if w_in > h_in {
            "Landscape"
        } else {
            "Portrait"
        };
        format!("{name} {w_in:.1}×{h_in:.1}\"")
    }

    /// Short display filename for the loaded report.
    pub fn file_display_name(&self) -> &str {
        self.source_path
            .as_deref()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("No report open")
    }

    /// Format the window title bar text.
    pub fn window_title(&self) -> String {
        let Some(_) = self.source_path else {
            return "rpt-viewer — Crystal Reports Desktop Viewer".to_string();
        };
        let name = self.file_display_name();
        let total = self.doc.pages.len();
        let cur = if total == 0 { 0 } else { self.page_index + 1 };
        format!(
            "{name} — Page {cur}/{total} — {}% — rpt-viewer",
            self.zoom_pct
        )
    }

    /// Default PDF export path alongside [`Self::source_path`] (`<stem>.pdf`).
    pub fn default_pdf_path(&self) -> PathBuf {
        self.source_path
            .as_deref()
            .map(|p| p.with_extension("pdf"))
            .unwrap_or_else(|| PathBuf::from("report.pdf"))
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
        let kb = bytes.len() as f64 / 1024.0;
        self.status_banner = Some(format!(
            "Exported {} ({kb:.1} KB)",
            dest.file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("output.pdf")
        ));
        Ok(bytes.len())
    }

    /// Spool the loaded document to Windows printing via [`WinPrintBackend`].
    ///
    /// # Errors
    ///
    /// Returns [`ViewerError::Print`] if Windows printing fails or on non-Windows targets.
    pub fn print_document(
        &mut self,
        printer_override: Option<String>,
        copies: u16,
        page_range: Option<RangeInclusive<usize>>,
    ) -> Result<PrintSummary, ViewerError> {
        let job_name = self.file_display_name().to_string();
        let opts = WinPrintOptions {
            printer_name: printer_override.or_else(|| self.printer.clone()),
            job_name,
            copies: copies.max(1),
            page_range,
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

/// Extract a Crystal-style Group Tree outline from `doc.sections` + `GroupHeader` text runs.
/// Falls back to one entry per page when the report has no group headers.
pub fn extract_outline(doc: &PagedDocument) -> Vec<OutlineEntry> {
    let mut entries: Vec<OutlineEntry> = Vec::new();
    let mut last_key: Option<(usize, String)> = None;

    for (pi, page) in doc.pages.iter().enumerate() {
        for op in &page.ops {
            let DrawOp::Text(run) = op else {
                continue;
            };
            let text = run.text.trim();
            if text.is_empty() {
                continue;
            }
            let Some(src) = &run.source else {
                continue;
            };
            let Some(info) = doc.sections.get(&src.section) else {
                continue;
            };
            if info.band == AreaSectionKind::GroupHeader {
                let level = info.group_level.unwrap_or(0);
                let key = (level, text.to_string());
                if last_key.as_ref() != Some(&key) {
                    entries.push(OutlineEntry {
                        level,
                        label: text.to_string(),
                        page_index: pi,
                        y_twips: run.bounds.top.0,
                    });
                    last_key = Some(key);
                }
            }
        }
    }

    if entries.is_empty() {
        for (pi, page) in doc.pages.iter().enumerate() {
            let first_heading = page
                .ops
                .iter()
                .find_map(|op| match op {
                    DrawOp::Text(t) if !t.text.trim().is_empty() => Some(t.text.trim()),
                    _ => None,
                })
                .unwrap_or("(blank page)");
            let clipped: String = first_heading.chars().take(28).collect();
            entries.push(OutlineEntry {
                level: 0,
                label: format!("Page {} — {clipped}", pi + 1),
                page_index: pi,
                y_twips: 0,
            });
        }
    }
    entries
}

fn describe_draw_op(page_index: usize, op: &DrawOp) -> InspectedObject {
    let src = op.source();
    let section = src
        .map(|s| s.section.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(section)".into());
    let object_name = src
        .and_then(|s| s.object_name.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "(unnamed)".into());
    let kind = src
        .map(|s| format!("{:?}", s.kind))
        .unwrap_or_else(|| match op {
            DrawOp::Text(_) => "Text".into(),
            DrawOp::Rect(_) => "Rect".into(),
            DrawOp::Ellipse(_) => "Ellipse".into(),
            DrawOp::Line(_) => "Line".into(),
            DrawOp::Polygon(_) => "Polygon".into(),
            DrawOp::Image(_) => "Image".into(),
        });
    let detail = match op {
        DrawOp::Text(t) => format!(
            "\"{}\"\nFont: {} {:.1}pt{}{}",
            t.text,
            t.font.family,
            t.font.size_pt,
            if t.font.bold { " Bold" } else { "" },
            if t.font.italic { " Italic" } else { "" },
        ),
        DrawOp::Rect(r) => format!(
            "Box {}×{} tw (radius {})",
            r.bounds.width.0, r.bounds.height.0, r.corner_radius.0
        ),
        DrawOp::Ellipse(e) => format!("Ellipse {}×{} tw", e.bounds.width.0, e.bounds.height.0),
        DrawOp::Line(l) => format!(
            "Line ({},{}) → ({},{})",
            l.from.x.0, l.from.y.0, l.to.x.0, l.to.y.0
        ),
        DrawOp::Polygon(p) => format!(
            "{} ({} vertices)",
            if p.closed { "Polygon" } else { "Polyline" },
            p.points.len()
        ),
        DrawOp::Image(i) => format!("Image id={} ({:?})", i.image_id, i.fit),
    };
    let copy_text = match op {
        DrawOp::Text(t) if !t.text.is_empty() => Some(t.text.clone()),
        _ => None,
    };
    InspectedObject {
        page_index,
        bounds: op.bounds(),
        section,
        object_name,
        kind,
        detail,
        copy_text,
    }
}

/// Coerce a user-entered parameter string into a typed formula [`Value`].
pub fn coerce_param_value(kind: ParameterValueKind, raw: &str) -> Value {
    let s = raw.trim();
    if s.is_empty() {
        return Value::Null;
    }
    match kind {
        ParameterValueKind::NumberParameter => s
            .replace(',', "")
            .parse::<f64>()
            .map(Value::Number)
            .unwrap_or_else(|_| Value::Str(s.to_string())),
        ParameterValueKind::CurrencyParameter => s
            .replace(',', "")
            .parse::<f64>()
            .map(Value::Currency)
            .unwrap_or_else(|_| Value::Str(s.to_string())),
        ParameterValueKind::BooleanParameter => match s.to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" | "y" => Value::Bool(true),
            "false" | "0" | "no" | "n" => Value::Bool(false),
            _ => Value::Str(s.to_string()),
        },
        ParameterValueKind::DateParameter => parse_iso_date(s)
            .map(Value::Date)
            .unwrap_or_else(|| Value::Str(s.to_string())),
        ParameterValueKind::TimeParameter => parse_iso_time(s)
            .map(Value::Time)
            .unwrap_or_else(|| Value::Str(s.to_string())),
        ParameterValueKind::DateTimeParameter => {
            if let Some((d, t)) = s.split_once('T').or_else(|| s.split_once(' ')) {
                if let (Some(date), Some(time)) = (parse_iso_date(d), parse_iso_time(t)) {
                    return Value::DateTime(date, time);
                }
            }
            parse_iso_date(s)
                .map(|d| Value::DateTime(d, Time::new(0, 0, 0)))
                .unwrap_or_else(|| Value::Str(s.to_string()))
        }
        _ => Value::Str(raw.to_string()),
    }
}

fn parse_iso_date(s: &str) -> Option<Date> {
    // Accepts `YYYY-MM-DD` or `Date(YYYY,MM,DD)`.
    let inner = s
        .strip_prefix("Date(")
        .and_then(|x| x.strip_suffix(')'))
        .unwrap_or(s);
    let mut parts = inner.split(['-', ',', '/']);
    let y: i32 = parts.next()?.trim().parse().ok()?;
    let m: u8 = parts.next()?.trim().parse().ok()?;
    let d: u8 = parts.next()?.trim().parse().ok()?;
    if (1..=12).contains(&m) && (1..=31).contains(&d) {
        Some(Date::new(y, m, d))
    } else {
        None
    }
}

fn parse_iso_time(s: &str) -> Option<Time> {
    let mut parts = s.split(':');
    let h: u8 = parts.next()?.trim().parse().ok()?;
    let m: u8 = parts.next()?.trim().parse().ok()?;
    let sec: u8 = parts
        .next()
        .and_then(|x| x.trim().parse().ok())
        .unwrap_or(0);
    if h < 24 && m < 60 && sec < 60 {
        Some(Time::new(h, m, sec))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rpt_model::{Color, Twips};
    use rpt_pages::{
        FontSpec, ObjectKind, ObjectRef, Page, PageSize, SectionInfo, TextAlign, TextRun,
    };

    fn sample_doc() -> PagedDocument {
        let make_page = |num: u32, section: &str, name: &str, text: &str| {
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
                source: Some(ObjectRef::new(section, ObjectKind::Field).named(name)),
            }));
            p
        };
        let mut sections = std::collections::BTreeMap::new();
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
                make_page(1, "GroupHeader1", "RegionField", "East — Acme Corp"),
                make_page(2, "Details", "SummaryField", "Line Items Summary"),
                make_page(3, "GroupHeader1", "RegionField", "West — ACME CORP"),
            ],
            sections,
            ..PagedDocument::default()
        }
    }

    #[test]
    fn cli_parser_allows_empty_launch_and_validates_flags() {
        assert_eq!(parse_args(["--help"]).unwrap(), CliAction::Help);
        assert_eq!(parse_args(["-V"]).unwrap(), CliAction::Version);

        // No file argument is valid (opens welcome screen).
        let CliAction::Run(empty) = parse_args::<[&str; 0], _>([]).unwrap() else {
            panic!("expected Run");
        };
        assert!(empty.file.is_none());
        assert!(empty.zoom_pct.is_none());

        // Headless flags still require a file.
        assert!(parse_args(["--export-pdf", "out.pdf"]).is_err());
        assert!(parse_args(["--print"]).is_err());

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
        assert_eq!(a.file, Some(PathBuf::from("report.rpt")));
        assert_eq!(a.initial_page, 2);
        assert_eq!(a.zoom_pct, Some(150));
        assert_eq!(a.find.as_deref(), Some("Acme"));
        assert!(a.system_fonts);
    }

    #[test]
    fn outline_inspector_fit_zoom_and_search_work() {
        let CliAction::Run(args) = parse_args(["demo.rpt"]).unwrap() else {
            unreachable!()
        };
        let mut st = ViewerState::with_document(PathBuf::from("demo.rpt"), sample_doc(), &args);
        assert_eq!(st.page_count(), 3);
        assert_eq!(st.paper_label(), "Letter 8.5×11.0\"");

        // Group Tree outline extracted both GroupHeader1 nodes.
        assert_eq!(st.outline.len(), 2);
        assert_eq!(st.outline[0].label, "East — Acme Corp");
        assert_eq!(st.outline[0].page_index, 0);
        assert_eq!(st.outline[1].label, "West — ACME CORP");
        assert_eq!(st.outline[1].page_index, 2);

        // Fit-width zoom resolves proportionally from viewport width.
        st.set_fit_width();
        st.resolve_zoom_for_viewport(1000, 800, 96, 24);
        assert!(
            st.zoom_pct > 100 && st.zoom_pct <= 130,
            "got {}",
            st.zoom_pct
        );
        st.set_fit_page();
        st.resolve_zoom_for_viewport(1000, 800, 96, 24);
        assert!(
            st.zoom_pct < 100,
            "fit-page shrinks tall sheet, got {}",
            st.zoom_pct
        );

        // Click-to-inspect hit-tests the field object.
        let hit = st.inspect_at(1000, 800).expect("hits text op");
        assert_eq!(hit.section, "GroupHeader1");
        assert_eq!(hit.object_name, "RegionField");
        assert_eq!(hit.kind, "Field");

        // Search across pages 1 and 3 case-insensitively.
        assert_eq!(st.search("acme"), 2);
        assert_eq!(st.page_index, 0);
        assert!(st.next_match());
        assert_eq!(st.page_index, 2);
        assert!(st.prev_match());
        assert_eq!(st.page_index, 0);
    }

    #[test]
    fn export_pdf_writes_valid_pdf_bytes() {
        let CliAction::Run(args) = parse_args(["demo.rpt"]).unwrap() else {
            unreachable!()
        };
        let mut st = ViewerState::with_document(PathBuf::from("demo.rpt"), sample_doc(), &args);
        let out = std::env::temp_dir().join(format!("rpt-viewer-test-{}.pdf", std::process::id()));
        let n = st.export_pdf(&out).expect("PDF export writes cleanly");
        assert!(n > 100);
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.starts_with(b"%PDF-"));
        let _ = std::fs::remove_file(&out);
    }

    #[test]
    fn print_preview_state_manages_ranges_copies_and_navigation() {
        let printers = vec![
            PrinterInfo {
                name: "Brother HL-L3295CDW".into(),
                driver: "Brother PCL".into(),
                port: "TS001".into(),
                is_default: true,
            },
            PrinterInfo {
                name: "Microsoft Print to PDF".into(),
                driver: "Microsoft Print To PDF".into(),
                port: "PORTPROMPT:".into(),
                is_default: false,
            },
        ];
        let mut pp = PrintPreviewState::with_printers(5, 2, printers, 0);
        assert_eq!(
            pp.selected_printer_name().as_deref(),
            Some("Brother HL-L3295CDW")
        );
        assert_eq!(pp.selected_page_indices(), vec![0, 1, 2, 3, 4]);
        assert_eq!(pp.page_range(), None);
        assert_eq!(pp.total_sheets(), 5);

        // Current page mode isolates page 3 (0-based index 2).
        pp.set_selection(PrintPageSelection::Current);
        assert_eq!(pp.selected_page_indices(), vec![2]);
        assert_eq!(pp.page_range(), Some(3..=3));
        assert_eq!(pp.total_sheets(), 1);

        // Custom range 2..=4 with 3 copies = 9 sheets.
        pp.set_selection(PrintPageSelection::Range { from: 2, to: 4 });
        pp.adjust_copies(2);
        assert_eq!(pp.copies, 3);
        assert_eq!(pp.selected_page_indices(), vec![1, 2, 3]);
        assert_eq!(pp.page_range(), Some(2..=4));
        assert_eq!(pp.total_sheets(), 9);
        assert!(pp.step_next());
        assert_eq!(pp.preview_pos, 1);
        assert!(pp.step_prev());
        assert_eq!(pp.preview_pos, 0);

        // 2-Up spread aligns preview_pos on even pairs.
        pp.spread = PreviewSpread::TwoUp;
        assert!(pp.step_next());
        assert_eq!(pp.preview_pos, 2);
        assert!(!pp.step_next());
    }
}
