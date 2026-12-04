//! # rpt-text-directwrite — native Windows DirectWrite [`TextLayout`]
//!
//! Implements [`rpt_pages::TextLayout`] on top of Windows **DirectWrite** (`dwrite.dll`), giving
//! `rpt-layout` native Windows font resolution, glyph advances, Unicode/CJK/RTL line-breaking,
//! vertical font metrics (`ascent` / `descent` / `lineGap`), and per-character glyph-coverage
//! checks (`IDWriteFont::HasCharacter`).
//!
//! ## Platform support
//!
//! On **Windows**, [`DirectWriteLayout::new`] initializes a shared DirectWrite factory
//! (`DWRITE_FACTORY_TYPE_SHARED`) and system font collection, supporting both subpixel
//! [`MeasuringMode::Natural`] and GDI-compatible [`MeasuringMode::GdiClassic`] advances.
//!
//! On non-Windows targets, this crate compiles with the identical public API (keeping workspace
//! `--all-features` builds green on Linux/macOS CI), and [`DirectWriteLayout::new`] returns
//! [`DirectWriteError::UnsupportedPlatform`].

use rpt_pages::{FontSpec, TextLayout, TWIPS_PER_PT};

#[cfg(windows)]
use std::cell::RefCell;
#[cfg(windows)]
use std::collections::HashMap;

/// DirectWrite operates in device-independent pixels (DIPs = 1/96 inch).
/// One inch = 1,440 twips = 96 DIPs → **1 DIP = 15 twips** exact.
pub const TWIPS_PER_DIP: f64 = 15.0;

/// Points to DirectWrite DIPs (`96 / 72 = 4 / 3`).
pub const DIPS_PER_PT: f64 = 96.0 / 72.0;

/// Convert a typographic point size to DirectWrite DIPs.
#[inline]
pub fn pt_to_dip(pt: f32) -> f32 {
    (pt.max(1.0) as f64 * DIPS_PER_PT) as f32
}

/// Convert a DirectWrite DIP measurement to twips.
#[inline]
pub fn dip_to_twips(dip: f32) -> f64 {
    dip as f64 * TWIPS_PER_DIP
}

/// Convert twips to DirectWrite DIPs.
#[inline]
pub fn twips_to_dip(twips: f64) -> f32 {
    (twips / TWIPS_PER_DIP) as f32
}

/// How DirectWrite measures glyph advances.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MeasuringMode {
    /// Device-independent subpixel metrics (`CreateTextLayout`). Best for high-DPI PDF/Direct2D.
    #[default]
    Natural,
    /// Classic GDI-compatible integer-grid metrics (`CreateGdiCompatibleTextLayout`, 96 DPI).
    /// Closest match to legacy Windows GDI `GetTextExtentPoint32W` / `GetCharWidthW`.
    GdiClassic,
}

/// Error returned when initializing DirectWrite.
#[derive(Debug, thiserror::Error)]
pub enum DirectWriteError {
    /// A DirectWrite COM call returned a failing `HRESULT`.
    #[error("DirectWrite error: {0}")]
    Com(String),
    /// DirectWrite is only available on Windows.
    #[error("DirectWrite text layout is only supported on Windows")]
    UnsupportedPlatform,
}

#[cfg(windows)]
#[derive(Clone, PartialEq, Eq, Hash)]
struct FontKey {
    family: String,
    size_bits: u32,
    bold: bool,
    italic: bool,
    wrap: bool,
}

#[cfg(windows)]
impl FontKey {
    fn new(font: &FontSpec, wrap: bool) -> Self {
        Self {
            family: font.family.clone(),
            size_bits: font.size_pt.to_bits(),
            bold: font.bold,
            italic: font.italic,
            wrap,
        }
    }
}

/// Native Windows DirectWrite implementation of [`rpt_pages::TextLayout`].
///
/// Single-threaded (holds internal `RefCell` caches for `IDWriteTextFormat` objects and resolved
/// vertical font metrics, mirroring `rpt_text::CosmicLayout`). Inject into layout via
/// `rpt_layout::layout_with`.
pub struct DirectWriteLayout {
    mode: MeasuringMode,
    locale: String,
    #[cfg(windows)]
    factory: windows::Win32::Graphics::DirectWrite::IDWriteFactory,
    #[cfg(windows)]
    fonts: windows::Win32::Graphics::DirectWrite::IDWriteFontCollection,
    #[cfg(windows)]
    formats: RefCell<HashMap<FontKey, windows::Win32::Graphics::DirectWrite::IDWriteTextFormat>>,
    #[cfg(windows)]
    metrics_cache: RefCell<HashMap<FontKey, (f64, f64)>>,
}

impl std::fmt::Debug for DirectWriteLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectWriteLayout")
            .field("mode", &self.mode)
            .field("locale", &self.locale)
            .finish()
    }
}

impl DirectWriteLayout {
    /// Initialize a DirectWrite [`TextLayout`] using [`MeasuringMode::Natural`] and the `en-US`
    /// fallback locale.
    ///
    /// # Errors
    ///
    /// - [`DirectWriteError::Com`] if `DWriteCreateFactory` or `GetSystemFontCollection` fails.
    /// - [`DirectWriteError::UnsupportedPlatform`] on non-Windows targets.
    pub fn new() -> Result<Self, DirectWriteError> {
        Self::with_options(MeasuringMode::Natural, "en-US")
    }

    /// Initialize a DirectWrite [`TextLayout`] with an explicit [`MeasuringMode`] and BCP-47
    /// locale tag (e.g. `"en-US"`, `"ja-JP"`).
    ///
    /// # Errors
    ///
    /// - [`DirectWriteError::Com`] if `DWriteCreateFactory` or `GetSystemFontCollection` fails.
    /// - [`DirectWriteError::UnsupportedPlatform`] on non-Windows targets.
    pub fn with_options(
        mode: MeasuringMode,
        locale: impl Into<String>,
    ) -> Result<Self, DirectWriteError> {
        let locale = locale.into();
        #[cfg(windows)]
        {
            use windows::Win32::Graphics::DirectWrite::{
                DWriteCreateFactory, IDWriteFactory, DWRITE_FACTORY_TYPE_SHARED,
            };
            // SAFETY: `DWriteCreateFactory` is a documented Win32 DirectWrite entry point that
            // returns an owning `IDWriteFactory` COM interface when `S_OK`.
            let factory: IDWriteFactory =
                unsafe { DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED) }
                    .map_err(|e| DirectWriteError::Com(e.to_string()))?;
            let mut collection = None;
            // SAFETY: `collection` is a valid out-pointer to `Option<IDWriteFontCollection>`.
            unsafe { factory.GetSystemFontCollection(&mut collection, false) }
                .map_err(|e| DirectWriteError::Com(e.to_string()))?;
            let fonts = collection.ok_or_else(|| {
                DirectWriteError::Com("GetSystemFontCollection returned null".into())
            })?;
            Ok(Self {
                mode,
                locale,
                factory,
                fonts,
                formats: RefCell::new(HashMap::new()),
                metrics_cache: RefCell::new(HashMap::new()),
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (mode, locale);
            Err(DirectWriteError::UnsupportedPlatform)
        }
    }

    /// The configured [`MeasuringMode`].
    pub fn measuring_mode(&self) -> MeasuringMode {
        self.mode
    }

    /// Enumerate the localized family names installed in the Windows system font collection.
    pub fn list_font_families(&self) -> Vec<String> {
        #[cfg(windows)]
        {
            let count = unsafe { self.fonts.GetFontFamilyCount() };
            let mut names = Vec::with_capacity(count as usize);
            for i in 0..count {
                // SAFETY: `i < count` from `GetFontFamilyCount()`.
                let Ok(family) = (unsafe { self.fonts.GetFontFamily(i) }) else {
                    continue;
                };
                // SAFETY: `family` is a valid `IDWriteFontFamily`.
                let Ok(localized) = (unsafe { family.GetFamilyNames() }) else {
                    continue;
                };
                if let Some(name) = read_localized_name(&localized, &self.locale) {
                    names.push(name);
                }
            }
            names
        }
        #[cfg(not(windows))]
        {
            Vec::new()
        }
    }
}

/// Map a [`FontSpec`] family name to a canonical Windows fallback when empty.
fn effective_family(family: &str) -> &str {
    let f = family.trim();
    if f.is_empty() {
        "Arial"
    } else {
        f
    }
}

#[cfg(windows)]
fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn read_localized_name(
    names: &windows::Win32::Graphics::DirectWrite::IDWriteLocalizedStrings,
    locale: &str,
) -> Option<String> {
    use windows::core::PCWSTR;
    let wide_loc = to_wide_null(locale);
    let mut index = 0u32;
    let mut exists = windows::core::BOOL(0);
    // SAFETY: `wide_loc` is NUL-terminated; out-pointers are valid locals.
    let found = unsafe { names.FindLocaleName(PCWSTR(wide_loc.as_ptr()), &mut index, &mut exists) }
        .is_ok()
        && exists.as_bool();
    if !found {
        index = 0;
    }
    // SAFETY: `index` is valid when `GetCount() > 0`.
    let count = unsafe { names.GetCount() };
    if count == 0 || index >= count {
        return None;
    }
    // SAFETY: `index < count`.
    let len = unsafe { names.GetStringLength(index) }.ok()? as usize;
    let mut buf = vec![0u16; len + 1];
    // SAFETY: `buf` has space for `len + 1` UTF-16 code units including NUL.
    unsafe { names.GetString(index, &mut buf) }.ok()?;
    Some(String::from_utf16_lossy(&buf[..len]))
}

#[cfg(windows)]
impl DirectWriteLayout {
    fn resolve_dwrite_font(
        &self,
        font: &FontSpec,
    ) -> Option<windows::Win32::Graphics::DirectWrite::IDWriteFont> {
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::DirectWrite::{
            DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL,
        };
        let wide_family = to_wide_null(effective_family(&font.family));
        let mut index = 0u32;
        let mut exists = windows::core::BOOL(0);
        // SAFETY: `wide_family` is NUL-terminated; out-pointers are valid stack locals.
        unsafe {
            self.fonts
                .FindFamilyName(PCWSTR(wide_family.as_ptr()), &mut index, &mut exists)
        }
        .ok()?;
        if !exists.as_bool() {
            return None;
        }
        // SAFETY: `exists` is true, so `index` is within the font collection bounds.
        let family = unsafe { self.fonts.GetFontFamily(index) }.ok()?;
        let weight = if font.bold {
            DWRITE_FONT_WEIGHT_BOLD
        } else {
            DWRITE_FONT_WEIGHT_NORMAL
        };
        let style = if font.italic {
            DWRITE_FONT_STYLE_ITALIC
        } else {
            DWRITE_FONT_STYLE_NORMAL
        };
        // SAFETY: `family` is a valid COM interface.
        unsafe { family.GetFirstMatchingFont(weight, DWRITE_FONT_STRETCH_NORMAL, style) }.ok()
    }

    fn text_format(
        &self,
        font: &FontSpec,
        wrap: bool,
    ) -> Option<windows::Win32::Graphics::DirectWrite::IDWriteTextFormat> {
        use windows::core::PCWSTR;
        use windows::Win32::Graphics::DirectWrite::{
            DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_ITALIC, DWRITE_FONT_STYLE_NORMAL,
            DWRITE_FONT_WEIGHT_BOLD, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_WORD_WRAPPING_NO_WRAP,
            DWRITE_WORD_WRAPPING_WRAP,
        };
        let key = FontKey::new(font, wrap);
        if let Some(cached) = self.formats.borrow().get(&key) {
            return Some(cached.clone());
        }
        let wide_family = to_wide_null(effective_family(&font.family));
        let wide_locale = to_wide_null(&self.locale);
        let weight = if font.bold {
            DWRITE_FONT_WEIGHT_BOLD
        } else {
            DWRITE_FONT_WEIGHT_NORMAL
        };
        let style = if font.italic {
            DWRITE_FONT_STYLE_ITALIC
        } else {
            DWRITE_FONT_STYLE_NORMAL
        };
        let size_dip = pt_to_dip(font.size_pt);
        // SAFETY: `wide_family` and `wide_locale` are NUL-terminated UTF-16 buffers.
        let fmt = unsafe {
            self.factory.CreateTextFormat(
                PCWSTR(wide_family.as_ptr()),
                &self.fonts,
                weight,
                style,
                DWRITE_FONT_STRETCH_NORMAL,
                size_dip,
                PCWSTR(wide_locale.as_ptr()),
            )
        }
        .ok()?;
        let wrapping = if wrap {
            DWRITE_WORD_WRAPPING_WRAP
        } else {
            DWRITE_WORD_WRAPPING_NO_WRAP
        };
        // SAFETY: `fmt` is a valid `IDWriteTextFormat`.
        let _ = unsafe { fmt.SetWordWrapping(wrapping) };
        self.formats.borrow_mut().insert(key, fmt.clone());
        Some(fmt)
    }

    fn create_layout(
        &self,
        utf16: &[u16],
        font: &FontSpec,
        max_width_dip: f32,
        wrap: bool,
    ) -> Option<windows::Win32::Graphics::DirectWrite::IDWriteTextLayout> {
        let fmt = self.text_format(font, wrap)?;
        match self.mode {
            MeasuringMode::Natural => {
                // SAFETY: `utf16` slice pointer + length are valid for the call; `fmt` is valid.
                unsafe {
                    self.factory
                        .CreateTextLayout(utf16, &fmt, max_width_dip, f32::MAX)
                }
                .ok()
            }
            MeasuringMode::GdiClassic => {
                // SAFETY: `utf16` slice pointer + length are valid; 1.0 DIP/px = 96 DPI classic GDI.
                unsafe {
                    self.factory.CreateGdiCompatibleTextLayout(
                        utf16,
                        &fmt,
                        max_width_dip,
                        f32::MAX,
                        1.0,
                        None,
                        false,
                    )
                }
                .ok()
            }
        }
    }

    fn line_metrics(&self, font: &FontSpec) -> (f64, f64) {
        let key = FontKey::new(font, false);
        if let Some(&cached) = self.metrics_cache.borrow().get(&key) {
            return cached;
        }
        let metrics = self
            .resolve_dwrite_font(font)
            .and_then(|dw_font| {
                let mut m = Default::default();
                // SAFETY: `m` is a valid out-pointer to `DWRITE_FONT_METRICS`.
                unsafe { dw_font.GetMetrics(&mut m) };
                if m.designUnitsPerEm == 0 {
                    return None;
                }
                let em = m.designUnitsPerEm as f64;
                let pt_twips = font.size_pt.max(1.0) as f64 * TWIPS_PER_PT;
                let line_units = m.ascent as f64 + m.descent as f64 + m.lineGap as f64;
                Some((line_units / em * pt_twips, m.ascent as f64 / em * pt_twips))
            })
            .unwrap_or_else(|| {
                let pt_twips = font.size_pt.max(1.0) as f64 * TWIPS_PER_PT;
                (pt_twips * 1.2, pt_twips * 0.8)
            });
        self.metrics_cache.borrow_mut().insert(key, metrics);
        metrics
    }
}

impl TextLayout for DirectWriteLayout {
    fn width_twips(&self, text: &str, font: &FontSpec) -> f64 {
        if text.is_empty() {
            return 0.0;
        }
        #[cfg(windows)]
        {
            let utf16: Vec<u16> = text.encode_utf16().collect();
            let Some(layout) = self.create_layout(&utf16, font, f32::MAX, false) else {
                return 0.0;
            };
            let mut metrics = Default::default();
            // SAFETY: `metrics` is a valid out-pointer to `DWRITE_TEXT_METRICS`.
            if unsafe { layout.GetMetrics(&mut metrics) }.is_err() {
                return 0.0;
            }
            dip_to_twips(metrics.widthIncludingTrailingWhitespace)
        }
        #[cfg(not(windows))]
        {
            let _ = (text, font);
            0.0
        }
    }

    fn line_height_twips(&self, font: &FontSpec) -> f64 {
        #[cfg(windows)]
        {
            self.line_metrics(font).0
        }
        #[cfg(not(windows))]
        {
            font.size_pt as f64 * TWIPS_PER_PT * 1.2
        }
    }

    fn ascent_twips(&self, font: &FontSpec) -> f64 {
        #[cfg(windows)]
        {
            self.line_metrics(font).1
        }
        #[cfg(not(windows))]
        {
            font.size_pt as f64 * TWIPS_PER_PT * 0.8
        }
    }

    fn wrap(&self, text: &str, max_width: f64, font: &FontSpec) -> Vec<String> {
        if text.is_empty() {
            return vec![String::new()];
        }
        #[cfg(windows)]
        {
            use windows::Win32::Graphics::DirectWrite::DWRITE_LINE_METRICS;
            let utf16: Vec<u16> = text.encode_utf16().collect();
            let max_dip = twips_to_dip(max_width).max(1.0);
            let Some(layout) = self.create_layout(&utf16, font, max_dip, true) else {
                return vec![text.to_string()];
            };
            let mut actual_count = 0u32;
            // First call queries the required line count (returns E_NOT_SUFFICIENT_BUFFER).
            // SAFETY: `None` requests count into `actual_count`.
            let _ = unsafe { layout.GetLineMetrics(None, &mut actual_count) };
            if actual_count == 0 {
                return vec![String::new()];
            }
            let mut line_metrics = vec![DWRITE_LINE_METRICS::default(); actual_count as usize];
            // SAFETY: `line_metrics` is sized to `actual_count`.
            if unsafe { layout.GetLineMetrics(Some(&mut line_metrics), &mut actual_count) }.is_err()
            {
                return vec![text.to_string()];
            }
            line_metrics.truncate(actual_count as usize);

            let mut lines = Vec::with_capacity(line_metrics.len());
            let mut pos = 0usize;
            for lm in &line_metrics {
                let total_len = lm.length as usize;
                let nl_len = (lm.newlineLength as usize).min(total_len);
                let content_end = (pos + total_len - nl_len).min(utf16.len());
                let slice = utf16.get(pos..content_end).unwrap_or(&[]);
                let mut s = String::from_utf16_lossy(slice);
                // Trim soft-wrap trailing whitespace when DirectWrite wrapped at a space boundary,
                // keeping explicit trailing spaces on the final line.
                if nl_len == 0 && pos + total_len < utf16.len() {
                    s = s.trim_end().to_string();
                }
                lines.push(s);
                pos = (pos + total_len).min(utf16.len());
            }
            if lines.is_empty() {
                lines.push(String::new());
            }
            lines
        }
        #[cfg(not(windows))]
        {
            let _ = (max_width, font);
            text.lines().map(ToString::to_string).collect()
        }
    }

    fn substituted_chars(&self, text: &str, font: &FontSpec) -> String {
        #[cfg(windows)]
        {
            let Some(dw_font) = self.resolve_dwrite_font(font) else {
                return String::new();
            };
            let mut out = String::new();
            for c in text.chars() {
                if c.is_control() || out.contains(c) {
                    continue;
                }
                // SAFETY: `dw_font` is a valid `IDWriteFont`.
                let has = unsafe { dw_font.HasCharacter(c as u32) }
                    .map(|b| b.as_bool())
                    .unwrap_or(true);
                if !has {
                    out.push(c);
                }
            }
            out
        }
        #[cfg(not(windows))]
        {
            let _ = (text, font);
            String::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unit_conversions_preserve_exact_twip_dip_ratios() {
        // 12 pt = 16 DIP = 240 twips.
        assert!((pt_to_dip(12.0) - 16.0).abs() < 1e-4);
        assert!((dip_to_twips(16.0) - 240.0).abs() < 1e-6);
        assert!((twips_to_dip(240.0) - 16.0).abs() < 1e-4);
        assert_eq!(effective_family(""), "Arial");
        assert_eq!(effective_family("  Calibri  "), "Calibri");
    }

    #[cfg(windows)]
    #[test]
    fn directwrite_measures_wraps_and_reports_metrics_on_windows() {
        let dw = DirectWriteLayout::new().expect("DirectWrite initializes on Windows");
        let families = dw.list_font_families();
        assert!(
            families.iter().any(|f| f.eq_ignore_ascii_case("Arial")),
            "expected Arial in Windows system font collection"
        );

        let arial_10 = FontSpec {
            family: "Arial".into(),
            size_pt: 10.0,
            ..FontSpec::default()
        };
        let arial_10_bold = FontSpec {
            bold: true,
            ..arial_10.clone()
        };

        assert_eq!(dw.width_twips("", &arial_10), 0.0);
        let w_i = dw.width_twips("i", &arial_10);
        let w_m = dw.width_twips("MMMMM", &arial_10);
        assert!(
            w_m > w_i * 5.0,
            "MMMMM ({w_m}) should be much wider than i ({w_i})"
        );

        let w_reg = dw.width_twips("Hello World", &arial_10);
        let w_bold = dw.width_twips("Hello World", &arial_10_bold);
        assert!(w_bold >= w_reg, "bold ({w_bold}) >= regular ({w_reg})");

        let lh = dw.line_height_twips(&arial_10);
        let asc = dw.ascent_twips(&arial_10);
        assert!(
            lh > 200.0 && lh < 280.0,
            "10pt Arial line height ~230 twips, got {lh}"
        );
        assert!(
            asc > 150.0 && asc < lh,
            "10pt Arial ascent ~181 twips, got {asc}"
        );

        // Wrapping across a narrow box.
        let lines = dw.wrap(
            "The quick brown fox jumps over the lazy dog",
            1200.0,
            &arial_10,
        );
        assert!(lines.len() >= 2, "expected wrapping, got {lines:?}");
        assert_eq!(
            lines.join(" "),
            "The quick brown fox jumps over the lazy dog"
        );

        // Explicit newlines preserve blank lines.
        let nl = dw.wrap("first\n\nthird", 10_000.0, &arial_10);
        assert_eq!(nl, vec!["first", "", "third"]);

        // GDI-classic measuring mode also works cleanly.
        let gdi = DirectWriteLayout::with_options(MeasuringMode::GdiClassic, "en-US")
            .expect("GdiClassic DirectWrite initializes");
        assert!(gdi.width_twips("Hello World", &arial_10) > 0.0);

        // Glyph coverage check: ASCII is in Arial; a rare Unicode symbol/emoji is substituted.
        assert_eq!(dw.substituted_chars("Hello 123", &arial_10), "");
        assert_eq!(
            dw.substituted_chars("Alert \u{1F680}", &arial_10),
            "\u{1F680}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn directwrite_agrees_closely_with_cosmic_system_arial_metrics() {
        let dw = DirectWriteLayout::new().unwrap();
        let cosmic = rpt_text::CosmicLayout::with_system_fonts();
        let arial_10 = FontSpec {
            family: "Arial".into(),
            size_pt: 10.0,
            ..FontSpec::default()
        };
        let dw_w = dw.width_twips("Invoice #1042 — $1,234.56", &arial_10);
        let cs_w = cosmic.width_twips("Invoice #1042 — $1,234.56", &arial_10);
        let pct_diff = ((dw_w - cs_w).abs() / cs_w) * 100.0;
        assert!(
            pct_diff < 5.0,
            "DirectWrite ({dw_w:.1}tw) vs Cosmic ({cs_w:.1}tw) differed by {pct_diff:.2}%"
        );
    }
}
