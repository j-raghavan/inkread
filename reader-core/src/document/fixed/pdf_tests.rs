//! Tests for [`PdfBackend`] (RR5), split out to keep `pdf.rs` focused. Included via `#[path]`
//! so `super::*` resolves to the pdf module. pdfium-dependent tests SKIP when no host
//! libpdfium is bound (host-binary-UNVERIFIED), they are never deleted.

use super::*;
use std::sync::Mutex;

// pdfium rendering is single-threaded in production (RR21: engine calls are serialized onto
// one worker thread). cargo runs tests in parallel, so concurrent renders across these tests
// can race the library and crash it; serialize them with one lock to match that contract.
static PDFIUM_SERIAL: Mutex<()> = Mutex::new(());

fn pdfium_serial() -> std::sync::MutexGuard<'static, ()> {
    PDFIUM_SERIAL.lock().unwrap_or_else(|e| e.into_inner())
}

// Whether a host libpdfium is reachable in this environment. The render/open tests are
// gated on it so a CI box without the binary skips rather than fails (recorded as
// host-binary-UNVERIFIED). They are NOT deleted — they run wherever pdfium is present.
fn host_pdfium_available() -> bool {
    pdfium().is_ok()
}

#[test]
fn missing_library_is_typed_not_panic() {
    let _s = pdfium_serial();
    // When neither the env path nor a system library resolves, binding yields a typed
    // BackendUnavailable error (never a panic) — RR21-FR3. If a library IS present in
    // this environment, the bind simply succeeds; either way, no panic.
    match pdfium() {
        Ok(_) => { /* a library is available here */ }
        Err(CoreError::BackendUnavailable(_)) => { /* expected on a bare host */ }
        Err(other) => panic!("unexpected error binding pdfium: {other}"),
    }
}

#[test]
fn open_and_render_minimal_pdf() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP open_and_render_minimal_pdf: host libpdfium UNVERIFIED (no binding)");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).expect("open fixture");
    assert_eq!(doc.page_count(), 1);

    // Render page 0 into a small RGBA buffer; assert it doesn't stay all-white
    // (something was drawn) and the channel order produced sane RGBA.
    let (w, h) = (120u32, 160u32);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut pixels, w, h).unwrap();
    doc.render_page(0, &mut pb).expect("render page 0");

    // Every pixel must be opaque (white-fill set α=255; pdfium keeps it opaque).
    assert!(pb.bytes().chunks_exact(4).all(|p| p[3] == 0xFF));
    // The fixture draws black text on white, so at least one pixel is non-white.
    let any_ink = pb
        .bytes()
        .chunks_exact(4)
        .any(|p| p[0] < 200 || p[1] < 200 || p[2] < 200);
    assert!(
        any_ink,
        "expected some rendered content, got an all-white page"
    );
}

#[test]
fn render_out_of_range_is_typed_error() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP render_out_of_range: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    let mut pixels = vec![0u8; 4 * 4 * 4];
    let mut pb = PixelBuffer::from_rgba(&mut pixels, 4, 4).unwrap();
    assert!(matches!(
        doc.render_page(99, &mut pb),
        Err(CoreError::PageOutOfRange { requested: 99, .. })
    ));
}

// RR5 / RR7-FR5 / RR21-FR3: a garbage/corrupt file opens to a typed error, never a panic.
#[test]
fn corrupt_pdf_open_is_typed_error_not_panic() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP corrupt_pdf_open: host libpdfium UNVERIFIED");
        return;
    }
    // Looks like a PDF (has the header) but is not a valid one. `PdfBackend` is not
    // `Debug`, so inspect the Result without `expect_err`.
    let garbage = b"%PDF-1.7 not-a-real-pdf \x00\x01\x02 trailing junk".to_vec();
    match PdfBackend::open(garbage) {
        Err(CoreError::CorruptDocument(_)) => {}
        Err(other) => panic!("expected CorruptDocument, got {other:?}"),
        Ok(_) => panic!("garbage bytes must not open as a PDF"),
    }

    // Totally empty input is also corrupt/typed, not a panic.
    match PdfBackend::open(Vec::new()) {
        Err(CoreError::CorruptDocument(_)) => {}
        Err(other) => panic!("expected CorruptDocument for empty input, got {other:?}"),
        Ok(_) => panic!("empty input must not open as a PDF"),
    }
}

// RR7-FR5: a password-protected (encrypted) PDF is rejected as DRM-protected, no decrypt.
#[test]
fn encrypted_pdf_open_is_drm_protected() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP encrypted_pdf_open: host libpdfium UNVERIFIED");
        return;
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/encrypted.pdf");
    let bytes = std::fs::read(path).expect("encrypted fixture present");
    match PdfBackend::open(bytes) {
        Err(CoreError::DrmProtected) => {}
        Err(other) => panic!("expected DrmProtected, got {other:?}"),
        Ok(_) => panic!("encrypted file must not open without a password"),
    }
}

// Deviation-2 defense: first-time binding is single-flighted by INIT_LOCK; opening from
// several threads at once must be race-free (no SIGTRAP, all succeed).
#[test]
fn concurrent_open_is_race_free() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP concurrent_open: host libpdfium UNVERIFIED");
        return;
    }
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/minimal.pdf");
    let bytes = std::fs::read(path).expect("fixture present");

    let handles: Vec<_> = (0..8)
        .map(|_| {
            let b = bytes.clone();
            std::thread::spawn(move || {
                let doc = PdfBackend::open(b).expect("concurrent open");
                doc.page_count()
            })
        })
        .collect();

    for h in handles {
        assert_eq!(h.join().expect("thread joined cleanly"), 1);
    }
}

// RR5-FR3: a clipped/scaled region render succeeds and produces an opaque buffer.
#[test]
fn render_region_clips_and_scales() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP render_region: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    let (w, h) = (100u32, 140u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
    // Zoom 2× window at the top-left — must render without error and stay opaque.
    doc.render_region(0, &mut pb, 2.0, 0, 0)
        .expect("render region");
    assert!(pb.bytes().chunks_exact(4).all(|p| p[3] == 0xFF));
}

// RR5-FR3 / RR21-FR3: a region render of a bad page is a typed error, not a panic.
#[test]
fn render_region_out_of_range_is_typed_error() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP render_region_oob: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    let mut px = vec![0u8; 4 * 4 * 4];
    let mut pb = PixelBuffer::from_rgba(&mut px, 4, 4).unwrap();
    assert!(matches!(
        doc.render_region(99, &mut pb, 1.0, 0, 0),
        Err(CoreError::PageOutOfRange { requested: 99, .. })
    ));
}

// RR5-FR2 / RR11-FR2: a PDF with no outline yields an empty TOC, never an error.
#[test]
fn toc_of_outline_less_pdf_is_empty() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP toc_empty: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    assert!(doc.toc().is_empty(), "an outline-less PDF has an empty TOC");
}

// RR5-FR2 / RR11-FR2: a nested outline reads with titles + resolved page targets.
#[test]
fn toc_from_outline_fixture() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP toc_outline: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/outline.pdf"
    ))
    .expect("outline fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    let toc = doc.toc();
    assert_eq!(toc.len(), 2, "two top-level entries");
    assert_eq!(toc[0].title, "Chapter 1");
    assert_eq!(toc[0].target_page, Some(0));
    assert_eq!(toc[0].children.len(), 1);
    assert_eq!(toc[0].children[0].title, "Section 1.1");
    assert_eq!(toc[0].children[0].target_page, Some(1));
    assert_eq!(toc[1].title, "Chapter 2");
    assert_eq!(toc[1].target_page, Some(2));
    assert!(toc[1].children.is_empty());
}

// RR11-FR3: page links read with normalized top-left rects + internal/external targets.
#[test]
fn page_links_from_links_fixture() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP page_links: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/links.pdf"
    ))
    .expect("links fixture present");
    let doc = PdfBackend::open(bytes).unwrap();

    let links = doc.page_links(0);
    assert_eq!(links.len(), 2, "two links on page 1");

    // Fixture page is 612x792. link1 [100 600 300 650] -> internal page index 1.
    let internal = links
        .iter()
        .find(|l| matches!(l.target, LinkTarget::Page(_)))
        .expect("an internal link");
    assert_eq!(internal.target, LinkTarget::Page(1));
    assert!(
        (internal.x0 - 100.0 / 612.0).abs() < 1e-3,
        "x0={}",
        internal.x0
    );
    assert!(
        (internal.x1 - 300.0 / 612.0).abs() < 1e-3,
        "x1={}",
        internal.x1
    );
    assert!(
        (internal.y0 - 142.0 / 792.0).abs() < 1e-3,
        "y0={}",
        internal.y0
    ); // (792-650)
    assert!(
        (internal.y1 - 192.0 / 792.0).abs() < 1e-3,
        "y1={}",
        internal.y1
    ); // (792-600)
    assert!(
        internal.y0 < internal.y1 && internal.x0 < internal.x1,
        "top-left normalized"
    );

    // link2 [100 400 300 450] -> external URI.
    let external = links
        .iter()
        .find_map(|l| match &l.target {
            LinkTarget::Uri(u) => Some(u.clone()),
            LinkTarget::Page(_) => None,
        })
        .expect("an external link");
    assert_eq!(external, "https://example.com");

    // RR21-FR3: an out-of-range page never panics and yields no links.
    assert!(doc.page_links(999).is_empty());
}

#[test]
fn export_writes_ink_annotation_and_flatten_into_pdf() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP export_writes_*: host libpdfium UNVERIFIED (no binding)");
        return;
    }
    use crate::document::{ExportMode, ExportStroke, PageInk};
    let fixture = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/minimal.pdf");

    // One red diagonal stroke on page 0 (normalized coords).
    let page_ink = vec![PageInk {
        page: 0,
        strokes: vec![ExportStroke {
            points: vec![(0.2, 0.2), (0.8, 0.8)],
            r: 255,
            g: 0,
            b: 0,
            a: 255,
            width: 0.01,
        }],
    }];

    // --- Annotations mode (#136): the reopened annotation must be a conformant, *renderable* ink
    // annotation — a `/InkList` (editable geometry) AND at least one appearance object (the `/AP`
    // path that Preview/Adobe actually draw). Asserting only that an annotation *exists* is exactly
    // what let the invisible-ink bug through, so we check both via the raw bindings.
    let out_a = std::env::temp_dir().join("inkread_export_annot.pdf");
    let mut doc = PdfBackend::open(std::fs::read(fixture).unwrap()).unwrap();
    doc.export_pdf(out_a.to_str().unwrap(), &page_ink, ExportMode::Annotations)
        .expect("export annotations");
    drop(doc);
    if let Ok(dst) = std::env::var("INKREAD_ANNOT_DUMP") {
        std::fs::copy(&out_a, dst).ok();
    }
    let b = bindings().unwrap();
    let annotated = std::fs::read(&out_a).unwrap();
    // SAFETY: raw pdfium read-back; every handle is closed on the single path below.
    unsafe {
        let rdoc = b.FPDF_LoadMemDocument(&annotated, None);
        assert!(!rdoc.is_null(), "reopen annotated");
        let rpage = b.FPDF_LoadPage(rdoc, 0);
        let mut ink_seen = false;
        for i in 0..b.FPDFPage_GetAnnotCount(rpage) {
            let a = b.FPDFPage_GetAnnot(rpage, i);
            if b.FPDFAnnot_GetSubtype(a) == 15 {
                // FPDF_ANNOT_INK
                ink_seen = true;
                assert!(
                    b.FPDFAnnot_GetInkListCount(a) >= 1,
                    "ink annotation must carry an /InkList"
                );
                assert!(
                    b.FPDFAnnot_GetObjectCount(a) >= 1,
                    "ink annotation must carry an /AP appearance object"
                );
            }
            b.FPDFPage_CloseAnnot(a);
        }
        assert!(ink_seen, "expected an ink annotation on page 0");
        b.FPDF_ClosePage(rpage);
        b.FPDF_CloseDocument(rdoc);
    }

    // --- Flatten mode: reopens, renders, and the page now has non-white ink baked in. ---
    let out_f = std::env::temp_dir().join("inkread_export_flat.pdf");
    let mut doc = PdfBackend::open(std::fs::read(fixture).unwrap()).unwrap();
    doc.export_pdf(out_f.to_str().unwrap(), &page_ink, ExportMode::Flatten)
        .expect("export flatten");
    drop(doc);
    let flat = PdfBackend::open(std::fs::read(&out_f).unwrap()).expect("reopen flattened");
    let (w, h) = (120u32, 160u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
    flat.render_page(0, &mut pb).expect("render flattened");
    let any_ink = pb
        .bytes()
        .chunks_exact(4)
        .any(|p| p[0] < 200 || p[1] < 200 || p[2] < 200);
    assert!(any_ink, "flattened page should contain baked ink");

    let _ = std::fs::remove_file(&out_a);
    let _ = std::fs::remove_file(&out_f);
}

#[test]
fn render_zoom_device_size_not_blank() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP render_zoom_device_size: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .unwrap();
    let doc = PdfBackend::open(bytes).unwrap();
    // Device-like buffer (1920x2560) at 2x zoom — the regime where the page rendered blank.
    let (w, h) = (1920u32, 2560u32);
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
    doc.render_zoom(0, &mut pb, 2.0, 0, 0).expect("render_zoom");
    let any_ink = pb
        .bytes()
        .chunks_exact(4)
        .any(|p| p[0] < 200 || p[1] < 200 || p[2] < 200);
    assert!(
        any_ink,
        "render_zoom produced a blank page at device size/zoom"
    );
}

#[test]
fn render_zoom_panned_window_not_blank() {
    // A panned zoom window (non-zero X AND Y offset) must show content — regression for the blank
    // page where uniform scaling made content height ≠ h·z, so the Y offset landed below the page.
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP render_zoom_panned_window: host libpdfium UNVERIFIED");
        return;
    }
    // A full-text page (if available) so a centre pan lands on content; else minimal (top-only).
    let rich = "/tmp/annotated.pdf";
    let bytes = if std::path::Path::new(rich).exists() {
        std::fs::read(rich).unwrap()
    } else {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/minimal.pdf"
        ))
        .unwrap()
    };
    let doc = PdfBackend::open(bytes).unwrap();
    let (w, h) = (1920u32, 2560u32);
    // 2x zoom, panned to the centre overscan (off = pan*size*(z-1) at pan=0.5 → 960, 1280).
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
    doc.render_zoom(0, &mut pb, 2.0, 960, 1280)
        .expect("render_zoom panned");
    let ink = pb
        .bytes()
        .chunks_exact(4)
        .filter(|p| p[0] < 200 || p[1] < 200 || p[2] < 200)
        .count();
    assert!(ink > 5000, "panned zoom window is blank (ink_px={ink})");
}

#[test]
fn zoom_z1_matches_render_page_orientation() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        return;
    }
    let p = "/tmp/annotated.pdf";
    let bytes = if std::path::Path::new(p).exists() {
        std::fs::read(p).unwrap()
    } else {
        std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/minimal.pdf"
        ))
        .unwrap()
    };
    let doc = PdfBackend::open(bytes).unwrap();
    let (w, h) = (300u32, 400u32);
    let gray = |buf: &[u8], x: u32, y: u32| -> i64 {
        let i = ((y * w + x) * 4) as usize;
        buf[i] as i64
    };
    let mut a = vec![0u8; (w * h * 4) as usize];
    let mut b = vec![0u8; (w * h * 4) as usize];
    {
        let mut pb = PixelBuffer::from_rgba(&mut a, w, h).unwrap();
        doc.render_page(0, &mut pb).unwrap();
    }
    {
        let mut pb = PixelBuffer::from_rgba(&mut b, w, h).unwrap();
        doc.render_zoom(0, &mut pb, 1.0, 0, 0).unwrap();
    }
    let mut same = 0i64;
    let mut flipped = 0i64;
    for y in 0..h {
        for x in 0..w {
            same += (gray(&a, x, y) - gray(&b, x, y)).abs();
            flipped += (gray(&a, x, y) - gray(&b, x, h - 1 - y)).abs();
        }
    }
    // render_zoom at z=1, no pan must equal render_page (upright, same scale) — not vertically flipped.
    assert!(
        same < flipped,
        "render_zoom(z=1) differs from render_page / is flipped (same={same} flipped={flipped})"
    );
}

// RR4 Fit: Page mode preserves aspect and letterboxes — a portrait/letter page rendered into a
// WIDE buffer is centered with white left/right margins (not stretched edge-to-edge).
#[test]
fn render_fit_page_letterboxes_and_preserves_aspect() {
    let _g = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP render_fit_page_letterboxes: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    let (w, h) = (400u32, 100u32); // wide buffer; a portrait/letter page must letterbox L/R
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut pixels, w, h).unwrap();
    doc.render_fit(0, &mut pb, FitMode::Page, 0.0, 0.0).unwrap();

    let px = pb.bytes();
    let col_white = |x: u32| {
        (0..h).all(|y| {
            let o = ((y * w + x) * 4) as usize;
            px[o] == 255 && px[o + 1] == 255 && px[o + 2] == 255
        })
    };
    assert!(
        col_white(0),
        "left edge is white letterbox (page centered, not stretched)"
    );
    assert!(col_white(w - 1), "right edge is white letterbox");
    assert!(
        px.chunks_exact(4)
            .any(|p| p[0] < 200 || p[1] < 200 || p[2] < 200),
        "the page actually rendered (some ink)"
    );
    assert!(px.chunks_exact(4).all(|p| p[3] == 0xFF), "opaque");
}

// Golden/regression safety net for render-path scratch reuse: render_fit must be byte-identical
// across repeated calls — even after an intervening render at a DIFFERENT size, the failure mode if a
// reused scratch buffer leaked stale pixels. Pins real-PDF render output without a version-fragile
// golden image.
#[test]
fn render_fit_is_deterministic_across_intervening_sizes() {
    let _g = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP render_fit_deterministic: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    let (w, h) = (220u32, 300u32);
    let render_fit = |doc: &PdfBackend| {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
        doc.render_fit(0, &mut pb, FitMode::Page, 0.0, 0.0).unwrap();
        px
    };
    let first = render_fit(&doc);
    // A larger intervening render grows any shared scratch; a stale tail must not bleed into the next.
    {
        let (bw, bh) = (360u32, 460u32);
        let mut px = vec![0u8; (bw * bh * 4) as usize];
        let mut pb = PixelBuffer::from_rgba(&mut px, bw, bh).unwrap();
        doc.render_fit(0, &mut pb, FitMode::Page, 0.0, 0.0).unwrap();
    }
    let second = render_fit(&doc);
    assert_eq!(
        first, second,
        "render_fit is byte-identical regardless of a prior render's size"
    );
}

// RR4 Crop: content_bbox finds a box tighter than the full page (text doesn't fill the sheet),
// and render_cropped renders that region without error.
#[test]
fn content_bbox_is_tighter_than_full_page_and_crops() {
    let _g = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP content_bbox: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).unwrap();
    let bbox = doc
        .content_bbox(0)
        .expect("content detected on a non-blank page");
    assert!(bbox.x0 >= 0.0 && bbox.y0 >= 0.0 && bbox.x1 <= 1.0 && bbox.y1 <= 1.0);
    assert!(
        (bbox.x1 - bbox.x0) < 1.0 || (bbox.y1 - bbox.y0) < 1.0,
        "crop box is tighter than the whole page: {bbox:?}"
    );

    // Rendering the cropped region produces ink (the content fills the buffer), no error.
    let (w, h) = (200u32, 260u32);
    let mut pixels = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut pixels, w, h).unwrap();
    doc.render_cropped(0, &mut pb, bbox, FitMode::Page, 0.0, 0.0)
        .unwrap();
    assert!(
        pb.bytes()
            .chunks_exact(4)
            .any(|p| p[0] < 200 || p[1] < 200 || p[2] < 200),
        "cropped render shows content"
    );
    assert!(pb.bytes().chunks_exact(4).all(|p| p[3] == 0xFF), "opaque");
}

// ADR-INKREAD-0011 — PDF reflow end-to-end through the PdfBackend reflow mode.
#[test]
fn pdf_reflow_toggles_and_reflows_text() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP pdf_reflow_toggles_and_reflows_text: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).expect("open fixture");

    // The fixture draws real text ("inkread M0") → it carries a reflow-able text layer.
    assert!(doc.supports_reflow(), "minimal.pdf has a text layer");

    let (w, h) = (300u32, 400u32);
    let mut warm = vec![0u8; (w * h * 4) as usize];
    // A fixed render first records the viewport the reflow pagination is built against.
    doc.render_page(0, &mut PixelBuffer::from_rgba(&mut warm, w, h).unwrap())
        .expect("fixed render");

    // Fixed-layout: the typesetting setters are inert (RR4 — PDF returns None).
    assert!(doc.set_text_scale(1.5, 0).is_none(), "no reflow while off");
    let source_pages = doc.page_count();

    // Enable reflow → lands on the reflowed page for source page 0.
    let target = doc
        .set_reflow(true, 0)
        .expect("reflow enables with a text layer");
    assert!(target < doc.page_count());

    // The reflowed page renders the reconstructed text via the EPUB layout engine.
    let mut rp = vec![0u8; (w * h * 4) as usize];
    let mut rpb = PixelBuffer::from_rgba(&mut rp, w, h).unwrap();
    doc.render_page(target, &mut rpb).expect("reflow render");
    let inked = rpb.bytes().chunks_exact(4).filter(|p| p[0] < 200).count();
    assert!(inked > 20, "reflowed page shows text: {inked} inked px");

    // With reflow on, the typesetting setters are live and preserve position.
    let p = doc
        .set_text_scale(1.5, target)
        .expect("reflow honors font size");
    let p = doc
        .set_line_spacing(1.8, p)
        .expect("reflow honors line spacing");
    let p = doc.set_alignment(1, p).expect("reflow honors alignment");

    // The reflowed text is searchable through the shared text path.
    assert!(
        !doc.search_page(p, "inkread").is_empty(),
        "search finds reflowed text"
    );

    // Disable → maps back to the source page and restores the fixed page count.
    let back = doc.set_reflow(false, p).expect("reflow disables");
    assert_eq!(back, 0, "reflowed page maps back to source page 0");
    assert_eq!(doc.page_count(), source_pages, "fixed page count restored");
    assert!(doc.set_text_scale(1.0, 0).is_none(), "setters inert again");
}

#[test]
fn pdf_is_magnifiable_until_reflowed() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP pdf_is_magnifiable_until_reflowed: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).expect("open fixture");

    // A fixed-layout page honors zoom (#61, RR25-FR3).
    assert!(doc.is_magnifiable(), "fixed PDF page magnifies");

    // Record the viewport, then reflow → the view is laid out like text and no longer magnifies.
    let (w, h) = (300u32, 400u32);
    let mut warm = vec![0u8; (w * h * 4) as usize];
    doc.render_page(0, &mut PixelBuffer::from_rgba(&mut warm, w, h).unwrap())
        .expect("fixed render");
    let target = doc.set_reflow(true, 0).expect("reflow enables");
    assert!(!doc.is_magnifiable(), "reflowed PDF ignores zoom");

    // Toggling reflow back off restores magnifiability.
    doc.set_reflow(false, target).expect("reflow disables");
    assert!(doc.is_magnifiable(), "fixed page magnifies again");
}

#[test]
fn pdf_selection_pins_none_for_fixed_layout() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP pdf_selection_pins_none_for_fixed_layout: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    let doc = PdfBackend::open(bytes).expect("open fixture");
    // A fixed-layout PDF has a stable integer page, so there is no reflow-stable pin to mint — the
    // digest keeps its page anchor (#46). selection_pins returns None regardless of the rect.
    let whole = crate::document::text_select::NormRect {
        x0: 0.0,
        y0: 0.0,
        x1: 1.0,
        y1: 1.0,
    };
    assert!(
        doc.selection_pins(0, whole).is_none(),
        "no pin for fixed PDF"
    );
}

/// Visual gate (ADR-INKREAD-0011): render the first reflowed pages of a real text PDF to BMPs for
/// human inspection — the target device's screencap comes back black, so we eyeball on the host.
/// Run on demand: `INKREAD_REFLOW_PDF=/path/book.pdf cargo test -p reader-core
/// pdf_reflow_visual_dump -- --ignored --nocapture` → writes `target/reflow-bmp/reflow-NNN.bmp`.
#[test]
#[ignore = "visual gate: needs INKREAD_REFLOW_PDF=<text pdf>; run with --ignored --nocapture"]
fn pdf_reflow_visual_dump() {
    let _s = pdfium_serial();
    let Ok(path) = std::env::var("INKREAD_REFLOW_PDF") else {
        eprintln!("SKIP pdf_reflow_visual_dump: set INKREAD_REFLOW_PDF to a text PDF path");
        return;
    };
    if !host_pdfium_available() {
        eprintln!("SKIP pdf_reflow_visual_dump: host libpdfium UNVERIFIED");
        return;
    }
    let bytes = std::fs::read(&path).expect("pdf readable");
    let doc = PdfBackend::open(bytes).expect("open pdf");
    assert!(doc.supports_reflow(), "no extractable text layer in {path}");

    let (w, h) = (1404u32, 1872u32); // a tablet-class portrait e-ink panel
    let mut warm = vec![0u8; (w * h * 4) as usize];
    doc.render_page(0, &mut PixelBuffer::from_rgba(&mut warm, w, h).unwrap())
        .ok(); // records the viewport for pagination
    let start = doc.set_reflow(true, 0).expect("reflow enables");
    let pages = doc.page_count();

    let out_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/reflow-bmp");
    std::fs::create_dir_all(&out_dir).expect("create out dir");
    for i in start..(start + 6).min(pages) {
        let mut px = vec![0u8; (w * h * 4) as usize];
        doc.render_page(i, &mut PixelBuffer::from_rgba(&mut px, w, h).unwrap())
            .expect("render reflow page");
        let path = out_dir.join(format!("reflow-{i:03}.bmp"));
        write_bmp(&path, &px, w, h);
        eprintln!("wrote {}", path.display());
    }
}

/// Write an RGBA buffer as a 24-bit BMP (bottom-up, BGR) — dependency-free, Preview-openable, and
/// `sips`-convertible to PNG. Used only by the visual gate.
#[cfg(test)]
fn write_bmp(path: &std::path::Path, rgba: &[u8], w: u32, h: u32) {
    use std::io::Write;
    let row_bytes = (w * 3).div_ceil(4) * 4; // each row padded to a 4-byte boundary
    let pad = row_bytes - w * 3;
    let pixels = row_bytes * h;
    let file_size = 54 + pixels;
    let mut out = Vec::with_capacity(file_size as usize);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&file_size.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // reserved
    out.extend_from_slice(&54u32.to_le_bytes()); // pixel data offset
    out.extend_from_slice(&40u32.to_le_bytes()); // DIB header size
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes()); // positive → bottom-up
    out.extend_from_slice(&1u16.to_le_bytes()); // planes
    out.extend_from_slice(&24u16.to_le_bytes()); // bpp
    out.extend_from_slice(&0u32.to_le_bytes()); // no compression
    out.extend_from_slice(&pixels.to_le_bytes());
    out.extend_from_slice(&2835i32.to_le_bytes()); // x ppm
    out.extend_from_slice(&2835i32.to_le_bytes()); // y ppm
    out.extend_from_slice(&0u32.to_le_bytes()); // palette colors
    out.extend_from_slice(&0u32.to_le_bytes()); // important colors
    for y in (0..h).rev() {
        let row = (y * w * 4) as usize;
        for x in 0..w as usize {
            let o = row + x * 4;
            out.push(rgba[o + 2]); // B
            out.push(rgba[o + 1]); // G
            out.push(rgba[o]); // R
        }
        out.extend(std::iter::repeat_n(0u8, pad as usize));
    }
    std::fs::File::create(path)
        .and_then(|mut f| f.write_all(&out))
        .expect("write bmp");
}

// ---- gray zoom tiles + fit scratch reuse (pan/zoom performance) ----

fn minimal_doc() -> PdfBackend {
    let bytes = std::fs::read(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/minimal.pdf"
    ))
    .expect("fixture present");
    PdfBackend::open(bytes).expect("open fixture")
}

fn gray_rect(
    doc: &PdfBackend,
    view: (u32, u32),
    z: f32,
    (x, y, w, h): (i32, i32, u32, u32),
) -> Vec<u8> {
    let mut out = vec![0u8; (w * h) as usize];
    let rect = crate::render::zoom_tiles::ContentRect { x, y, w, h };
    assert!(doc
        .render_zoom_gray(0, view.0, view.1, z, rect, &mut out)
        .expect("gray zoom render"));
    out
}

/// A tile cut from the grid must show the same pixels as the same spot of a bigger window render —
/// otherwise a pan that composes tiles would differ (seams, shifts) from the window it replaced.
#[test]
fn a_gray_zoom_tile_matches_the_same_pixels_of_a_window() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!(
            "SKIP a_gray_zoom_tile_matches_the_same_pixels_of_a_window: host libpdfium UNVERIFIED"
        );
        return;
    }
    let doc = minimal_doc();
    let (vw, vh, z) = (600u32, 800u32, 2.0f32); // content 1200×1600
                                                // A window over the filled rectangle (content y ≈ 1080..1400), and a tile inside it.
    let (wx, wy, ww, wh) = (0, 900, 1200u32, 700u32);
    let window = gray_rect(&doc, (vw, vh), z, (wx, wy, ww, wh));
    let (tx, ty, tw, th) = (512, 1024, 512u32, 512u32);
    let tile = gray_rect(&doc, (vw, vh), z, (tx, ty, tw, th));
    let mut worst = 0u8;
    let mut ink = 0;
    for j in 0..th as i32 {
        for i in 0..tw as i32 {
            let t = tile[(j * tw as i32 + i) as usize];
            let w = window[((ty - wy + j) * ww as i32 + (tx - wx + i)) as usize];
            worst = worst.max(t.abs_diff(w));
            if t < 128 {
                ink += 1;
            }
        }
    }
    assert!(ink > 1000, "the tile has content (ink_px={ink})");
    assert!(worst <= 2, "tile vs window differ by up to {worst} levels");
}

/// The gray render is the RGBA zoom render seen in gray: same geometry, same pixels within
/// anti-aliasing noise. (The fixture is black on white, so R = G = B.)
#[test]
fn the_gray_zoom_render_matches_the_rgba_one() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP the_gray_zoom_render_matches_the_rgba_one: host libpdfium UNVERIFIED");
        return;
    }
    let doc = minimal_doc();
    let (vw, vh, z, ox, oy) = (600u32, 800u32, 2.0f32, 300i32, 700i32);
    let mut px = vec![0u8; (vw * vh * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut px, vw, vh).unwrap();
    doc.render_zoom(0, &mut pb, z, ox, oy).unwrap();
    let gray = gray_rect(&doc, (vw, vh), z, (ox, oy, vw, vh));
    let off = pb
        .bytes()
        .chunks_exact(4)
        .zip(gray.iter())
        .filter(|(p, g)| p[0].abs_diff(**g) > 8)
        .count();
    let ink = gray.iter().filter(|g| **g < 128).count();
    assert!(ink > 1000, "the window has content (ink_px={ink})");
    assert!(
        off * 1000 <= (vw * vh) as usize,
        "{off} pixels differ by more than 8 levels"
    );
}

/// Panning an overflowing fit (fit-to-width on a page taller than the panel) reuses the page
/// already rendered into the scratch — and the result is byte-identical to a fresh render.
#[test]
fn panning_a_fit_to_width_page_reuses_the_render_and_matches_a_fresh_one() {
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP panning_a_fit_to_width_page_reuses_the_render: host libpdfium UNVERIFIED");
        return;
    }
    let (w, h) = (600u32, 300u32); // a 300×400 pt page fit to 600 wide is 800 tall → overflows
    let render = |doc: &PdfBackend, pan: f32| {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
        doc.render_fit(0, &mut pb, FitMode::Width, 0.0, pan)
            .unwrap();
        px
    };
    let warm = minimal_doc();
    let top = render(&warm, 0.0);
    let key = warm.fit_key.get();
    assert!(key.is_some(), "the scratch now names what it holds");
    let panned = render(&warm, 0.7);
    assert_eq!(warm.fit_key.get(), key, "the pan did not re-render");
    assert_ne!(top, panned, "the pan moved the window");
    assert_eq!(panned, render(&minimal_doc(), 0.7), "reuse == fresh render");
    // A different fit is a different key: it must render, not reuse.
    let mut px = vec![0u8; (w * h * 4) as usize];
    let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
    warm.render_fit(0, &mut pb, FitMode::Height, 0.0, 0.0)
        .unwrap();
    assert_ne!(warm.fit_key.get(), key);
}

/// End to end on a real page: a gray-panel session serves a pan from warm tiles, and what it shows
/// is the RGBA zoom render (the colour-panel path) seen in gray.
#[test]
fn a_session_pans_a_real_page_from_tiles_and_matches_the_rgba_path() {
    use crate::render::Viewport;
    use crate::session::ReaderSession;
    use device_eink::DeviceCapabilities;
    let _s = pdfium_serial();
    if !host_pdfium_available() {
        eprintln!("SKIP a_session_pans_a_real_page_from_tiles: host libpdfium UNVERIFIED");
        return;
    }
    let (w, h) = (600u32, 800u32);
    let gray_caps = DeviceCapabilities::controllable_epd();
    let mut colour_caps = gray_caps;
    colour_caps.color_screen = true;
    let mut gray =
        ReaderSession::with_document(Box::new(minimal_doc()), gray_caps, Viewport::new(w, h, 226));
    let mut rgba = ReaderSession::with_document(
        Box::new(minimal_doc()),
        colour_caps,
        Viewport::new(w, h, 226),
    );
    let frame = |s: &mut ReaderSession| {
        let mut px = vec![0u8; (w * h * 4) as usize];
        let mut pb = PixelBuffer::from_rgba(&mut px, w, h).unwrap();
        s.render_current(&mut pb).unwrap();
        px
    };
    gray.set_zoom(2.0, 0.5, 0.5);
    frame(&mut gray);
    while gray.prefetch_zoom_tiles(8).unwrap() {}
    let held = gray.caches().zoom_tiles().len();
    assert!(held > 0, "the neighbourhood was warmed");
    for (px_, py_) in [(0.3, 0.6), (0.6, 0.8)] {
        gray.set_zoom(2.0, px_, py_);
        rgba.set_zoom(2.0, px_, py_);
        let g = frame(&mut gray);
        let c = frame(&mut rgba);
        let off = g
            .chunks_exact(4)
            .zip(c.chunks_exact(4))
            .filter(|(a, b)| a[0].abs_diff(b[0]) > 8)
            .count();
        let ink = g.chunks_exact(4).filter(|p| p[0] < 128).count();
        assert!(ink > 1000, "pan ({px_},{py_}) shows content (ink_px={ink})");
        assert!(
            off * 1000 <= (w * h) as usize,
            "pan ({px_},{py_}): {off} px differ"
        );
    }
    assert_eq!(
        gray.caches().zoom_tiles().len(),
        held,
        "the pans rendered no new tiles"
    );
}
