//! # rpt-render-winprint — native Windows GDI printing [`PageBackend`] & offscreen renderer
//!
//! Renders a [`rpt_pages::PagedDocument`] directly to any Windows printer through the Win32 GDI
//! Print Spooler (`CreateDCW` / `StartDocW` / `StartPage` / `EndPage` / `EndDoc`) — supporting
//! default or named printers, print-to-file (e.g. `Microsoft Print to PDF`), copies, page ranges,
//! and exact physical twip-to-device-pixel scaling.
//!
//! Also exposes [`paint_page_to_hdc`] (for direct Win32 window `WM_PAINT` rendering) and
//! [`render_page_to_rgba`] (offscreen `CreateDIBSection` rasterization for desktop previews and
//! automated GDI testing without a physical printer).
//!
//! ## Platform support
//!
//! On **Windows**, this crate links the OS-provided `gdi32.dll` and `winspool.drv` through the
//! official `windows` crate. On non-Windows targets, it compiles cleanly with the identical public
//! API so workspace `--all-features` CI stays green, while Windows spooler/GDI calls return
//! [`WinPrintError::UnsupportedPlatform`].

#[cfg(windows)]
mod gdi;

#[cfg(windows)]
pub use gdi::paint_page_to_hdc;

use rpt_pages::{PageBackend, PagedDocument};
use std::ops::RangeInclusive;
use std::path::PathBuf;

/// Physical twip-to-device-pixel mapping for a target Windows `HDC`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceMetrics {
    /// Horizontal device resolution in dots per inch (`LOGPIXELSX`).
    pub dpi_x: u32,
    /// Vertical device resolution in dots per inch (`LOGPIXELSY`).
    pub dpi_y: u32,
    /// Hardware unprintable left margin in device pixels (`PHYSICALOFFSETX`).
    pub offset_x: i32,
    /// Hardware unprintable top margin in device pixels (`PHYSICALOFFSETY`).
    pub offset_y: i32,
}

impl DeviceMetrics {
    /// Convert a physical-page horizontal coordinate in twips to a device pixel coordinate.
    #[inline]
    pub fn x_px(self, twips: i32) -> i32 {
        ((twips as f64 / 1440.0) * self.dpi_x as f64).round() as i32 - self.offset_x
    }

    /// Convert a physical-page vertical coordinate in twips to a device pixel coordinate.
    #[inline]
    pub fn y_px(self, twips: i32) -> i32 {
        ((twips as f64 / 1440.0) * self.dpi_y as f64).round() as i32 - self.offset_y
    }

    /// Convert a horizontal distance in twips to device pixels (without offset subtraction).
    #[inline]
    pub fn scale_len_x(self, twips: i32) -> i32 {
        ((twips as f64 / 1440.0) * self.dpi_x as f64).round() as i32
    }

    /// Convert a vertical distance in twips to device pixels (without offset subtraction).
    #[inline]
    pub fn scale_len_y(self, twips: i32) -> i32 {
        ((twips as f64 / 1440.0) * self.dpi_y as f64).round() as i32
    }
}

/// Options controlling a [`WinPrintBackend`] print job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WinPrintOptions {
    /// Target Windows printer name (e.g. `"Microsoft Print to PDF"`). `None` selects the Windows
    /// default printer.
    pub printer_name: Option<String>,
    /// Spooler document title shown in the Windows print queue.
    pub job_name: String,
    /// Optional output file path (`DOCINFOW.lpszOutput`), used for print-to-file drivers such as
    /// `"Microsoft Print to PDF"`.
    pub output_file: Option<PathBuf>,
    /// Number of collated copies to emit (`>= 1`).
    pub copies: u16,
    /// Optional 1-based inclusive page range (e.g. `Some(1..=3)`). `None` prints every page.
    pub page_range: Option<RangeInclusive<usize>>,
}

impl Default for WinPrintOptions {
    fn default() -> Self {
        Self {
            printer_name: None,
            job_name: "rpt-rs Document".to_string(),
            output_file: None,
            copies: 1,
            page_range: None,
        }
    }
}

/// Summary returned by [`WinPrintBackend::render`] after spooling completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrintSummary {
    /// The Windows printer name that received the job.
    pub printer_name: String,
    /// Number of pages printed per copy.
    pub pages_printed: usize,
    /// Number of copies emitted.
    pub copies: u16,
    /// Horizontal printer DPI (`LOGPIXELSX`).
    pub dpi_x: u32,
    /// Vertical printer DPI (`LOGPIXELSY`).
    pub dpi_y: u32,
}

/// One printer installed in the Windows Print Spooler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrinterInfo {
    /// Printer name (passed to [`WinPrintOptions::printer_name`]).
    pub name: String,
    /// Driver name (when reported).
    pub driver: String,
    /// Port name (when reported).
    pub port: String,
    /// `true` if this printer is currently the Windows default printer.
    pub is_default: bool,
}

/// An offscreen-rasterized RGBA8 page produced by [`render_page_to_rgba`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgbaPage {
    /// Pixel width.
    pub width: u32,
    /// Pixel height.
    pub height: u32,
    /// Row-major `RGBA8` pixel data (`width * height * 4` bytes).
    pub rgba: Vec<u8>,
}

/// Failure during Windows printer enumeration, GDI rendering, or spooling.
#[derive(Debug, thiserror::Error)]
pub enum WinPrintError {
    /// No default printer is configured and no explicit printer name was supplied.
    #[error("no default Windows printer is configured")]
    NoDefaultPrinter,
    /// Requested page index is outside the document's pages.
    #[error("page {requested} is out of range for a {total}-page document")]
    InvalidPageRange {
        /// 1-based page number requested.
        requested: usize,
        /// Total page count in the document.
        total: usize,
    },
    /// A Win32 GDI or Print Spooler call failed.
    #[error("Windows print/GDI error: {0}")]
    Gdi(String),
    /// Native Windows printing is only available on Windows.
    #[error("native Windows printing is only supported on Windows")]
    UnsupportedPlatform,
}

/// Resolve the 0-based page indices selected by `page_range` for a document of `total_pages`.
pub(crate) fn resolve_page_indices(
    total_pages: usize,
    page_range: Option<&RangeInclusive<usize>>,
) -> Result<Vec<usize>, WinPrintError> {
    if total_pages == 0 {
        return Ok(Vec::new());
    }
    match page_range {
        None => Ok((0..total_pages).collect()),
        Some(range) => {
            let start = *range.start();
            let end = *range.end();
            if start == 0 || start > total_pages || end < start {
                return Err(WinPrintError::InvalidPageRange {
                    requested: start,
                    total: total_pages,
                });
            }
            let clamped_end = end.min(total_pages);
            Ok(((start - 1)..clamped_end).collect())
        }
    }
}

/// Query the current Windows default printer name, or `Ok(None)` if none is configured.
///
/// # Errors
///
/// - [`WinPrintError::Gdi`] if the spooler fails unexpectedly.
/// - [`WinPrintError::UnsupportedPlatform`] on non-Windows targets.
pub fn default_printer() -> Result<Option<String>, WinPrintError> {
    #[cfg(windows)]
    {
        use windows::core::PWSTR;
        use windows::Win32::Graphics::Printing::GetDefaultPrinterW;
        let mut len = 0u32;
        let _ = unsafe { GetDefaultPrinterW(None, &mut len) };
        if len == 0 {
            return Ok(None);
        }
        let mut buf = vec![0u16; len as usize];
        let ok = unsafe { GetDefaultPrinterW(Some(PWSTR(buf.as_mut_ptr())), &mut len) };
        if !ok.as_bool() {
            return Ok(None);
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let name = String::from_utf16_lossy(&buf[..end]);
        Ok((!name.is_empty()).then_some(name))
    }
    #[cfg(not(windows))]
    {
        Err(WinPrintError::UnsupportedPlatform)
    }
}

/// Enumerate local and network printers registered in the Windows Print Spooler.
///
/// # Errors
///
/// - [`WinPrintError::Gdi`] if `EnumPrintersW` fails.
/// - [`WinPrintError::UnsupportedPlatform`] on non-Windows targets.
pub fn list_printers() -> Result<Vec<PrinterInfo>, WinPrintError> {
    #[cfg(windows)]
    {
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::Printing::{
            EnumPrintersW, PRINTER_ENUM_CONNECTIONS, PRINTER_ENUM_LOCAL, PRINTER_INFO_2W,
        };
        let def = default_printer()?.unwrap_or_default();
        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let mut needed = 0u32;
        let mut returned = 0u32;
        let _ =
            unsafe { EnumPrintersW(flags, PCWSTR::null(), 2, None, &mut needed, &mut returned) };
        if needed == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; needed as usize];
        unsafe {
            EnumPrintersW(
                flags,
                PCWSTR::null(),
                2,
                Some(&mut buf),
                &mut needed,
                &mut returned,
            )
        }
        .map_err(|e| WinPrintError::Gdi(format!("EnumPrintersW failed: {e}")))?;

        let infos = unsafe {
            std::slice::from_raw_parts(buf.as_ptr().cast::<PRINTER_INFO_2W>(), returned as usize)
        };
        let mut out = Vec::with_capacity(infos.len());
        for info in infos {
            let name = unsafe { info.pPrinterName.to_string() }.unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let driver = unsafe { info.pDriverName.to_string() }.unwrap_or_default();
            let port = unsafe { info.pPortName.to_string() }.unwrap_or_default();
            let is_default = !def.is_empty() && name.eq_ignore_ascii_case(&def);
            out.push(PrinterInfo {
                name,
                driver,
                port,
                is_default,
            });
        }
        Ok(out)
    }
    #[cfg(not(windows))]
    {
        Err(WinPrintError::UnsupportedPlatform)
    }
}

/// Rasterize one page (0-based `page_index`) of `doc` to an in-memory RGBA8 image at `dpi` using
/// the native Win32 GDI renderer.
///
/// # Errors
///
/// - [`WinPrintError::InvalidPageRange`] if `page_index >= doc.pages.len()`.
/// - [`WinPrintError::Gdi`] if the offscreen DIB or memory DC cannot be allocated.
/// - [`WinPrintError::UnsupportedPlatform`] on non-Windows targets.
pub fn render_page_to_rgba(
    doc: &PagedDocument,
    page_index: usize,
    dpi: u32,
) -> Result<RgbaPage, WinPrintError> {
    #[cfg(windows)]
    {
        gdi::render_page_to_rgba(doc, page_index, dpi)
    }
    #[cfg(not(windows))]
    {
        let _ = (doc, page_index, dpi);
        Err(WinPrintError::UnsupportedPlatform)
    }
}

/// Native Windows GDI printing [`PageBackend`].
#[derive(Debug, Default, Clone, Copy)]
pub struct WinPrintBackend;

impl PageBackend for WinPrintBackend {
    type Output = Result<PrintSummary, WinPrintError>;
    type Options = WinPrintOptions;

    fn render(&self, doc: &PagedDocument, opts: &Self::Options) -> Self::Output {
        let indices = resolve_page_indices(doc.pages.len(), opts.page_range.as_ref())?;
        let copies = opts.copies.max(1);
        #[cfg(windows)]
        {
            use windows::core::PCWSTR;
            use windows::Win32::Graphics::Gdi::{
                CreateDCW, DeleteDC, GetDeviceCaps, LOGPIXELSX, LOGPIXELSY, PHYSICALOFFSETX,
                PHYSICALOFFSETY,
            };
            use windows::Win32::Storage::Xps::{
                AbortDoc, EndDoc, EndPage, StartDocW, StartPage, DOCINFOW,
            };

            let printer_name = match &opts.printer_name {
                Some(name) if !name.trim().is_empty() => name.clone(),
                _ => default_printer()?.ok_or(WinPrintError::NoDefaultPrinter)?,
            };
            if indices.is_empty() {
                return Ok(PrintSummary {
                    printer_name,
                    pages_printed: 0,
                    copies,
                    dpi_x: 0,
                    dpi_y: 0,
                });
            }

            let wide_driver: Vec<u16> = "WINSPOOL\0".encode_utf16().collect();
            let wide_printer: Vec<u16> = printer_name
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let hdc = unsafe {
                CreateDCW(
                    PCWSTR(wide_driver.as_ptr()),
                    PCWSTR(wide_printer.as_ptr()),
                    PCWSTR::null(),
                    None,
                )
            };
            if hdc.is_invalid() {
                return Err(WinPrintError::Gdi(format!(
                    "CreateDCW failed for printer {printer_name:?}"
                )));
            }

            let metrics = DeviceMetrics {
                dpi_x: unsafe { GetDeviceCaps(Some(hdc), LOGPIXELSX) }.max(1) as u32,
                dpi_y: unsafe { GetDeviceCaps(Some(hdc), LOGPIXELSY) }.max(1) as u32,
                offset_x: unsafe { GetDeviceCaps(Some(hdc), PHYSICALOFFSETX) },
                offset_y: unsafe { GetDeviceCaps(Some(hdc), PHYSICALOFFSETY) },
            };

            let wide_job: Vec<u16> = opts
                .job_name
                .encode_utf16()
                .chain(std::iter::once(0))
                .collect();
            let wide_out: Option<Vec<u16>> = opts.output_file.as_ref().map(|p| {
                p.to_string_lossy()
                    .encode_utf16()
                    .chain(std::iter::once(0))
                    .collect()
            });
            let doc_info = DOCINFOW {
                cbSize: std::mem::size_of::<DOCINFOW>() as i32,
                lpszDocName: PCWSTR(wide_job.as_ptr()),
                lpszOutput: wide_out
                    .as_ref()
                    .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr())),
                lpszDatatype: PCWSTR::null(),
                fwType: 0,
            };

            let job_id = unsafe { StartDocW(hdc, &doc_info) };
            if job_id <= 0 {
                unsafe {
                    let _ = DeleteDC(hdc);
                }
                return Err(WinPrintError::Gdi(format!(
                    "StartDocW failed for printer {printer_name:?}"
                )));
            }

            for _ in 0..copies {
                for &idx in &indices {
                    let page = &doc.pages[idx];
                    if unsafe { StartPage(hdc) } <= 0 {
                        unsafe {
                            let _ = AbortDoc(hdc);
                            let _ = DeleteDC(hdc);
                        }
                        return Err(WinPrintError::Gdi(format!(
                            "StartPage failed on page {}",
                            idx + 1
                        )));
                    }
                    gdi::paint_page_to_hdc(hdc, page, &doc.assets, metrics);
                    if unsafe { EndPage(hdc) } <= 0 {
                        unsafe {
                            let _ = AbortDoc(hdc);
                            let _ = DeleteDC(hdc);
                        }
                        return Err(WinPrintError::Gdi(format!(
                            "EndPage failed on page {}",
                            idx + 1
                        )));
                    }
                }
            }

            let ended = unsafe { EndDoc(hdc) };
            unsafe {
                let _ = DeleteDC(hdc);
            }
            if ended <= 0 {
                return Err(WinPrintError::Gdi("EndDoc failed".into()));
            }

            Ok(PrintSummary {
                printer_name,
                pages_printed: indices.len(),
                copies,
                dpi_x: metrics.dpi_x,
                dpi_y: metrics.dpi_y,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (doc, indices, copies);
            Err(WinPrintError::UnsupportedPlatform)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rpt_model::{Color, Rect, Twips};
    use rpt_pages::{
        DrawOp, EllipseOp, Fill, FontSpec, LineOp, LineStyle, Page, PageSize, Point, PolygonOp,
        RectOp, Stroke, TextAlign, TextRun,
    };

    #[test]
    fn device_metrics_maps_twips_to_pixels_with_offset() {
        let m = DeviceMetrics {
            dpi_x: 300,
            dpi_y: 600,
            offset_x: 25,
            offset_y: 50,
        };
        // 1 inch = 1440 twips → 300px - 25 = 275; 600px - 50 = 550.
        assert_eq!(m.x_px(1440), 275);
        assert_eq!(m.y_px(1440), 550);
        assert_eq!(m.scale_len_x(1440), 300);
        assert_eq!(m.scale_len_y(1440), 600);
    }

    #[test]
    fn page_range_resolution_validates_and_clamps() {
        assert_eq!(resolve_page_indices(5, None).unwrap(), vec![0, 1, 2, 3, 4]);
        assert_eq!(
            resolve_page_indices(5, Some(&(2..=4))).unwrap(),
            vec![1, 2, 3]
        );
        assert_eq!(
            resolve_page_indices(3, Some(&(2..=99))).unwrap(),
            vec![1, 2]
        );
        assert!(resolve_page_indices(3, Some(&(0..=2))).is_err());
        assert!(resolve_page_indices(3, Some(&(4..=5))).is_err());
        assert_eq!(resolve_page_indices(0, None).unwrap(), Vec::<usize>::new());
    }

    #[cfg(windows)]
    #[test]
    fn windows_spooler_enumerates_printers() {
        let _printers = list_printers().expect("EnumPrintersW succeeds on Windows");
        let _default = default_printer().expect("GetDefaultPrinterW succeeds on Windows");
    }

    #[cfg(windows)]
    #[test]
    fn offscreen_gdi_renders_shapes_and_text_onto_white_page() {
        let mut page = Page::new(
            1,
            PageSize {
                width: Twips(2880),  // 2 inches = 192 px @ 96 DPI
                height: Twips(2880), // 2 inches = 192 px @ 96 DPI
            },
        );
        page.push(DrawOp::Rect(RectOp {
            bounds: Rect {
                left: Twips(144),
                top: Twips(144),
                width: Twips(1440),
                height: Twips(720),
            },
            fill: Some(Fill::Solid(Color {
                a: 255,
                r: 220,
                g: 40,
                b: 40,
            })),
            stroke: Some(Stroke {
                color: Color {
                    a: 255,
                    r: 0,
                    g: 0,
                    b: 0,
                },
                width: Twips(20),
                style: LineStyle::Single,
            }),
            corner_radius: Twips(0),
            source: None,
        }));
        page.push(DrawOp::Ellipse(EllipseOp {
            bounds: Rect {
                left: Twips(1600),
                top: Twips(144),
                width: Twips(720),
                height: Twips(720),
            },
            fill: Some(Fill::Solid(Color {
                a: 255,
                r: 30,
                g: 120,
                b: 220,
            })),
            stroke: None,
            source: None,
        }));
        page.push(DrawOp::Line(LineOp {
            from: Point::new(144, 1000),
            to: Point::new(2400, 1000),
            stroke: Stroke {
                color: Color {
                    a: 255,
                    r: 0,
                    g: 140,
                    b: 0,
                },
                width: Twips(30),
                style: LineStyle::Double,
            },
            source: None,
        }));
        page.push(DrawOp::Polygon(PolygonOp {
            points: vec![
                Point::new(200, 1400),
                Point::new(600, 1200),
                Point::new(1000, 1400),
            ],
            closed: true,
            fill: Some(Fill::Solid(Color {
                a: 255,
                r: 240,
                g: 200,
                b: 20,
            })),
            stroke: None,
            source: None,
        }));
        page.push(DrawOp::Text(TextRun {
            bounds: Rect {
                left: Twips(144),
                top: Twips(1600),
                width: Twips(2400),
                height: Twips(300),
            },
            text: "Win32 GDI Print Test".into(),
            font: FontSpec {
                family: "Arial".into(),
                size_pt: 12.0,
                bold: true,
                ..FontSpec::default()
            },
            color: Color {
                a: 255,
                r: 0,
                g: 0,
                b: 0,
            },
            align: TextAlign::Left,
            rotation: 0.0,
            metrics: None,
            character_spacing: Twips(0),
            source: None,
        }));

        let doc = PagedDocument {
            pages: vec![page],
            ..PagedDocument::default()
        };
        let img = render_page_to_rgba(&doc, 0, 96).expect("offscreen GDI render succeeds");
        assert_eq!(img.width, 192);
        assert_eq!(img.height, 192);
        assert_eq!(img.rgba.len(), 192 * 192 * 4);

        // Verify red rectangle pixel at interior (x=48, y=32).
        let idx = (32 * 192 + 48) * 4;
        assert_eq!(
            &img.rgba[idx..idx + 3],
            &[220, 40, 40],
            "red rect painted into DIB"
        );
        // Verify non-white text ink exists in the text band (y in 105..135).
        let dark_text_pixels = (105..135)
            .flat_map(|y| (10..180).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let i = (y * 192 + x) * 4;
                img.rgba[i] < 100 && img.rgba[i + 1] < 100 && img.rgba[i + 2] < 100
            })
            .count();
        assert!(
            dark_text_pixels > 40,
            "expected rendered text pixels, found {dark_text_pixels}"
        );
    }
}
