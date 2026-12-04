//! Native Windows common dialogs: Open `.rpt` (`GetOpenFileNameW`), Save PDF
//! (`GetSaveFileNameW`), and Print (`PrintDlgW`).

#![cfg(windows)]

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{GlobalFree, HWND};
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, PrintDlgW, DEVNAMES, OFN_FILEMUSTEXIST, OFN_HIDEREADONLY,
    OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW, PD_ALLPAGES, PD_NOSELECTION,
    PD_PAGENUMS, PD_RETURNDEFAULT, PRINTDLGW,
};

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Result of the native Windows Print dialog (`PrintDlgW`).
#[derive(Debug, Clone)]
pub struct PrintChoice {
    /// Selected Windows printer name (if returned by `DEVNAMES`).
    pub printer_name: Option<String>,
    /// Number of copies requested (`>= 1`).
    pub copies: u16,
    /// Optional 1-based inclusive page range (`None` = all pages).
    pub page_range: Option<RangeInclusive<usize>>,
}

/// Show the native Windows File Open dialog filtered to `.rpt` files.
pub fn open_rpt_dialog(hwnd: HWND) -> Option<PathBuf> {
    let filter: Vec<u16> = "Crystal Reports (*.rpt)\0*.rpt\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let title = wide_z("Open Crystal Report (.rpt)");
    let mut file_buf = vec![0u16; 1024];

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_HIDEREADONLY,
        ..Default::default()
    };

    if unsafe { GetOpenFileNameW(&mut ofn) }.as_bool() {
        let end = file_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(file_buf.len());
        let path = String::from_utf16_lossy(&file_buf[..end]);
        (!path.is_empty()).then(|| PathBuf::from(path))
    } else {
        None
    }
}

/// Show the native Windows Save As dialog for exporting a `.pdf` file.
pub fn save_pdf_dialog(hwnd: HWND, suggested: &Path) -> Option<PathBuf> {
    let filter: Vec<u16> = "PDF Document (*.pdf)\0*.pdf\0All Files (*.*)\0*.*\0\0"
        .encode_utf16()
        .collect();
    let def_ext = wide_z("pdf");
    let title = wide_z("Export Report to PDF");
    let mut file_buf = vec![0u16; 1024];
    let suggested_w: Vec<u16> = suggested.to_string_lossy().encode_utf16().collect();
    let copy_len = suggested_w.len().min(file_buf.len() - 1);
    file_buf[..copy_len].copy_from_slice(&suggested_w[..copy_len]);

    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: hwnd,
        lpstrFilter: PCWSTR(filter.as_ptr()),
        nFilterIndex: 1,
        lpstrFile: PWSTR(file_buf.as_mut_ptr()),
        nMaxFile: file_buf.len() as u32,
        lpstrTitle: PCWSTR(title.as_ptr()),
        lpstrDefExt: PCWSTR(def_ext.as_ptr()),
        Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
        ..Default::default()
    };

    if unsafe { GetSaveFileNameW(&mut ofn) }.as_bool() {
        let end = file_buf
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(file_buf.len());
        let path = String::from_utf16_lossy(&file_buf[..end]);
        (!path.is_empty()).then(|| PathBuf::from(path))
    } else {
        None
    }
}

/// Show the native Windows Print dialog allowing the user to pick a printer, copies, and page range.
pub fn print_dialog(hwnd: HWND, total_pages: usize) -> Option<PrintChoice> {
    let max_p = total_pages.clamp(1, u16::MAX as usize) as u16;
    let mut pd = PRINTDLGW {
        lStructSize: std::mem::size_of::<PRINTDLGW>() as u32,
        hwndOwner: hwnd,
        Flags: PD_ALLPAGES | PD_NOSELECTION,
        nFromPage: 1,
        nToPage: max_p,
        nMinPage: 1,
        nMaxPage: max_p,
        nCopies: 1,
        ..Default::default()
    };
    let _ = PD_RETURNDEFAULT; // keep dialog interactive
    if !unsafe { PrintDlgW(&mut pd) }.as_bool() {
        return None;
    }

    let mut printer_name = None;
    if !pd.hDevNames.is_invalid() {
        let ptr = unsafe { GlobalLock(pd.hDevNames) } as *const DEVNAMES;
        if !ptr.is_null() {
            let dn = unsafe { *ptr };
            let base = ptr.cast::<u16>();
            let dev_ptr = unsafe { base.add(dn.wDeviceOffset as usize) };
            let mut len = 0usize;
            while unsafe { *dev_ptr.add(len) } != 0 && len < 512 {
                len += 1;
            }
            let slice = unsafe { std::slice::from_raw_parts(dev_ptr, len) };
            let name = String::from_utf16_lossy(slice);
            if !name.is_empty() {
                printer_name = Some(name);
            }
            let _ = unsafe { GlobalUnlock(pd.hDevNames) };
        }
        let _ = unsafe { GlobalFree(Some(pd.hDevNames)) };
    }
    if !pd.hDevMode.is_invalid() {
        let _ = unsafe { GlobalFree(Some(pd.hDevMode)) };
    }

    let page_range = if (pd.Flags & PD_PAGENUMS).0 != 0 {
        let lo = (pd.nFromPage as usize).max(1);
        let hi = (pd.nToPage as usize).max(lo);
        Some(lo..=hi)
    } else {
        None
    };

    Some(PrintChoice {
        printer_name,
        copies: pd.nCopies.max(1),
        page_range,
    })
}
