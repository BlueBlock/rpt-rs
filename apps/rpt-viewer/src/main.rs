//! `rpt-viewer` — interactive native Windows desktop viewer for Crystal Reports (`.rpt`) files.
//!
//! Loads a `.rpt` report through [`rpt_render::ReportDocument`], formats its pages into Page IR,
//! and opens a double-buffered Win32 GDI preview window with page navigation, zoom, text search,
//! PDF export (`Ctrl+S`), and Windows printing (`Ctrl+P`). Also supports `--export-pdf` and
//! `--print` headless flags for scripted usage.

mod state;
#[cfg(windows)]
mod win32;

use rpt_render::{Locale, RenderOptions, ReportDocument};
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

    let report_doc =
        ReportDocument::load(&args.file).map_err(|e| ViewerError::Load(e.to_string()))?;
    let mut render_opts = RenderOptions::default();
    if let Some(tag) = &args.locale {
        render_opts.locale = Locale::from_tag(tag);
    }
    let paged = report_doc.render_with(render_opts);
    let mut viewer = ViewerState::new(args.file.clone(), paged, &args);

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
        let summary = viewer.print_document()?;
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
