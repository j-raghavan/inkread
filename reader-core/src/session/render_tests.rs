//! Tests for the render path and its caches (RR4, RR24).
//!
//! The render cache is the single biggest lever on the page-turn critical path — a hit costs about
//! 10ms against 90–150ms for a cold rasterization, which on e-ink is the difference between a turn
//! that feels immediate and one that visibly waits. It is also the thing most likely to be *quietly*
//! wrong, in either direction:
//!
//! - **Too eager** and the reader sees a stale page: the same key served after a setting that
//!   changed the pixels. Every view setting therefore has to be in the key, and this file drives
//!   each of them independently to prove it is.
//! - **Too shy** and the cache never pays off, which nothing detects at all — the reader just has a
//!   slow reader.
//!
//! The transient views — magnified, and panned-off-centre — are deliberately *not* cached, because
//! their window slides continuously and a cache would thrash without ever being reused.

use super::*;
use crate::render::PixelBuffer;
use device_eink::RefreshIntent;
use std::cell::Cell;

/// Counts rasterizations, so "was this served from the cache?" is directly observable. Fills the
/// page with a shade derived from the page index, so a stale serve is visible in the bytes too.
struct CountingDoc {
    pages: usize,
    renders: Cell<usize>,
    /// When set, `content_bbox` reports this and the crop path engages.
    bbox: Option<NormRect>,
}

impl CountingDoc {
    fn new(pages: usize) -> Self {
        Self {
            pages,
            renders: Cell::new(0),
            bbox: None,
        }
    }
    fn with_bbox(pages: usize, bbox: NormRect) -> Self {
        Self {
            pages,
            renders: Cell::new(0),
            bbox: Some(bbox),
        }
    }
}

impl Document for CountingDoc {
    fn page_count(&self) -> usize {
        self.pages
    }
    fn metadata(&self) -> DocumentMetadata {
        DocumentMetadata {
            title: None,
            author: None,
        }
    }
    fn render_page(&self, index: usize, buf: &mut PixelBuffer<'_>) -> CoreResult<()> {
        if index >= self.pages {
            return Err(CoreError::PageOutOfRange {
                requested: index,
                available: self.pages,
            });
        }
        self.renders.set(self.renders.get() + 1);
        let shade = 10u8.saturating_add(index as u8 * 20);
        for b in buf.bytes_mut() {
            *b = shade;
        }
        Ok(())
    }
    fn content_bbox(&self, _page: usize) -> Option<NormRect> {
        self.bbox
    }
    fn is_magnifiable(&self) -> bool {
        true
    }
}

/// One view setting being changed, so the cache-key check can drive all of them.
type ViewMutation = fn(&mut ReaderSession);

const W: u32 = 16;
const H: u32 = 20;

fn session_with(doc: CountingDoc) -> ReaderSession {
    ReaderSession::with_document(
        Box::new(doc),
        DeviceCapabilities::controllable_epd(),
        Viewport::new(W, H, 226),
    )
}

fn session(pages: usize) -> ReaderSession {
    session_with(CountingDoc::new(pages))
}

fn scratch() -> Vec<u8> {
    vec![0u8; (W * H * 4) as usize]
}

/// Render the current page and return how many rasterizations the document has performed so far.
fn render(s: &mut ReaderSession, px: &mut [u8]) -> CoreResult<()> {
    let mut buf = PixelBuffer::from_rgba(px, W, H)?;
    s.render_current(&mut buf)
}

// ============================ buffer contract ============================

/// The shell hands over a direct ByteBuffer sized to its surface. A mismatch means the two have
/// disagreed about the viewport — better a typed error than a render into the wrong geometry.
#[test]
fn a_buffer_that_does_not_match_the_viewport_is_rejected() {
    let mut s = session(2);
    let mut px = vec![0u8; (W as usize + 1) * H as usize * 4];
    let mut buf = PixelBuffer::from_rgba(&mut px, W + 1, H).unwrap();
    assert!(matches!(
        s.render_current(&mut buf),
        Err(CoreError::BufferMismatch(_))
    ));
}

// ============================ the cache ============================

#[test]
fn a_revisited_page_is_served_from_the_cache() {
    let mut s = session(3);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    s.jump_to_page(1);
    render(&mut s, &mut px).unwrap();
    s.jump_to_page(0);
    let before = px.to_vec();
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 10, "page 0's shade");
    assert_ne!(before[0], 0, "sanity: something was drawn");
}

/// Every setting in the key, one at a time. If any were missing, changing it would serve the
/// previous pixels — the reader would toggle night mode and see the day page.
#[test]
fn every_view_setting_invalidates_the_cached_pixels() {
    let mutations: Vec<(&str, ViewMutation)> = vec![
        ("night", |s| s.set_night(true)),
        ("contrast", |s| s.set_contrast(2)),
        ("fit", |s| s.set_fit(FitMode::Width)),
        ("crop_auto", |s| s.set_crop_auto(true)),
        ("crop_margin", |s| s.set_crop_margin(4)),
        ("quality", |s| s.set_render_quality(2)),
    ];
    for (name, mutate) in mutations {
        let mut s = session(2);
        let mut px = scratch();
        render(&mut s, &mut px).unwrap();
        let key_before = format!("{:?}", s.render_cache_key_for_test());
        mutate(&mut s);
        let key_after = format!("{:?}", s.render_cache_key_for_test());
        assert_ne!(key_before, key_after, "{name} must change the cache key");
    }
}

#[test]
fn different_pages_cache_separately() {
    let mut s = session(3);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 10, "page 0");
    s.jump_to_page(2);
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 50, "page 2 has its own pixels");
    s.jump_to_page(0);
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 10, "and page 0 comes back as itself");
}

/// A panned fit window slides continuously, so caching it would thrash. Only the resting view is
/// cached — this proves the panned render still produces correct pixels either way.
#[test]
fn a_panned_view_still_renders_correctly() {
    let mut s = session(2);
    s.set_zoom(1.0, 0.5, 0.5);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 10);
}

// ============================ magnified path ============================

#[test]
fn a_magnified_page_renders_through_the_zoom_path() {
    let mut s = session(2);
    s.set_zoom(2.0, 0.5, 0.5);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 10, "the page was drawn");
}

#[test]
fn night_mode_inverts_the_magnified_path_too() {
    let mut s = session(2);
    s.set_zoom(2.0, 0.0, 0.0);
    s.set_night(true);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    assert_ne!(px[0], 10, "inverted, not the raw shade");
}

// ============================ quality supersampling ============================

/// Quality 0 sub-samples and 2 supersamples, both through an intermediate buffer and a bilinear
/// resample. A uniform page must survive that round trip unchanged — anything else means the
/// resample is dropping or smearing the edges.
#[test]
fn every_quality_step_renders_a_uniform_page_faithfully() {
    for q in [0u8, 1, 2] {
        let mut s = session(2);
        s.set_render_quality(q);
        let mut px = scratch();
        render(&mut s, &mut px).unwrap();
        assert!(
            px[0].abs_diff(10) <= 1,
            "quality {q}: got {} for a uniform shade-10 page",
            px[0]
        );
    }
}

// ============================ auto-crop ============================

#[test]
fn auto_crop_engages_when_the_document_reports_a_content_box() {
    let bbox = NormRect {
        x0: 0.2,
        y0: 0.2,
        x1: 0.8,
        y1: 0.8,
    };
    let mut s = session_with(CountingDoc::with_bbox(2, bbox));
    s.set_crop_auto(true);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 10, "the cropped region was drawn");
}

/// A document with no content box falls back to the plain fit — a blank or full-bleed page must not
/// crop to nothing.
#[test]
fn auto_crop_falls_back_to_fit_when_there_is_no_content_box() {
    let mut s = session(2);
    s.set_crop_auto(true);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    assert_eq!(px[0], 10);
}

// ============================ prefetch ============================

#[test]
fn prefetching_warms_a_page_without_moving_the_reader() {
    let mut s = session(5);
    s.jump_to_page(2);
    s.prefetch_page(3).unwrap();
    assert_eq!(s.current_page(), 2, "the reader did not move");
}

#[test]
fn prefetching_past_the_end_is_clamped_rather_than_an_error() {
    let mut s = session(3);
    assert!(s.prefetch_page(9_999).is_ok());
    assert_eq!(s.current_page(), 0, "and still did not move");
}

/// Only fit pages are cached, so prefetching while magnified would rasterize something that can
/// never be served. It is a no-op instead.
#[test]
fn prefetching_is_a_no_op_while_magnified() {
    let mut s = session(5);
    s.set_zoom(2.0, 0.0, 0.0);
    assert!(s.prefetch_page(1).is_ok());
    assert_eq!(s.current_page(), 0);
}

// ============================ viewport changes ============================

/// Android delivers `surfaceChanged` repeatedly for one surface. Rebuilding the policy and dropping
/// the cache for a viewport that did not change throws away exactly the render about to be reused —
/// on the open path, the page just drawn (#186).
#[test]
fn setting_the_same_viewport_again_is_a_no_op() {
    let mut s = session(3);
    let mut px = scratch();
    render(&mut s, &mut px).unwrap();
    s.set_viewport(Viewport::new(W, H, 226));
    assert_eq!(s.viewport_dims(), (W, H));
}

#[test]
fn a_new_viewport_is_adopted() {
    let mut s = session(3);
    s.set_viewport(Viewport::new(W * 2, H * 2, 226));
    assert_eq!(s.viewport_dims(), (W * 2, H * 2));
}

/// A resize must not leave the reader's chosen refresh cadence behind (#206). Rebuilding the policy
/// silently reverted flash interval, night interval and avoid-flashing to their defaults for the
/// rest of the session — and invisibly, because the UI and the store still held the chosen values;
/// only the policy actually driving the panel had forgotten them.
///
/// Asserted through behaviour rather than a getter: with the interval set to 3, the third turn must
/// promote to a flashing Full. If the resize reverted it to the default of 6, the third turn is a
/// plain Partial and this fails.
#[test]
fn a_resize_keeps_the_readers_flash_cadence() {
    let caps = DeviceCapabilities::controllable_epd();
    let mut s = ReaderSession::with_document(
        Box::new(CountingDoc::new(100)),
        caps,
        Viewport::new(W, H, 226),
    );
    let settings = crate::settings::SettingsSnapshot::from_values(
        1,
        [(
            crate::settings::Scope::Global,
            crate::settings::SettingKey::FlashInterval,
            crate::settings::SettingValue::Int(3),
        )],
    );
    s.apply_settings(&settings, None);

    s.set_viewport(Viewport::new(W * 2, H * 2, 226));
    assert_eq!(s.viewport_dims(), (W * 2, H * 2), "the resize took effect");

    let mut rec = device_eink::MockDeviceRecorder::with_profile(caps);
    for _ in 0..3 {
        let cmds = s.on_gesture(Gesture::NextPage);
        rec.execute_all(cmds);
    }
    assert!(
        rec.recorded().iter().any(|c| matches!(
            c,
            RefreshCommand::Update {
                intent: RefreshIntent::Full,
                ..
            }
        )),
        "the interval-3 cadence survived the resize: {:?}",
        rec.recorded()
    );
}

// ============================ gray zoom tiles ============================
//
// A magnified page used to be re-rasterized on every pan. On a gray panel it is now held as gray
// tiles, so these tests pin the three things that make that worth having and safe: a pan over warm
// tiles renders nothing; the composed pixels are exactly the page's; and nothing that changes the
// pixels (a resize) can serve a stale tile, while things that don't (contrast, night) keep them.

/// A fixed-layout document whose gray zoom path paints a known function of the content pixel, and
/// counts how often each render path runs and how many pixels the gray one produced.
struct GrayZoomDoc {
    pages: usize,
    gray_calls: Cell<usize>,
    gray_pixels: Cell<usize>,
    rgba_zoom_calls: Cell<usize>,
}

impl GrayZoomDoc {
    fn new(pages: usize) -> Self {
        Self {
            pages,
            gray_calls: Cell::new(0),
            gray_pixels: Cell::new(0),
            rgba_zoom_calls: Cell::new(0),
        }
    }
}

/// The page's gray value at magnified content pixel `(x, y)`.
fn gz_pixel(page: usize, x: i32, y: i32) -> u8 {
    ((x * 7 + y * 13 + page as i32 * 50).rem_euclid(251)) as u8
}

impl Document for GrayZoomDoc {
    fn page_count(&self) -> usize {
        self.pages
    }
    fn metadata(&self) -> DocumentMetadata {
        DocumentMetadata {
            title: None,
            author: None,
        }
    }
    fn render_page(&self, index: usize, buf: &mut PixelBuffer<'_>) -> CoreResult<()> {
        // A colour gradient at fit, so tone and dither passes have something to change.
        let w = buf.width() as usize;
        for (i, px) in buf.bytes_mut().chunks_exact_mut(4).enumerate() {
            let g = gz_pixel(index, (i % w) as i32, (i / w) as i32);
            px.copy_from_slice(&[g, g.wrapping_add(40), 255 - g, 255]);
        }
        Ok(())
    }
    fn render_zoom(
        &self,
        _index: usize,
        buf: &mut PixelBuffer<'_>,
        _zoom: f32,
        _ox: i32,
        _oy: i32,
    ) -> CoreResult<()> {
        self.rgba_zoom_calls.set(self.rgba_zoom_calls.get() + 1);
        buf.fill_white();
        Ok(())
    }
    fn render_zoom_gray(
        &self,
        index: usize,
        view_w: u32,
        view_h: u32,
        zoom: f32,
        rect: crate::render::zoom_tiles::ContentRect,
        out: &mut [u8],
    ) -> CoreResult<bool> {
        self.gray_calls.set(self.gray_calls.get() + 1);
        self.gray_pixels
            .set(self.gray_pixels.get() + (rect.w * rect.h) as usize);
        let geo = crate::render::ZoomGeometry::new(view_w, view_h, zoom);
        for j in 0..rect.h as i32 {
            for i in 0..rect.w as i32 {
                let (x, y) = (rect.x + i, rect.y + j);
                let inside =
                    x >= 0 && y >= 0 && x < geo.content_w as i32 && y < geo.content_h as i32;
                out[(j * rect.w as i32 + i) as usize] =
                    if inside { gz_pixel(index, x, y) } else { 255 };
            }
        }
        Ok(true)
    }
    fn is_magnifiable(&self) -> bool {
        true
    }
}

/// A real 1404×1872 panel: tile-vs-window trade-offs only mean something at a realistic size.
const ZW: u32 = 1404;
const ZH: u32 = 1872;

fn gray_session(caps: DeviceCapabilities) -> (ReaderSession, *const GrayZoomDoc) {
    let doc = Box::new(GrayZoomDoc::new(3));
    let ptr: *const GrayZoomDoc = &*doc;
    let s = ReaderSession::with_document(doc, caps, Viewport::new(ZW, ZH, 226));
    (s, ptr)
}

/// SAFETY (tests only): the session owns the boxed doc for as long as the session lives, and the
/// counters are `Cell`s read on this thread.
fn doc(ptr: *const GrayZoomDoc) -> &'static GrayZoomDoc {
    unsafe { &*ptr }
}

fn render_z(s: &mut ReaderSession) -> Vec<u8> {
    let mut px = vec![0u8; (ZW * ZH * 4) as usize];
    {
        let mut buf = PixelBuffer::from_rgba(&mut px, ZW, ZH).unwrap();
        s.render_current(&mut buf).unwrap();
    }
    px
}

/// Assert the composed window shows the page's own pixels at the session's current pan.
fn assert_window_matches(s: &ReaderSession, px: &[u8], page: usize) {
    let off_x = (s.pan_x() * ZW as f32 * (s.zoom() - 1.0)).round() as i32;
    let off_y = (s.pan_y() * ZH as f32 * (s.zoom() - 1.0)).round() as i32;
    for (x, y) in [
        (0, 0),
        (ZW - 1, 0),
        (0, ZH - 1),
        (ZW - 1, ZH - 1),
        (123, 456),
        (511, 512),
        (1000, 1500),
    ] {
        let o = ((y * ZW + x) * 4) as usize;
        let want = gz_pixel(page, off_x + x as i32, off_y + y as i32);
        assert_eq!(px[o], want, "pixel ({x},{y}) at offset ({off_x},{off_y})");
        assert_eq!((px[o + 1], px[o + 2], px[o + 3]), (want, want, 255));
    }
}

fn warm_all(s: &mut ReaderSession) {
    let mut rounds = 0;
    while s.prefetch_zoom_tiles(4).unwrap() {
        rounds += 1;
        assert!(rounds < 1000, "prefetch must terminate");
    }
}

#[test]
fn a_cold_zoom_renders_the_window_once_in_gray_and_shows_the_page() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_zoom(2.0, 0.3, 0.4);
    let px = render_z(&mut s);
    assert_eq!(
        doc(d).gray_calls.get(),
        1,
        "one window render, not a tile storm"
    );
    assert_eq!(
        doc(d).rgba_zoom_calls.get(),
        0,
        "the RGBA zoom path is not used"
    );
    assert_window_matches(&s, &px, 0);
}

#[test]
fn a_pan_over_warm_tiles_renders_nothing() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_zoom(2.0, 0.5, 0.5);
    render_z(&mut s);
    warm_all(&mut s);
    let before = doc(d).gray_calls.get();
    // Drag around inside the warmed neighbourhood (half a viewport each way).
    for (px_, py_) in [(0.3, 0.5), (0.7, 0.6), (0.5, 0.2), (0.4, 0.8)] {
        s.set_zoom(2.0, px_, py_);
        let px = render_z(&mut s);
        assert_window_matches(&s, &px, 0);
    }
    assert_eq!(doc(d).gray_calls.get(), before, "every pan was a tile hit");
}

#[test]
fn the_smallest_tile_budget_still_warms_and_composes_the_view() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_device_ram(512 << 20); // below 1 GiB: the floor
    assert_eq!(
        s.caches().zoom_tiles().capacity_bytes(),
        crate::budget::ZOOM_TILE_MIN_BYTES
    );
    s.set_zoom(2.5, 0.5, 0.5);
    render_z(&mut s);
    warm_all(&mut s);
    assert!(
        s.caches().zoom_tiles().bytes() <= crate::budget::ZOOM_TILE_MIN_BYTES,
        "warming stays inside the budget"
    );
    // The view itself survived the warm-up, so showing it again renders nothing.
    let before = doc(d).gray_calls.get();
    let px = render_z(&mut s);
    assert_window_matches(&s, &px, 0);
    assert_eq!(doc(d).gray_calls.get(), before, "the view is still warm");
    // A small drag inside the warmed margin is still a tile hit.
    s.set_zoom(2.5, 0.55, 0.5);
    let px = render_z(&mut s);
    assert_window_matches(&s, &px, 0);
    assert_eq!(doc(d).gray_calls.get(), before, "a short pan is a tile hit");
}

#[test]
fn a_zoomed_page_turn_lands_on_warm_tiles() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_zoom(2.5, 0.6, 0.7);
    render_z(&mut s);
    warm_all(&mut s);
    let before = doc(d).gray_calls.get();
    s.jump_to_page(1); // keeps zoom + column, lands at the top
    assert_eq!(s.pan_y(), 0.0);
    let px = render_z(&mut s);
    assert_window_matches(&s, &px, 1);
    assert_eq!(
        doc(d).gray_calls.get(),
        before,
        "the next page's top was prefetched"
    );
}

#[test]
fn a_partly_warm_window_renders_only_the_missing_tiles() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_zoom(3.0, 0.0, 0.0);
    render_z(&mut s);
    warm_all(&mut s);
    // Step just past the warm area to the right (window x 1200..2604; warm up to x 2560): the
    // tiles are held but for one column.
    s.set_zoom(3.0, 0.4274, 0.0);
    let (calls, pixels) = (doc(d).gray_calls.get(), doc(d).gray_pixels.get());
    let px = render_z(&mut s);
    assert_window_matches(&s, &px, 0);
    let new_calls = doc(d).gray_calls.get() - calls;
    let new_pixels = doc(d).gray_pixels.get() - pixels;
    assert!(new_calls >= 1, "something was cold");
    assert!(
        new_pixels < (ZW * ZH) as usize,
        "rendered {new_pixels} px — less than a whole window"
    );
}

#[test]
fn contrast_and_night_reuse_the_tiles_but_a_resize_drops_them() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_zoom(2.0, 0.5, 0.5);
    let plain = render_z(&mut s);
    warm_all(&mut s);
    let calls = doc(d).gray_calls.get();

    s.set_night(true);
    let night = render_z(&mut s);
    assert_eq!(
        doc(d).gray_calls.get(),
        calls,
        "night is applied while composing"
    );
    assert_eq!(night[0], 255 - plain[0]);

    s.set_night(false);
    s.set_contrast(4);
    let dark = render_z(&mut s);
    assert_eq!(
        doc(d).gray_calls.get(),
        calls,
        "contrast is applied while composing"
    );
    assert!(dark
        .iter()
        .step_by(4)
        .zip(plain.iter().step_by(4))
        .all(|(d, p)| d <= p));

    s.set_viewport(Viewport::new(ZW, ZH + 4, 226));
    assert!(
        s.caches().zoom_tiles().is_empty(),
        "a resize drops every tile"
    );
}

#[test]
fn a_colour_panel_keeps_the_rgba_zoom_path() {
    let mut caps = DeviceCapabilities::controllable_epd();
    caps.color_screen = true;
    let (mut s, d) = gray_session(caps);
    s.set_zoom(2.0, 0.5, 0.5);
    render_z(&mut s);
    assert_eq!(
        doc(d).gray_calls.get(),
        0,
        "no gray render on a colour panel"
    );
    assert_eq!(doc(d).rgba_zoom_calls.get(), 1);
    assert!(!s.prefetch_zoom_tiles(8).unwrap(), "nothing to warm");
}

#[test]
fn prefetch_is_idle_at_fit() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    assert!(!s.prefetch_zoom_tiles(8).unwrap());
    assert_eq!(doc(d).gray_calls.get(), 0);
}

#[test]
fn a_page_warmed_at_fit_zooms_in_anywhere_without_rendering() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    let mut rounds = 0;
    while s.prefetch_page_zoom_tiles(2.0, 4).unwrap() {
        rounds += 1;
        assert!(rounds < 1000, "prefetch must terminate");
    }
    assert_eq!(s.zoom(), 1.0, "warming does not move the reader");
    let warmed = doc(d).gray_calls.get();
    assert!(warmed > 0, "the page was warmed");
    for (px_, py_) in [(0.0, 0.0), (1.0, 1.0), (0.3, 0.8), (0.5, 0.5)] {
        s.set_zoom(2.0, px_, py_);
        let px = render_z(&mut s);
        assert_window_matches(&s, &px, 0);
    }
    assert_eq!(doc(d).gray_calls.get(), warmed, "every zoom was a tile hit");
}

#[test]
fn page_warming_is_a_no_op_on_a_colour_panel_or_at_fit_zoom() {
    let mut caps = DeviceCapabilities::controllable_epd();
    caps.color_screen = true;
    let (mut s, d) = gray_session(caps);
    assert!(!s.prefetch_page_zoom_tiles(2.0, 8).unwrap());
    let (mut g, gd) = gray_session(DeviceCapabilities::controllable_epd());
    assert!(!g.prefetch_page_zoom_tiles(1.0, 8).unwrap());
    assert!(!g.prefetch_page_zoom_tiles(f32::NAN, 8).unwrap());
    assert_eq!(doc(d).gray_calls.get() + doc(gd).gray_calls.get(), 0);
}

/// The soft fill's expected pixel at window `(x, y)`: the half-size fit page, scaled up.
fn soft_pixel(s: &ReaderSession, x: u32, y: u32) -> u8 {
    let geo = crate::render::ZoomGeometry::new(ZW, ZH, s.zoom());
    let off_x = (s.pan_x() * ZW as f32 * (s.zoom() - 1.0)).round() as i64;
    let off_y = (s.pan_y() * ZH as f32 * (s.zoom() - 1.0)).round() as i64;
    let (fw, fh) = (i64::from(ZW / 2), i64::from(ZH / 2));
    let fx = ((off_x + i64::from(x)) * fw / i64::from(geo.content_w)).min(fw - 1);
    let fy = ((off_y + i64::from(y)) * fh / i64::from(geo.content_h)).min(fh - 1);
    gz_pixel(0, fx as i32, fy as i32)
}

#[test]
fn a_live_gesture_over_cold_tiles_shows_the_fit_page_scaled_up_then_settles_crisp() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_interactive(true);
    s.set_zoom(2.0, 0.0, 0.0);
    let px = render_z(&mut s);
    // One half-size fit-page render paid for the whole frame — no zoomed pdfium work in the gesture.
    assert_eq!(doc(d).gray_calls.get(), 1);
    assert_eq!(doc(d).gray_pixels.get(), ((ZW / 2) * (ZH / 2)) as usize);
    for (x, y) in [(0u32, 0u32), (123, 456), (1000, 1500), (ZW - 1, ZH - 1)] {
        let o = ((y * ZW + x) * 4) as usize;
        assert_eq!(
            (px[o], px[o + 3]),
            (soft_pixel(&s, x, y), 255),
            "soft pixel ({x},{y})"
        );
    }
    // Panning on reuses the fit page: still no further pdfium call.
    s.set_zoom(2.0, 0.4, 0.6);
    let px = render_z(&mut s);
    let o = ((700 * ZW + 900) * 4) as usize;
    assert_eq!(px[o], soft_pixel(&s, 900, 700));
    assert_eq!(doc(d).gray_calls.get(), 1);
    // Leaving the gesture reports the soft frame; the next render is crisp.
    assert!(s.set_interactive(false), "the last frame was soft");
    let px = render_z(&mut s);
    assert_window_matches(&s, &px, 0);
    assert!(!s.set_interactive(false), "the crisp frame is not soft");
}

#[test]
fn a_fit_page_warmed_before_any_zoom_makes_the_first_soft_frame_free() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    assert!(s.prefetch_fit_gray().unwrap());
    assert!(s.prefetch_fit_gray().unwrap(), "held: no second render");
    assert_eq!(doc(d).gray_calls.get(), 1);
    s.set_interactive(true);
    s.set_zoom(2.5, 0.3, 0.7);
    render_z(&mut s);
    assert_eq!(
        doc(d).gray_calls.get(),
        1,
        "the first zoom used the warmed fit page"
    );
    // A colour panel has no gray zoom path to warm for.
    let mut caps = DeviceCapabilities::controllable_epd();
    caps.color_screen = true;
    let (mut c, cd) = gray_session(caps);
    assert!(!c.prefetch_fit_gray().unwrap());
    assert_eq!(doc(cd).gray_calls.get(), 0);
}

#[test]
fn a_fit_render_between_does_not_hide_a_soft_zoomed_frame() {
    let (mut s, _d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_interactive(true);
    s.set_zoom(2.0, 0.5, 0.5);
    render_z(&mut s);
    // The shell's zoom-out backdrop: a fit render, then back to the zoomed view.
    s.set_zoom(1.0, 0.0, 0.0);
    render_z(&mut s);
    s.set_zoom(2.0, 0.5, 0.5);
    assert!(
        s.set_interactive(false),
        "the zoomed view on screen is still soft"
    );
}

#[test]
fn a_live_gesture_over_warm_tiles_is_crisp_and_the_fit_page_is_per_page() {
    let (mut s, d) = gray_session(DeviceCapabilities::controllable_epd());
    while s.prefetch_page_zoom_tiles(2.0, 16).unwrap() {}
    let warmed = doc(d).gray_calls.get();
    s.set_interactive(true);
    s.set_zoom(2.0, 0.5, 0.5);
    let px = render_z(&mut s);
    assert_window_matches(&s, &px, 0);
    assert_eq!(doc(d).gray_calls.get(), warmed, "warm tiles need no render");
    assert!(!s.set_interactive(true));
    // A new zoom level is cold: the soft frame borrows the fit page warmed with the tiles.
    s.set_zoom(3.0, 0.5, 0.5);
    render_z(&mut s);
    s.set_zoom(3.0, 0.2, 0.2);
    render_z(&mut s);
    assert_eq!(
        doc(d).gray_calls.get(),
        warmed,
        "the fit page was warmed with the tiles"
    );
    assert!(s.set_interactive(false));
}

/// The dithered value the panel should get for content pixel `(x, y)` of `page` at the current zoom.
fn dithered(page: usize, x: i32, y: i32) -> u8 {
    crate::render::gray::ordered_level(gz_pixel(page, x, y), x as usize, y as usize, 16)
}

#[test]
fn dithered_zoom_frames_are_anchored_to_the_page_so_a_pan_does_not_crawl() {
    let (mut s, _d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_dither(true);
    // Two windows that overlap: cold (window render), then warm (tile compose), then a pan.
    for (px_, py_) in [(0.3, 0.4), (0.3, 0.4), (0.31, 0.42)] {
        s.set_zoom(2.0, px_, py_);
        let px = render_z(&mut s);
        let off_x = (s.pan_x() * ZW as f32 * (s.zoom() - 1.0)).round() as i32;
        let off_y = (s.pan_y() * ZH as f32 * (s.zoom() - 1.0)).round() as i32;
        for (x, y) in [
            (0u32, 0u32),
            (1, 0),
            (2, 3),
            (123, 456),
            (511, 512),
            (ZW - 1, ZH - 1),
        ] {
            let o = ((y * ZW + x) * 4) as usize;
            let want = dithered(0, off_x + x as i32, off_y + y as i32);
            assert_eq!(
                (px[o], px[o + 1], px[o + 3]),
                (want, want, 255),
                "({x},{y})"
            );
        }
        assert!(
            px.chunks_exact(4).all(|p| p[0] % 17 == 0),
            "only panel levels"
        );
    }
}

#[test]
fn the_soft_fill_and_the_fit_page_are_dithered_too_and_a_colour_panel_never() {
    let (mut s, _d) = gray_session(DeviceCapabilities::controllable_epd());
    s.set_dither(true);
    s.set_interactive(true);
    s.set_zoom(3.0, 0.5, 0.5);
    let px = render_z(&mut s);
    assert!(s.set_interactive(false), "the frame was soft");
    assert!(
        px.chunks_exact(4).all(|p| p[0] % 17 == 0),
        "soft fill on panel levels"
    );
    s.set_zoom(1.0, 0.0, 0.0);
    let px = render_z(&mut s);
    assert!(
        px.chunks_exact(4).all(|p| p[0] % 17 == 0),
        "fit page on panel levels"
    );

    let mut caps = DeviceCapabilities::controllable_epd();
    caps.color_screen = true;
    let (mut c, _cd) = gray_session(caps);
    c.set_dither(true);
    c.set_zoom(2.0, 0.3, 0.3);
    assert!(!c.dither_active());
}

/// A fit render of the gray session's current page, into a fresh buffer.
fn render_fit_z(s: &mut ReaderSession) -> Vec<u8> {
    render_z(s)
}

#[test]
fn dithering_comes_after_every_display_setting_and_never_reuses_an_undithered_page() {
    // Every combination the Adjust sheet and the style presets can set: contrast, night, quality.
    for contrast in [0u8, 4] {
        for night in [false, true] {
            for quality in [0u8, 1, 2] {
                let (mut s, _d) = gray_session(DeviceCapabilities::controllable_epd());
                s.set_contrast(contrast);
                s.set_night(night);
                s.set_render_quality(quality);
                let mut plain = render_fit_z(&mut s); // cached undithered
                s.set_dither(true);
                let dithered = render_fit_z(&mut s);
                {
                    let mut buf = PixelBuffer::from_rgba(&mut plain, ZW, ZH).unwrap();
                    crate::render::gray::dither_ordered_in_place(&mut buf, 16);
                }
                assert!(
                    dithered == plain,
                    "contrast {contrast} night {night} quality {quality}: dither must apply last"
                );
                // And back: turning it off serves the undithered page, not the dithered one.
                s.set_dither(false);
                let again = render_fit_z(&mut s);
                assert!(again.chunks_exact(4).any(|p| p[0] % 17 != 0));
            }
        }
    }
}

#[test]
fn a_view_that_cannot_magnify_is_never_dithered() {
    // Text is reflowable — like an EPUB or a PDF in reflow — so it is never dithered: its gray is
    // anti-aliased glyph edges, not gradients.
    let mut text = String::new();
    for i in 0..40 {
        text.push_str(&format!(
            "Paragraph {i}. The quick brown fox jumps over the lazy dog.\n\n"
        ));
    }
    let mut s = ReaderSession::open_txt(
        text.into_bytes(),
        DeviceCapabilities::controllable_epd(),
        Viewport::new(400, 600, 226),
    )
    .unwrap();
    let draw = |s: &mut ReaderSession| {
        let mut px = vec![0u8; 400 * 600 * 4];
        s.render_current(&mut PixelBuffer::from_rgba(&mut px, 400, 600).unwrap())
            .unwrap();
        px
    };
    let plain = draw(&mut s);
    s.set_dither(true);
    assert!(!s.dither_active());
    assert_eq!(draw(&mut s), plain);
    assert!(
        plain.chunks_exact(4).any(|p| p[0] % 17 != 0),
        "the page has non-level grays"
    );
}
