//! Integration tests for WMF (Windows Metafile) decoding: Aldus placeable & bare headers,
//! coordinate transforms, lowest-free-slot object table, geometry, text, inline DIB blits,
//! and malformed/truncated stream handling.

use metafile::{
    collect_wmf, parse_wmf, BitmapFormat, Brush, Color, Error, PenStyle, Point, Primitive, Rect,
};

/// Build a 22-byte Aldus placeable WMF header (`META_PLACEABLE`).
fn placeable_header(left: i16, top: i16, right: i16, bottom: i16, inch: u16) -> Vec<u8> {
    let mut h = Vec::with_capacity(22);
    h.extend_from_slice(&0x9AC6_CDD7u32.to_le_bytes()); // Key
    h.extend_from_slice(&0u16.to_le_bytes()); // HWmf
    h.extend_from_slice(&left.to_le_bytes());
    h.extend_from_slice(&top.to_le_bytes());
    h.extend_from_slice(&right.to_le_bytes());
    h.extend_from_slice(&bottom.to_le_bytes());
    h.extend_from_slice(&inch.to_le_bytes());
    h.extend_from_slice(&0u32.to_le_bytes()); // Reserved
                                              // XOR checksum of the first 10 u16 words.
    let mut sum = 0u16;
    for chunk in h.as_chunks::<2>().0 {
        sum ^= u16::from_le_bytes(*chunk);
    }
    h.extend_from_slice(&sum.to_le_bytes());
    h
}

/// Build an 18-byte standard `META_HEADER` (disk metafile, version 0x0300).
fn meta_header(num_objects: u16) -> Vec<u8> {
    let mut h = Vec::with_capacity(18);
    h.extend_from_slice(&1u16.to_le_bytes()); // Type = MEMORYMETAFILE
    h.extend_from_slice(&9u16.to_le_bytes()); // HeaderSize = 9 words (18 bytes)
    h.extend_from_slice(&0x0300u16.to_le_bytes()); // Version = 3.0
    h.extend_from_slice(&0u32.to_le_bytes()); // Size (informational)
    h.extend_from_slice(&num_objects.to_le_bytes());
    h.extend_from_slice(&0u32.to_le_bytes()); // MaxRecord
    h.extend_from_slice(&0u16.to_le_bytes()); // NumberOfMembers
    h
}

/// Build one WMF record: `RecordSize` (in 16-bit words, padded to even bytes) + `RecordFunction` + payload.
fn record(func: u16, payload: &[u8]) -> Vec<u8> {
    let padded_len = (payload.len() + 1) & !1;
    let total_bytes = 6 + padded_len;
    let words = (total_bytes / 2) as u32;
    let mut r = Vec::with_capacity(total_bytes);
    r.extend_from_slice(&words.to_le_bytes());
    r.extend_from_slice(&func.to_le_bytes());
    r.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        r.push(0);
    }
    r
}

fn eof_record() -> Vec<u8> {
    record(0x0000, &[])
}

fn placeable_wmf(w: i16, h: i16, inch: u16, records: &[Vec<u8>]) -> Vec<u8> {
    let mut buf = placeable_header(0, 0, w, h, inch);
    buf.extend(meta_header(4));
    for r in records {
        buf.extend(r);
    }
    buf.extend(eof_record());
    buf
}

fn bare_wmf(records: &[Vec<u8>]) -> Vec<u8> {
    let mut buf = meta_header(4);
    for r in records {
        buf.extend(r);
    }
    buf.extend(eof_record());
    buf
}

fn i16s(vals: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 2);
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn u16s(vals: &[u16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 2);
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Build a minimal 1×1 24bpp uncompressed inline DIB (40-byte BITMAPINFOHEADER + 4 pixel bytes).
fn minimal_dib_24bpp() -> Vec<u8> {
    let mut dib = vec![0u8; 40];
    dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
    dib[4..8].copy_from_slice(&1i32.to_le_bytes()); // biWidth
    dib[8..12].copy_from_slice(&1i32.to_le_bytes()); // biHeight
    dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
    dib[14..16].copy_from_slice(&24u16.to_le_bytes()); // biBitCount
    dib.extend_from_slice(&[0x11, 0x22, 0x33, 0x00]); // padded BGR pixel
    dib
}

#[test]
fn placeable_header_bounds_and_frame_reported() {
    // 1000×500 logical units at 1000 units/inch -> 1.0×0.5 inch = 2540×1270 in 0.01 mm.
    let bytes = placeable_wmf(1000, 500, 1000, &[]);
    let rec = collect_wmf(&bytes).unwrap();
    let hdr = rec.header.unwrap();
    assert_eq!(
        hdr.bounds,
        Rect {
            left: 0.0,
            top: 0.0,
            right: 1000.0,
            bottom: 500.0,
        }
    );
    let frame = hdr.frame.expect("placeable inch gives physical frame");
    assert!((frame.width() - 2540.0).abs() < 1e-6);
    assert!((frame.height() - 1270.0).abs() < 1e-6);
}

#[test]
fn bare_wmf_derives_bounds_from_window_ext() {
    let bytes = bare_wmf(&[
        record(0x020B, &i16s(&[10, 20])),   // META_SETWINDOWORG (y=10, x=20)
        record(0x020C, &i16s(&[300, 400])), // META_SETWINDOWEXT (y=300, x=400)
        record(0x041B, &i16s(&[110, 220, 30, 40])), // META_RECTANGLE (b=110, r=220, t=30, l=40)
    ]);
    let rec = collect_wmf(&bytes).unwrap();
    let hdr = rec.header.unwrap();
    assert_eq!(
        hdr.bounds,
        Rect {
            left: 20.0,
            top: 10.0,
            right: 420.0,
            bottom: 310.0,
        }
    );
    assert!(hdr.frame.is_none());
    assert_eq!(rec.primitives.len(), 1);
    let Primitive::Rectangle { bounds, .. } = rec.primitives[0] else {
        panic!("expected Rectangle");
    };
    assert_eq!(
        bounds,
        Rect {
            left: 40.0,
            top: 30.0,
            right: 220.0,
            bottom: 110.0,
        }
    );
}

#[test]
fn bare_wmf_without_window_derives_tight_primitive_bounds() {
    let bytes = bare_wmf(&[
        record(0x041B, &i16s(&[80, 120, 20, 10])), // rect (10,20)-(120,80)
        record(0x0418, &i16s(&[200, 150, 100, 50])), // ellipse (50,100)-(150,200)
    ]);
    let rec = collect_wmf(&bytes).unwrap();
    let hdr = rec.header.unwrap();
    assert_eq!(
        hdr.bounds,
        Rect {
            left: 10.0,
            top: 20.0,
            right: 150.0,
            bottom: 200.0,
        }
    );
    assert_eq!(rec.primitives.len(), 2);
}

#[test]
fn bad_signature_is_not_a_metafile() {
    assert_eq!(
        collect_wmf(b"not a wmf at all...").unwrap_err(),
        Error::NotAMetafile
    );
    // An EMF header must not be accepted by parse_wmf.
    let mut emf = vec![0u8; 88];
    emf[0..4].copy_from_slice(&1u32.to_le_bytes());
    emf[40..44].copy_from_slice(b" EMF");
    assert_eq!(collect_wmf(&emf).unwrap_err(), Error::NotAMetafile);
}

#[test]
fn truncated_stream_errors() {
    let mut bytes = placeable_header(0, 0, 100, 100, 96);
    bytes.extend(meta_header(0));
    // Claim a 50-word (100-byte) record but stop immediately.
    bytes.extend_from_slice(&50u32.to_le_bytes());
    bytes.extend_from_slice(&0x041Bu16.to_le_bytes());
    let err = collect_wmf(&bytes).unwrap_err();
    assert!(matches!(err, Error::UnexpectedEof { .. }), "{err:?}");
}

#[test]
fn malformed_short_record_errors() {
    let mut bytes = placeable_header(0, 0, 100, 100, 96);
    bytes.extend(meta_header(0));
    // RecordSize = 2 words (< 3 minimum).
    bytes.extend_from_slice(&2u32.to_le_bytes());
    bytes.extend_from_slice(&0x041Bu16.to_le_bytes());
    let err = collect_wmf(&bytes).unwrap_err();
    assert!(
        matches!(
            err,
            Error::Malformed {
                record: Some(0x041B),
                ..
            }
        ),
        "{err:?}"
    );
}

#[test]
fn unknown_record_is_skipped_not_fatal() {
    let bytes = placeable_wmf(
        100,
        100,
        96,
        &[
            record(0x0FFF, &[1, 2, 3, 4, 5, 6]), // unknown function
            record(0x041B, &i16s(&[50, 60, 10, 20])),
        ],
    );
    let rec = collect_wmf(&bytes).unwrap();
    assert_eq!(rec.primitives.len(), 1);
}

#[test]
fn rectangle_roundrect_and_ellipse_reversed_coords() {
    let bytes = placeable_wmf(
        200,
        200,
        96,
        &[
            record(0x041B, &i16s(&[40, 80, 10, 20])), // Rectangle (20,10)-(80,40)
            record(0x061C, &i16s(&[8, 8, 90, 120, 50, 60])), // RoundRect (60,50)-(120,90)
            record(0x0418, &i16s(&[180, 160, 110, 100])), // Ellipse (100,110)-(160,180)
        ],
    );
    let rec = collect_wmf(&bytes).unwrap();
    assert_eq!(rec.primitives.len(), 3);
    let Primitive::Rectangle { bounds: r1, .. } = rec.primitives[0] else {
        panic!("expected Rectangle 1");
    };
    assert_eq!(
        r1,
        Rect {
            left: 20.0,
            top: 10.0,
            right: 80.0,
            bottom: 40.0
        }
    );
    let Primitive::Rectangle { bounds: r2, .. } = rec.primitives[1] else {
        panic!("expected RoundRect as Rectangle");
    };
    assert_eq!(
        r2,
        Rect {
            left: 60.0,
            top: 50.0,
            right: 120.0,
            bottom: 90.0
        }
    );
    let Primitive::Ellipse { bounds: e, .. } = rec.primitives[2] else {
        panic!("expected Ellipse");
    };
    assert_eq!(
        e,
        Rect {
            left: 100.0,
            top: 110.0,
            right: 160.0,
            bottom: 180.0
        }
    );
}

#[test]
fn moveto_lineto_polyline_polygon_and_polypolygon() {
    // PolyPolygon with 2 triangles.
    let mut pp = u16s(&[2, 3, 3]);
    pp.extend(i16s(&[0, 0, 10, 0, 5, 10, 20, 20, 30, 20, 25, 30]));

    let mut poly = u16s(&[3]);
    poly.extend(i16s(&[1, 2, 3, 4, 5, 6]));

    let bytes = placeable_wmf(
        100,
        100,
        96,
        &[
            record(0x0214, &i16s(&[15, 5])),  // MoveTo (y=15, x=5)
            record(0x0213, &i16s(&[25, 35])), // LineTo (y=25, x=35)
            record(0x0325, &poly),            // Polyline
            record(0x0324, &poly),            // Polygon
            record(0x0538, &pp),              // PolyPolygon -> 2 polygons
        ],
    );
    let rec = collect_wmf(&bytes).unwrap();
    assert_eq!(rec.primitives.len(), 5);
    let Primitive::Polyline { points: line, .. } = &rec.primitives[0] else {
        panic!("expected LineTo polyline");
    };
    assert_eq!(line, &[Point::new(5.0, 15.0), Point::new(35.0, 25.0)]);
    let Primitive::Polyline { points: pl, .. } = &rec.primitives[1] else {
        panic!("expected Polyline");
    };
    assert_eq!(pl.len(), 3);
    let Primitive::Polygon { points: pg, .. } = &rec.primitives[2] else {
        panic!("expected Polygon");
    };
    assert_eq!(pg[0], Point::new(1.0, 2.0));
    let Primitive::Polygon { points: pp2, .. } = &rec.primitives[4] else {
        panic!("expected second PolyPolygon ring");
    };
    assert_eq!(pp2[0], Point::new(20.0, 20.0));
}

#[test]
fn lowest_free_slot_object_table_and_palette_slot_reservation() {
    // 0: CreatePenIndirect (dashed blue, width 3)
    let mut pen = Vec::new();
    pen.extend_from_slice(&1u16.to_le_bytes()); // PS_DASH
    pen.extend_from_slice(&3i16.to_le_bytes()); // width.x
    pen.extend_from_slice(&0i16.to_le_bytes()); // width.y
    pen.extend_from_slice(&0x00FF_0000u32.to_le_bytes()); // blue COLORREF (0x00BBGGRR)

    // 1: CreatePalette (non-drawable — must occupy slot 1 so brush gets slot 2!)
    let pal = vec![0u8; 4];

    // 2: CreateBrushIndirect (solid red)
    let mut brush = Vec::new();
    brush.extend_from_slice(&0u16.to_le_bytes()); // BS_SOLID
    brush.extend_from_slice(&0x0000_00FFu32.to_le_bytes()); // red
    brush.extend_from_slice(&0u16.to_le_bytes()); // hatch

    // Delete slot 0, then CreateFontIndirect -> must reuse lowest free slot 0!
    let mut font = vec![0u8; 18];
    font[0..2].copy_from_slice(&(-16i16).to_le_bytes()); // height
    font[4..6].copy_from_slice(&900i16.to_le_bytes()); // escapement = 90 deg
    font[8..10].copy_from_slice(&700i16.to_le_bytes()); // bold
    font[10] = 1; // italic
    font[11] = 1; // underline
    font.extend_from_slice(b"Arial\0");

    // TextOut "Hi" at (x=10, y=20)
    let mut txt = Vec::new();
    txt.extend_from_slice(&2i16.to_le_bytes());
    txt.extend_from_slice(b"Hi");
    txt.extend_from_slice(&20i16.to_le_bytes()); // y
    txt.extend_from_slice(&10i16.to_le_bytes()); // x

    let bytes = placeable_wmf(
        100,
        100,
        96,
        &[
            record(0x02FA, &pen),        // slot 0: pen
            record(0x00F7, &pal),        // slot 1: palette
            record(0x02FC, &brush),      // slot 2: brush
            record(0x012D, &u16s(&[0])), // SelectObject(0) -> dashed blue pen
            record(0x012D, &u16s(&[2])), // SelectObject(2) -> red brush
            record(0x041B, &i16s(&[40, 50, 10, 20])),
            record(0x01F0, &u16s(&[0])), // DeleteObject(0)
            record(0x02FB, &font),       // slot 0 reused: Arial bold italic
            record(0x012D, &u16s(&[0])), // SelectObject(0) -> font
            record(0x0209, &0x0000_8000u32.to_le_bytes()), // SetTextColor green
            record(0x0521, &txt),        // TextOut
        ],
    );
    let rec = collect_wmf(&bytes).unwrap();
    assert_eq!(rec.primitives.len(), 2);

    let Primitive::Rectangle {
        pen: Some(p),
        brush: Some(b),
        ..
    } = rec.primitives[0]
    else {
        panic!("expected styled Rectangle");
    };
    assert_eq!(p.style, PenStyle::Dash);
    assert_eq!(p.color, Color::rgb(0, 0, 255));
    assert!((p.width - 3.0).abs() < 1e-6);
    assert_eq!(
        b,
        Brush {
            color: Color::rgb(255, 0, 0)
        }
    );

    let Primitive::Text {
        text,
        position,
        font: f,
        color,
    } = &rec.primitives[1]
    else {
        panic!("expected Text");
    };
    assert_eq!(text, "Hi");
    assert_eq!(*position, Point::new(10.0, 20.0));
    assert_eq!(f.face, "Arial");
    assert_eq!(f.height, -16.0);
    assert_eq!(f.weight, 700);
    assert!(f.italic && f.underline);
    assert_eq!(f.escapement, 900);
    assert_eq!(*color, Color::rgb(0, 128, 0));
}

#[test]
fn savedc_restoredc_restores_pen_and_brush() {
    // Null pen (style 5) + hollow brush (style 1).
    let mut null_pen = Vec::new();
    null_pen.extend_from_slice(&5u16.to_le_bytes());
    null_pen.extend_from_slice(&[0u8; 8]);
    let mut null_brush = Vec::new();
    null_brush.extend_from_slice(&1u16.to_le_bytes());
    null_brush.extend_from_slice(&[0u8; 6]);

    let bytes = placeable_wmf(
        100,
        100,
        96,
        &[
            record(0x001E, &[]),         // SaveDC
            record(0x02FA, &null_pen),   // slot 0
            record(0x02FC, &null_brush), // slot 1
            record(0x012D, &u16s(&[0])), // SelectObject(null pen)
            record(0x012D, &u16s(&[1])), // SelectObject(null brush)
            record(0x041B, &i16s(&[20, 20, 0, 0])),
            record(0x0127, &i16s(&[-1])), // RestoreDC(-1)
            record(0x041B, &i16s(&[40, 40, 20, 20])),
        ],
    );
    let rec = collect_wmf(&bytes).unwrap();
    assert_eq!(rec.primitives.len(), 2);
    let Primitive::Rectangle {
        pen: p0, brush: b0, ..
    } = rec.primitives[0]
    else {
        panic!("expected rect 0");
    };
    assert!(p0.is_none() && b0.is_none());
    let Primitive::Rectangle {
        pen: p1, brush: b1, ..
    } = rec.primitives[1]
    else {
        panic!("expected rect 1");
    };
    assert!(p1.is_some() && b1.is_some());
}

#[test]
fn placeable_window_ext_maps_to_header_bounds_without_viewport_ext() {
    // Placeable box is 1000×500; WMF sets logical window 2000×1000 with no SETVIEWPORTEXT.
    // A rectangle at (1000, 500)-(2000, 1000) in logical coords must scale to (500, 250)-(1000, 500).
    let bytes = placeable_wmf(
        1000,
        500,
        1000,
        &[
            record(0x0103, &u16s(&[8])),          // MM_ANISOTROPIC
            record(0x020B, &i16s(&[0, 0])),       // SetWindowOrg(0, 0)
            record(0x020C, &i16s(&[1000, 2000])), // SetWindowExt(x=2000, y=1000)
            record(0x041B, &i16s(&[1000, 2000, 500, 1000])),
        ],
    );
    let rec = collect_wmf(&bytes).unwrap();
    let Primitive::Rectangle { bounds, .. } = rec.primitives[0] else {
        panic!("expected Rectangle");
    };
    assert_eq!(
        bounds,
        Rect {
            left: 500.0,
            top: 250.0,
            right: 1000.0,
            bottom: 500.0,
        }
    );
}

#[test]
fn explicit_window_viewport_offset_and_scale_map_coordinates() {
    let bytes = placeable_wmf(
        200,
        200,
        96,
        &[
            record(0x020B, &i16s(&[10, 10])),         // SetWindowOrg(10, 10)
            record(0x020F, &i16s(&[5, 5])),           // OffsetWindowOrg(+5, +5) -> (15, 15)
            record(0x020C, &i16s(&[50, 50])),         // SetWindowExt(50, 50)
            record(0x020D, &i16s(&[0, 0])),           // SetViewportOrg(0, 0)
            record(0x0211, &i16s(&[20, 10])),         // OffsetViewportOrg(x=10, y=20)
            record(0x020E, &i16s(&[100, 100])),       // SetViewportExt(100, 100) -> 2x scale
            record(0x0412, &i16s(&[2, 1, 2, 1])),     // ScaleViewportExt(x=1/2, y=1/2) -> 1x scale
            record(0x041B, &i16s(&[35, 45, 15, 15])), // (15,15)-(45,35) -> (10,20)-(40,40)
        ],
    );
    let rec = collect_wmf(&bytes).unwrap();
    let Primitive::Rectangle { bounds, .. } = rec.primitives[0] else {
        panic!("expected Rectangle");
    };
    assert_eq!(
        bounds,
        Rect {
            left: 10.0,
            top: 20.0,
            right: 40.0,
            bottom: 40.0,
        }
    );
}

#[test]
fn textout_odd_padding_and_exttextout_clipped() {
    // TextOut with odd length 3 ("ABC") -> padded to 4 bytes before y, x.
    let mut to = Vec::new();
    to.extend_from_slice(&3i16.to_le_bytes());
    to.extend_from_slice(b"ABC\0"); // 3 bytes + 1 pad byte
    to.extend_from_slice(&40i16.to_le_bytes()); // y
    to.extend_from_slice(&12i16.to_le_bytes()); // x

    // ExtTextOut with ETO_CLIPPED (0x0004) -> 8-byte rect at 14..22, string at 22..
    let mut eto = Vec::new();
    eto.extend_from_slice(&60i16.to_le_bytes()); // y
    eto.extend_from_slice(&30i16.to_le_bytes()); // x
    eto.extend_from_slice(&5i16.to_le_bytes()); // len
    eto.extend_from_slice(&0x0004u16.to_le_bytes()); // ETO_CLIPPED
    eto.extend_from_slice(&i16s(&[0, 0, 100, 100])); // clip rect
    eto.extend_from_slice(b"Hello");

    let bytes = placeable_wmf(100, 100, 96, &[record(0x0521, &to), record(0x0A32, &eto)]);
    let rec = collect_wmf(&bytes).unwrap();
    assert_eq!(rec.primitives.len(), 2);
    let Primitive::Text {
        text: t1,
        position: p1,
        ..
    } = &rec.primitives[0]
    else {
        panic!("expected TextOut");
    };
    assert_eq!(t1, "ABC");
    assert_eq!(*p1, Point::new(12.0, 40.0));
    let Primitive::Text {
        text: t2,
        position: p2,
        ..
    } = &rec.primitives[1]
    else {
        panic!("expected ExtTextOut");
    };
    assert_eq!(t2, "Hello");
    assert_eq!(*p2, Point::new(30.0, 60.0));
}

#[test]
fn stretchdib_and_setdibtodev_reconstruct_bmp() {
    let dib = minimal_dib_24bpp();
    // META_STRETCHDIB: ROP(4) + ColorUsage(2) + Src(8) + Dest(H=20, W=30, Y=10, X=5) + DIB
    let mut sdib = Vec::new();
    sdib.extend_from_slice(&0x00CC_0020u32.to_le_bytes()); // SRCCOPY
    sdib.extend_from_slice(&0u16.to_le_bytes()); // DIB_RGB_COLORS
    sdib.extend_from_slice(&i16s(&[1, 1, 0, 0])); // src H, W, Y, X
    sdib.extend_from_slice(&i16s(&[20, 30, 10, 5])); // dest H, W, Y, X
    sdib.extend_from_slice(&dib);

    // META_SETDIBTODEV: ColorUsage(2) + Scans(4) + Src(4) + Dest(H=10, W=15, Y=40, X=50) + DIB
    let mut setdev = Vec::new();
    setdev.extend_from_slice(&0u16.to_le_bytes());
    setdev.extend_from_slice(&i16s(&[1, 0, 0, 0]));
    setdev.extend_from_slice(&i16s(&[10, 15, 40, 50]));
    setdev.extend_from_slice(&dib);

    let bytes = placeable_wmf(
        100,
        100,
        96,
        &[record(0x0F43, &sdib), record(0x0D33, &setdev)],
    );
    let rec = collect_wmf(&bytes).unwrap();
    assert_eq!(rec.primitives.len(), 2);

    let Primitive::Image {
        bounds: b1,
        bitmap: bm1,
    } = &rec.primitives[0]
    else {
        panic!("expected StretchDIB Image");
    };
    assert_eq!(
        *b1,
        Rect {
            left: 5.0,
            top: 10.0,
            right: 35.0,
            bottom: 30.0
        }
    );
    assert_eq!(bm1.format, BitmapFormat::Bmp);
    assert!(bm1.bytes.starts_with(b"BM"));
    assert_eq!(bm1.bytes.len(), 14 + dib.len());

    let Primitive::Image {
        bounds: b2,
        bitmap: bm2,
    } = &rec.primitives[1]
    else {
        panic!("expected SetDIBToDev Image");
    };
    assert_eq!(
        *b2,
        Rect {
            left: 50.0,
            top: 40.0,
            right: 65.0,
            bottom: 50.0
        }
    );
    assert_eq!(bm2.format, BitmapFormat::Bmp);
}

#[test]
fn rop_only_dibbitblt_draws_nothing_and_dibstretchblt_with_dib_draws() {
    // ROP-only META_DIBBITBLT (no trailing DIB payload -> 16 payload bytes).
    let rop_only = vec![0u8; 16];
    // META_DIBSTRETCHBLT with inline BITMAPCOREHEADER (12-byte header, 24bpp, no palette).
    let mut core_dib = vec![0u8; 12];
    core_dib[0..4].copy_from_slice(&12u32.to_le_bytes()); // bcSize = 12
    core_dib[4..6].copy_from_slice(&1u16.to_le_bytes()); // bcWidth
    core_dib[6..8].copy_from_slice(&1u16.to_le_bytes()); // bcHeight
    core_dib[8..10].copy_from_slice(&1u16.to_le_bytes()); // bcPlanes
    core_dib[10..12].copy_from_slice(&24u16.to_le_bytes()); // bcBitCount
    core_dib.extend_from_slice(&[0xAA, 0xBB, 0xCC, 0x00]);

    let mut dsb = Vec::new();
    dsb.extend_from_slice(&0x00CC_0020u32.to_le_bytes());
    dsb.extend_from_slice(&i16s(&[1, 1, 0, 0])); // src
    dsb.extend_from_slice(&i16s(&[12, 16, 4, 8])); // dest H, W, Y, X
    dsb.extend_from_slice(&core_dib);

    let bytes = placeable_wmf(
        100,
        100,
        96,
        &[record(0x0940, &rop_only), record(0x0B41, &dsb)],
    );
    let mut rec = metafile::Recording::default();
    parse_wmf(&bytes, &mut rec).unwrap();
    assert_eq!(rec.primitives.len(), 1);
    let Primitive::Image { bounds, bitmap } = &rec.primitives[0] else {
        panic!("expected Image");
    };
    assert_eq!(
        *bounds,
        Rect {
            left: 8.0,
            top: 4.0,
            right: 24.0,
            bottom: 16.0
        }
    );
    assert_eq!(bitmap.format, BitmapFormat::Bmp);
    assert!(bitmap.bytes.starts_with(b"BM"));
}
