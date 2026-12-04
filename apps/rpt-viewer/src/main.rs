//! `rpt-viewer` — interactive native Windows desktop viewer for Crystal Reports (`.rpt`) files.
//!
//! Loads a `.rpt` report through [`rpt_render::ReportDocument`] (or opens an interactive welcome
//! screen when launched with no file argument), formats its pages into Page IR, and renders them
//! inside a HiDPI dark-chrome Win32 GDI viewer with page thumbnails, Crystal-style Group Tree
//! outline, click-to-inspect object panel, Fit Width / Fit Page zoom, live Find bar, native File
//! Open / Save PDF / Print dialogs, and drag-and-drop `.rpt` loading.

#[cfg(windows)]
mod dialogs;
mod state;
#[cfg(windows)]
mod win32;

use state::{parse_args, usage_text, CliAction, ViewerError, ViewerState};
use std::process::ExitCode;

fn run() -> Result<(), ViewerError> {
    let action = parse_args(std::env::args().skip(1))?;
    let args = match action {
        CliAction::Help => {
            print!("{}", usage_text());
            return Ok(());
        }
        CliAction::Version => {
            println!("rpt-viewer {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        CliAction::Run(a) => a,
    };

    let mut viewer = ViewerState::empty(&args);
    if let Some(ref file) = args.file {
        viewer.load_file(file)?;
        viewer.goto_page(args.initial_page);
        if let Some(ref q) = args.find {
            viewer.search(q);
        }
    }

    if let Some(dest) = &args.export_pdf {
        let bytes = viewer.export_pdf(dest)?;
        eprintln!(
            "Exported {} page(s) ({bytes} bytes) to {}",
            viewer.page_count(),
            dest.display()
        );
        return Ok(());
    }
    if args.print {
        let summary = viewer.print_document(None, 1, None)?;
        eprintln!(
            "Printed {} page(s) ({} copy/copies) to {} ({}x{} DPI)",
            summary.pages_printed,
            summary.copies,
            summary.printer_name,
            summary.dpi_x,
            summary.dpi_y
        );
        return Ok(());
    }

    #[cfg(windows)]
    {
        win32::run_window(viewer)
    }
    #[cfg(not(windows))]
    {
        let _ = viewer;
        Err(ViewerError::Window(
            "interactive Win32 viewer window is only supported on Windows (use --export-pdf on other platforms)".into(),
        ))
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
