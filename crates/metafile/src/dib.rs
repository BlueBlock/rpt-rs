//! Device-independent bitmap (DIB) repackaging shared by the EMF and WMF players.

use crate::reader::{u16_at, u32_at};
use crate::{Bitmap, BitmapFormat};

// DIB compression (MS-WMF `Compression`) constants.
const BI_BITFIELDS: u32 = 3;
const BI_JPEG: u32 = 4;
const BI_PNG: u32 = 5;

/// Repackage a device-independent bitmap (its `BITMAPINFO` block `bmi` — header + color table — and
/// pixel block `bits`) into a complete image file. A `BI_JPEG`/`BI_PNG` DIB already *is* a JPEG/PNG
/// file, so its bits are returned verbatim; any other DIB is wrapped in a 14-byte `BITMAPFILEHEADER`
/// to form a `.bmp`. No pixel decoding happens here.
pub(crate) fn dib_to_bitmap(bmi: &[u8], bits: &[u8]) -> Option<Bitmap> {
    // biCompression lives at offset 16 of a BITMAPINFOHEADER (biSize >= 40); older/smaller headers
    // (BITMAPCOREHEADER) have no compression field and are always uncompressed.
    let bi_size = u32_at(bmi, 0)? as usize;
    let compression = if bi_size >= 40 { u32_at(bmi, 16)? } else { 0 };
    match compression {
        BI_JPEG => Some(Bitmap {
            format: BitmapFormat::Jpeg,
            bytes: bits.to_vec(),
        }),
        BI_PNG => Some(Bitmap {
            format: BitmapFormat::Png,
            bytes: bits.to_vec(),
        }),
        _ => {
            // BITMAPFILEHEADER: "BM", u32 file size, 2×u16 reserved, u32 offset to the pixel bits.
            let off_bits = 14usize.checked_add(bmi.len())?;
            let total = off_bits.checked_add(bits.len())?;
            let mut out = Vec::with_capacity(total);
            out.extend_from_slice(b"BM");
            out.extend_from_slice(&(total as u32).to_le_bytes());
            out.extend_from_slice(&[0, 0, 0, 0]);
            out.extend_from_slice(&(off_bits as u32).to_le_bytes());
            out.extend_from_slice(bmi);
            out.extend_from_slice(bits);
            Some(Bitmap {
                format: BitmapFormat::Bmp,
                bytes: out,
            })
        }
    }
}

/// Repackage a contiguous inline DIB (`BITMAPINFO` header + color table immediately followed by
/// pixel bits, as embedded in WMF `META_STRETCHDIB` / `META_DIBSTRETCHBLT` / `META_DIBBITBLT` /
/// `META_SETDIBTODEV` records) into a complete [`Bitmap`].
pub(crate) fn inline_dib_to_bitmap(dib: &[u8]) -> Option<Bitmap> {
    let bi_size = u32_at(dib, 0)? as usize;
    let palette_bytes = if bi_size == 12 {
        // BITMAPCOREHEADER: bcBitCount at offset 10, palette entries are 3-byte RGBTRIPLEs.
        let bpp = u16_at(dib, 10)? as u32;
        if bpp < 24 {
            (1usize.checked_shl(bpp)?).checked_mul(3)?
        } else {
            0
        }
    } else if bi_size >= 40 {
        // BITMAPINFOHEADER (or V4/V5): biBitCount at 14, biCompression at 16, biClrUsed at 32.
        let bpp = u16_at(dib, 14)? as u32;
        let compression = u32_at(dib, 16)?;
        let clr_used = u32_at(dib, 32)? as usize;
        if clr_used > 0 {
            clr_used.checked_mul(4)?
        } else if bpp <= 8 {
            (1usize.checked_shl(bpp)?).checked_mul(4)?
        } else if compression == BI_BITFIELDS && bi_size == 40 {
            // Classic V3 BITMAPINFOHEADER stores 3 DWORD channel masks right after the 40-byte header.
            12
        } else {
            0
        }
    } else {
        return None;
    };
    let bmi_len = bi_size.checked_add(palette_bytes)?;
    if bmi_len > dib.len() {
        return None;
    }
    let (bmi, bits) = dib.split_at(bmi_len);
    dib_to_bitmap(bmi, bits)
}
