//! Zoom tile cache: the magnified page held as 8-bit gray tiles, so a pan is a copy, not a render.
//!
//! A magnified view (RR5-FR3) shows a viewport-sized window over a page scaled to
//! `(view_w·zoom) × (view_h·zoom)` "content" pixels. Before this cache every pan re-rasterized the
//! window through pdfium, although neither the page nor the zoom had changed — only where the
//! window sat over the same pixels. Here the content is cut into a fixed grid of [`TILE`]-sized
//! tiles keyed by `(page, zoom)`; a window whose tiles are all held is composed straight from
//! memory, and the shell warms the tiles around the view (and the top of the next page, which is
//! where a zoomed page turn lands) between gestures.
//!
//! Tiles are **gray**, one byte a pixel: a quarter of RGBA, which is what lets a whole page at 2–3×
//! sit in the budget. Only a grayscale panel takes this path (the session gates it), so nothing is
//! lost. Contrast and night are *not* baked in — they are a 256-entry lookup applied while
//! composing — so changing either keeps every tile valid.
//!
//! Pure geometry + a bounded LRU; host-tested, no backend types.

use crate::render::{ByteLru, PixelBuffer};

/// Tile edge in content pixels. Large enough that a viewport is a few dozen tiles (each tile is a
/// backend call, so smaller tiles cost more fixed overhead), small enough that a pan past the warm
/// area only renders a sliver.
pub const TILE: u32 = 512;

/// A tile's identity: the page, the zoom it was rendered at (×1000, integerized like
/// [`crate::render::PageHash`]) and its grid position. The viewport is not in the key — a viewport
/// change clears the whole cache, as it does the page render cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TileKey {
    /// Zero-based page index.
    pub page: u32,
    /// Zoom ×1000.
    pub zoom_milli: u32,
    /// Tile column.
    pub tx: u32,
    /// Tile row.
    pub ty: u32,
}

/// The integerized zoom used in [`TileKey`] — the same rounding everywhere, so a key built by the
/// renderer and one built by the prefetcher always agree.
#[must_use]
pub fn zoom_milli(zoom: f32) -> u32 {
    if zoom.is_finite() && zoom > 0.0 {
        (zoom * 1000.0).round() as u32
    } else {
        0
    }
}

/// The magnified content geometry for one `(viewport, zoom)`: its size in content pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ZoomGeometry {
    /// Content width, `round(view_w · zoom)`.
    pub content_w: u32,
    /// Content height, `round(view_h · zoom)`.
    pub content_h: u32,
    /// Viewport width (the window width).
    pub view_w: u32,
    /// Viewport height (the window height).
    pub view_h: u32,
}

/// A rectangle in content pixels, `[x, x+w) × [y, y+h)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContentRect {
    /// Left edge.
    pub x: i32,
    /// Top edge.
    pub y: i32,
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
}

impl ZoomGeometry {
    /// The geometry of a `view_w × view_h` viewport magnified by `zoom` (`>= 1`).
    #[must_use]
    pub fn new(view_w: u32, view_h: u32, zoom: f32) -> Self {
        let z = if zoom.is_finite() && zoom >= 1.0 {
            zoom
        } else {
            1.0
        };
        Self {
            content_w: ((view_w as f32) * z).round().max(1.0) as u32,
            content_h: ((view_h as f32) * z).round().max(1.0) as u32,
            view_w,
            view_h,
        }
    }

    /// Tile grid size `(columns, rows)`.
    #[must_use]
    pub fn grid(&self) -> (u32, u32) {
        (
            self.content_w.div_ceil(TILE).max(1),
            self.content_h.div_ceil(TILE).max(1),
        )
    }

    /// Tile `(tx, ty)`'s rectangle, clipped to the content (edge tiles are smaller).
    #[must_use]
    pub fn tile_rect(&self, tx: u32, ty: u32) -> ContentRect {
        let x = tx * TILE;
        let y = ty * TILE;
        ContentRect {
            x: x as i32,
            y: y as i32,
            w: TILE.min(self.content_w.saturating_sub(x)),
            h: TILE.min(self.content_h.saturating_sub(y)),
        }
    }

    /// The tiles a window at content offset `(off_x, off_y)` (viewport-sized) overlaps, in
    /// row-major order. Parts of the window outside the content overlap no tile (they are white).
    #[must_use]
    pub fn tiles_for_window(&self, off_x: i32, off_y: i32) -> Vec<(u32, u32)> {
        self.tiles_in(ContentRect {
            x: off_x,
            y: off_y,
            w: self.view_w,
            h: self.view_h,
        })
    }

    /// The tiles any part of `r` overlaps, in row-major order (empty when `r` misses the content).
    #[must_use]
    pub fn tiles_in(&self, r: ContentRect) -> Vec<(u32, u32)> {
        let x0 = r.x.max(0);
        let y0 = r.y.max(0);
        let x1 = (r.x + r.w as i32).min(self.content_w as i32);
        let y1 = (r.y + r.h as i32).min(self.content_h as i32);
        if x1 <= x0 || y1 <= y0 {
            return Vec::new();
        }
        let t = TILE as i32;
        let mut out = Vec::new();
        for ty in (y0 / t)..=((y1 - 1) / t) {
            for tx in (x0 / t)..=((x1 - 1) / t) {
                out.push((tx as u32, ty as u32));
            }
        }
        out
    }
}

/// The 256-entry gray → displayed-gray map for a contrast gamma and night flag, matching what the
/// RGBA path does (contrast first, then invert).
#[must_use]
pub fn display_lut(gamma: f32, night: bool) -> [u8; 256] {
    let mut lut = [0u8; 256];
    let darken = gamma.is_finite() && gamma > 1.0 + 1e-3;
    for (i, slot) in lut.iter_mut().enumerate() {
        let mut v = if darken {
            ((i as f32 / 255.0).powf(gamma) * 255.0)
                .round()
                .clamp(0.0, 255.0) as u8
        } else {
            i as u8
        };
        if night {
            v = 255 - v;
        }
        *slot = v;
    }
    lut
}

/// The display LUT as whole opaque RGBA pixels in native `u32` form (bytes `[v, v, v, 255]` in
/// memory on any endianness), plus whether it is the identity map.
struct PixelLut {
    px: [u32; 256],
    identity: bool,
}

impl PixelLut {
    fn new(lut: &[u8; 256]) -> Self {
        let mut px = [0u32; 256];
        for (slot, &v) in px.iter_mut().zip(lut.iter()) {
            *slot = u32::from_ne_bytes([v, v, v, 255]);
        }
        Self {
            px,
            identity: lut.iter().enumerate().all(|(i, &v)| v == i as u8),
        }
    }
}

/// Expand gray pixels to RGBA through `lut`, one 32-bit store per pixel.
///
/// This loop runs over every displayed pixel of every zoomed pan, and on the device's A55 cores
/// the byte-at-a-time version cost ~31ms a 1920×2560 window against ~8ms for a plain fill. Two
/// things matter: storing whole `u32` pixels, and — for the identity map (no contrast, no night,
/// the default) — computing the pixel instead of loading it from a table, which lets the compiler
/// vectorize the widening.
#[inline]
fn expand_row(src: &[u8], dst: &mut [u8], lut: &PixelLut) {
    // SAFETY: every bit pattern is a valid `u32`, and `align_to_mut` only hands out the correctly
    // aligned middle; an unaligned head or tail falls back to the byte path below.
    let (head, mid, tail) = unsafe { dst.align_to_mut::<u32>() };
    if head.is_empty() && tail.is_empty() {
        if lut.identity && cfg!(target_endian = "little") {
            for (g, d) in src.iter().zip(mid.iter_mut()) {
                *d = (u32::from(*g) * 0x0001_0101) | 0xFF00_0000;
            }
        } else {
            for (g, d) in src.iter().zip(mid.iter_mut()) {
                *d = lut.px[*g as usize];
            }
        }
        return;
    }
    for (g, px) in src.iter().zip(dst.chunks_exact_mut(4)) {
        px.copy_from_slice(&lut.px[*g as usize].to_ne_bytes());
    }
}

/// How gray becomes the panel's pixels: the display tone curve (contrast / night) and whether to
/// ordered-dither to the panel's [`GRAY_LEVELS`](crate::render::GRAY_LEVELS). A bare tone table
/// converts into an undithered `Tone`.
#[derive(Debug, Clone, Copy)]
pub struct Tone<'a> {
    /// The tone curve, gray → gray.
    pub lut: &'a [u8; 256],
    /// Ordered-dither to the panel's gray levels, anchored to **content** pixels so the pattern
    /// moves with the page while panning instead of crawling over it.
    pub dither: bool,
}

impl<'a> From<&'a [u8; 256]> for Tone<'a> {
    fn from(lut: &'a [u8; 256]) -> Self {
        Self { lut, dither: false }
    }
}

/// Gray rows → RGBA through a [`Tone`].
enum Expander {
    Plain(Box<PixelLut>),
    /// One RGBA table per cell of the 4×4 dither matrix (16 KiB).
    Dither(Box<[[u32; 256]; 16]>),
}

impl Expander {
    fn new(tone: Tone<'_>) -> Self {
        if !tone.dither {
            return Self::Plain(Box::new(PixelLut::new(tone.lut)));
        }
        let tables = crate::render::gray::OrderedTables::new(tone.lut, crate::render::GRAY_LEVELS);
        let mut px = Box::new([[0u32; 256]; 16]);
        for (dst, src) in px.iter_mut().zip(tables.t.iter()) {
            for (d, &v) in dst.iter_mut().zip(src.iter()) {
                *d = u32::from_ne_bytes([v, v, v, 255]);
            }
        }
        Self::Dither(px)
    }

    /// The page background (white through the tone curve; white never dithers).
    fn bg(&self) -> u32 {
        match self {
            Self::Plain(l) => l.px[255],
            Self::Dither(t) => t[0][255],
        }
    }

    /// Expand `src` (content pixels starting at `(x0, y)`) into `dst`.
    fn row(&self, src: &[u8], dst: &mut [u8], x0: i32, y: i32) {
        match self {
            Self::Plain(l) => expand_row(src, dst, l),
            Self::Dither(t) => {
                // The four tables this row cycles through, rotated so `c[i]` serves `src[i]`.
                let r = ((y & 3) as usize) * 4;
                let xs = (x0 & 3) as usize;
                let c = [
                    &t[r + xs],
                    &t[r + ((xs + 1) & 3)],
                    &t[r + ((xs + 2) & 3)],
                    &t[r + ((xs + 3) & 3)],
                ];
                // SAFETY: as in `expand_row` — any bit pattern is a valid `u32`; an unaligned
                // head/tail takes the byte path.
                let (head, mid, tail) = unsafe { dst.align_to_mut::<u32>() };
                if head.is_empty() && tail.is_empty() {
                    let mut s4 = src.chunks_exact(4);
                    let mut d4 = mid.chunks_exact_mut(4);
                    for (s, d) in (&mut s4).zip(&mut d4) {
                        d[0] = c[0][s[0] as usize];
                        d[1] = c[1][s[1] as usize];
                        d[2] = c[2][s[2] as usize];
                        d[3] = c[3][s[3] as usize];
                    }
                    for (i, (s, d)) in s4.remainder().iter().zip(d4.into_remainder()).enumerate() {
                        *d = c[i][*s as usize];
                    }
                } else {
                    for (i, (g, px)) in src.iter().zip(dst.chunks_exact_mut(4)).enumerate() {
                        px.copy_from_slice(&c[i & 3][*g as usize].to_ne_bytes());
                    }
                }
            }
        }
    }
}

/// Fill RGBA pixels with `bg` (the page background outside the content).
#[inline]
fn fill_bg_px(dst: &mut [u8], bg: u32) {
    let bg = bg.to_ne_bytes();
    for px in dst.chunks_exact_mut(4) {
        px.copy_from_slice(&bg);
    }
}

/// Copy a tight gray `src` window (`view_w × view_h`, its top-left at content `(off_x, off_y)`) to
/// the RGBA `buf` through `tone`.
pub fn expand_window<'a>(
    src: &[u8],
    buf: &mut PixelBuffer<'_>,
    tone: impl Into<Tone<'a>>,
    off_x: i32,
    off_y: i32,
) {
    let ex = Expander::new(tone.into());
    let w = buf.width() as usize;
    for (j, (srow, drow)) in src
        .chunks_exact(w)
        .zip(buf.bytes_mut().chunks_exact_mut(w * 4))
        .enumerate()
    {
        ex.row(srow, drow, off_x, off_y + j as i32);
    }
}

/// The bounded LRU of gray zoom tiles (RR24 budget).
pub struct ZoomTileCache {
    inner: ByteLru<TileKey>,
}

impl ZoomTileCache {
    /// A tile cache holding at most `max_bytes` of gray pixels.
    #[must_use]
    pub fn with_capacity_bytes(max_bytes: usize) -> Self {
        Self {
            inner: ByteLru::with_capacity_bytes(max_bytes),
        }
    }

    /// The byte budget.
    #[must_use]
    pub fn capacity_bytes(&self) -> usize {
        self.inner.capacity_bytes()
    }

    /// Whether `key` is held (does not touch recency).
    #[must_use]
    pub fn contains(&self, key: &TileKey) -> bool {
        self.inner.contains(key)
    }

    /// Store a tile's tight gray pixels.
    pub fn insert(&mut self, key: TileKey, gray: Vec<u8>) {
        self.inner.insert(key, gray);
    }

    /// Number of tiles held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether no tile is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Total bytes held.
    #[must_use]
    pub fn bytes(&self) -> usize {
        self.inner.bytes()
    }

    /// Drop every tile.
    pub fn clear(&mut self) {
        self.inner.clear();
    }

    /// Compose the window at `(off_x, off_y)` into `buf` from held tiles, through `lut`. Returns
    /// `false` — leaving `buf` untouched — if any tile the window needs is missing.
    #[allow(clippy::too_many_arguments)] // geometry + key + window + target + lut, all distinct
    pub fn compose<'a>(
        &mut self,
        geo: &ZoomGeometry,
        page: u32,
        zoom_milli: u32,
        off_x: i32,
        off_y: i32,
        buf: &mut PixelBuffer<'_>,
        tone: impl Into<Tone<'a>>,
    ) -> bool {
        let tiles = geo.tiles_for_window(off_x, off_y);
        let key = |(tx, ty): (u32, u32)| TileKey {
            page,
            zoom_milli,
            tx,
            ty,
        };
        if tiles.iter().any(|&t| !self.inner.contains(&key(t))) {
            return false;
        }
        let ex = Expander::new(tone.into());
        let bw = buf.width() as i32;
        let bh = buf.height() as i32;
        // Whatever no tile covers (outside the content) is page white. Only a window hanging off
        // the content's edge has any — the usual window lies wholly inside and skips this pass.
        let inside = off_x >= 0
            && off_y >= 0
            && off_x + bw <= geo.content_w as i32
            && off_y + bh <= geo.content_h as i32;
        if !inside {
            fill_bg_px(buf.bytes_mut(), ex.bg());
        }
        let dst = buf.bytes_mut();
        for t in tiles {
            let r = geo.tile_rect(t.0, t.1);
            let Some(bytes) = self.inner.get(&key(t)) else {
                return false; // unreachable: checked above
            };
            // Intersection of the tile with the window, in content coords.
            let x0 = r.x.max(off_x);
            let y0 = r.y.max(off_y);
            let x1 = (r.x + r.w as i32).min(off_x + bw);
            let y1 = (r.y + r.h as i32).min(off_y + bh);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let n = (x1 - x0) as usize;
            for y in y0..y1 {
                let s = ((y - r.y) as usize) * (r.w as usize) + (x0 - r.x) as usize;
                let d = (((y - off_y) * bw + (x0 - off_x)) as usize) * 4;
                ex.row(&bytes[s..s + n], &mut dst[d..d + n * 4], x0, y);
            }
        }
        true
    }

    /// Like [`Self::compose`], but never fails on a missing tile: its pixels come from `fit_gray` —
    /// the same page at zoom 1 (`(pixels, width, height)` gray, any size of the view's aspect) —
    /// scaled up, nearest neighbour. Soft, but
    /// instant: a live gesture shows the right content everywhere instead of waiting on pdfium.
    /// Returns how many of the window's tiles were missing (0 = the frame is fully crisp).
    #[allow(clippy::too_many_arguments)]
    pub fn compose_soft<'a>(
        &mut self,
        geo: &ZoomGeometry,
        page: u32,
        zoom_milli: u32,
        off_x: i32,
        off_y: i32,
        buf: &mut PixelBuffer<'_>,
        tone: impl Into<Tone<'a>>,
        fit_gray: (&[u8], u32, u32),
    ) -> usize {
        let (fit_gray, fw, fh) = fit_gray;
        let ex = Expander::new(tone.into());
        let bw = buf.width() as i32;
        let bh = buf.height() as i32;
        let (fw, fh) = (fw as usize, fh as usize);
        let fit_ok = fit_gray.len() == fw * fh && fw > 0 && fh > 0;
        let inside = off_x >= 0
            && off_y >= 0
            && off_x + bw <= geo.content_w as i32
            && off_y + bh <= geo.content_h as i32;
        if !inside {
            fill_bg_px(buf.bytes_mut(), ex.bg());
        }
        // Content x → fit x, per window column, computed once (fixed point is not worth it here).
        let sx: Vec<usize> = (0..bw)
            .map(|c| {
                let x = (off_x + c).max(0) as u64;
                ((x * fw as u64) / u64::from(geo.content_w.max(1))).min(fw.max(1) as u64 - 1)
                    as usize
            })
            .collect();
        let dst = buf.bytes_mut();
        let mut missing = 0;
        let mut row = Vec::new();
        for t in geo.tiles_for_window(off_x, off_y) {
            let r = geo.tile_rect(t.0, t.1);
            let x0 = r.x.max(off_x);
            let y0 = r.y.max(off_y);
            let x1 = (r.x + r.w as i32).min(off_x + bw);
            let y1 = (r.y + r.h as i32).min(off_y + bh);
            if x1 <= x0 || y1 <= y0 {
                continue;
            }
            let n = (x1 - x0) as usize;
            let key = TileKey {
                page,
                zoom_milli,
                tx: t.0,
                ty: t.1,
            };
            if let Some(bytes) = self.inner.get(&key) {
                for y in y0..y1 {
                    let s = ((y - r.y) as usize) * (r.w as usize) + (x0 - r.x) as usize;
                    let d = (((y - off_y) * bw + (x0 - off_x)) as usize) * 4;
                    ex.row(&bytes[s..s + n], &mut dst[d..d + n * 4], x0, y);
                }
                continue;
            }
            missing += 1;
            let c0 = (x0 - off_x) as usize;
            for y in y0..y1 {
                row.clear();
                if fit_ok {
                    let fy = ((y.max(0) as u64 * fh as u64) / u64::from(geo.content_h.max(1)))
                        .min(fh.max(1) as u64 - 1) as usize;
                    let src = &fit_gray[fy * fw..(fy + 1) * fw];
                    row.extend(sx[c0..c0 + n].iter().map(|&x| src[x]));
                } else {
                    row.resize(n, 255); // no fit page to borrow from: page white
                }
                let d = (((y - off_y) * bw + (x0 - off_x)) as usize) * 4;
                ex.row(&row, &mut dst[d..d + n * 4], x0, y);
            }
        }
        missing
    }

    /// Cut every tile lying **wholly** inside a freshly rendered gray window (tight `view_w ×
    /// view_h` at `(off_x, off_y)`) into the cache — the tiles a direct render already paid for.
    pub fn harvest(
        &mut self,
        geo: &ZoomGeometry,
        page: u32,
        zoom_milli: u32,
        off_x: i32,
        off_y: i32,
        window: &[u8],
    ) {
        let vw = geo.view_w as i32;
        let vh = geo.view_h as i32;
        for (tx, ty) in geo.tiles_for_window(off_x, off_y) {
            let r = geo.tile_rect(tx, ty);
            let inside = r.x >= off_x
                && r.y >= off_y
                && r.x + r.w as i32 <= off_x + vw
                && r.y + r.h as i32 <= off_y + vh;
            let key = TileKey {
                page,
                zoom_milli,
                tx,
                ty,
            };
            if !inside || self.inner.contains(&key) {
                continue;
            }
            let mut tile = Vec::with_capacity((r.w * r.h) as usize);
            for y in r.y..r.y + r.h as i32 {
                let s = ((y - off_y) * vw + (r.x - off_x)) as usize;
                tile.extend_from_slice(&window[s..s + r.w as usize]);
            }
            self.inner.insert(key, tile);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_rounds_and_grids() {
        let g = ZoomGeometry::new(1404, 1872, 2.0);
        assert_eq!((g.content_w, g.content_h), (2808, 3744));
        assert_eq!(g.grid(), (6, 8));
        // Edge tile clipped to the content.
        let r = g.tile_rect(5, 7);
        assert_eq!((r.x, r.y, r.w, r.h), (2560, 3584, 248, 160));
        // A non-finite or sub-1 zoom collapses to fit.
        let f = ZoomGeometry::new(100, 200, f32::NAN);
        assert_eq!((f.content_w, f.content_h), (100, 200));
    }

    #[test]
    fn window_tiles_cover_exactly_the_overlap() {
        let g = ZoomGeometry::new(1000, 1000, 2.0);
        // Window at origin: x 0..1000, y 0..1000 → tiles 0..=1 on both axes.
        assert_eq!(
            g.tiles_for_window(0, 0),
            vec![(0, 0), (1, 0), (0, 1), (1, 1)]
        );
        // Window starting exactly on a tile boundary does not touch the previous tile.
        assert_eq!(g.tiles_for_window(512, 0)[0], (1, 0));
        // A window hanging off the content only lists real tiles.
        assert!(g
            .tiles_for_window(1500, 1500)
            .iter()
            .all(|&(x, y)| x < 4 && y < 4));
        assert!(g.tiles_for_window(5000, 0).is_empty());
    }

    #[test]
    fn lut_matches_contrast_then_invert() {
        let id = display_lut(1.0, false);
        assert!(id.iter().enumerate().all(|(i, &v)| v == i as u8));
        let inv = display_lut(1.0, true);
        assert_eq!((inv[0], inv[255]), (255, 0));
        let dark = display_lut(3.0, false);
        assert_eq!((dark[0], dark[255]), (0, 255));
        assert!(dark[128] < 128, "mid gray darkens");
    }

    /// Paint a content-sized gray "page" whose pixel value encodes its position, so a composed
    /// window can be checked pixel-for-pixel against the source.
    fn content_pixel(x: i32, y: i32) -> u8 {
        ((x * 7 + y * 13) % 251) as u8
    }

    fn render_rect(r: ContentRect) -> Vec<u8> {
        let mut v = Vec::with_capacity((r.w * r.h) as usize);
        for y in r.y..r.y + r.h as i32 {
            for x in r.x..r.x + r.w as i32 {
                v.push(content_pixel(x, y));
            }
        }
        v
    }

    #[test]
    fn compose_reproduces_the_window_and_reports_misses() {
        let g = ZoomGeometry::new(600, 700, 2.5);
        let mut c = ZoomTileCache::with_capacity_bytes(64 << 20);
        let (off_x, off_y) = (333, 451);
        let mut out = vec![0u8; 600 * 700 * 4];
        let lut = display_lut(1.0, false);
        {
            let mut buf = PixelBuffer::from_rgba(&mut out, 600, 700).unwrap();
            assert!(
                !c.compose(&g, 0, 2500, off_x, off_y, &mut buf, &lut),
                "cold"
            );
        }
        for (tx, ty) in g.tiles_for_window(off_x, off_y) {
            let r = g.tile_rect(tx, ty);
            c.insert(
                TileKey {
                    page: 0,
                    zoom_milli: 2500,
                    tx,
                    ty,
                },
                render_rect(r),
            );
        }
        let mut buf = PixelBuffer::from_rgba(&mut out, 600, 700).unwrap();
        assert!(c.compose(&g, 0, 2500, off_x, off_y, &mut buf, &lut));
        let b = buf.bytes();
        for (x, y) in [
            (0, 0),
            (599, 0),
            (0, 699),
            (599, 699),
            (178, 61),
            (300, 350),
        ] {
            let o = ((y * 600 + x) * 4) as usize;
            assert_eq!(b[o], content_pixel(off_x + x, off_y + y), "pixel ({x},{y})");
            assert_eq!(b[o + 3], 255);
        }
        // Another page or zoom is a different key → a miss.
        let mut out2 = vec![0u8; 600 * 700 * 4];
        let mut buf2 = PixelBuffer::from_rgba(&mut out2, 600, 700).unwrap();
        assert!(!c.compose(&g, 1, 2500, off_x, off_y, &mut buf2, &lut));
        assert!(!c.compose(&g, 0, 2000, off_x, off_y, &mut buf2, &lut));
    }

    #[test]
    fn compose_paints_outside_the_content_as_background() {
        // Window one pixel past the right/bottom content edge (rounding can do this).
        let g = ZoomGeometry::new(100, 100, 1.5);
        let mut c = ZoomTileCache::with_capacity_bytes(1 << 20);
        let (off_x, off_y) = (51, 51); // content is 150×150 → last column/row is outside
        for (tx, ty) in g.tiles_for_window(off_x, off_y) {
            let r = g.tile_rect(tx, ty);
            c.insert(
                TileKey {
                    page: 0,
                    zoom_milli: 1500,
                    tx,
                    ty,
                },
                vec![0; (r.w * r.h) as usize],
            );
        }
        let mut out = vec![7u8; 100 * 100 * 4];
        let mut buf = PixelBuffer::from_rgba(&mut out, 100, 100).unwrap();
        assert!(c.compose(
            &g,
            0,
            1500,
            off_x,
            off_y,
            &mut buf,
            &display_lut(1.0, false)
        ));
        let b = buf.bytes();
        assert_eq!(b[0], 0, "inside content: tile pixel");
        let last = (99 * 100 + 99) * 4;
        assert_eq!(b[last], 255, "outside content: white background");
    }

    #[test]
    fn harvest_takes_only_whole_tiles_and_they_match_a_direct_render() {
        let g = ZoomGeometry::new(1300, 1300, 3.0);
        let (off_x, off_y) = (100, 40);
        let window = render_rect(ContentRect {
            x: off_x,
            y: off_y,
            w: 1300,
            h: 1300,
        });
        let mut c = ZoomTileCache::with_capacity_bytes(64 << 20);
        c.harvest(&g, 2, 3000, off_x, off_y, &window);
        // Wholly inside x∈[100,1400), y∈[40,1340): only column 1 (512..1024) × row 1 (512..1024).
        assert_eq!(c.len(), 1, "partial tiles are not harvested");
        // The harvested tile composes back to exactly the directly rendered pixels.
        let mut out = vec![0u8; 1300 * 1300 * 4];
        let lut = display_lut(1.0, false);
        // Fill the rest so compose succeeds, then check a pixel inside the harvested tile.
        for (tx, ty) in g.tiles_for_window(off_x, off_y) {
            let key = TileKey {
                page: 2,
                zoom_milli: 3000,
                tx,
                ty,
            };
            if !c.contains(&key) {
                c.insert(key, render_rect(g.tile_rect(tx, ty)));
            }
        }
        let mut buf = PixelBuffer::from_rgba(&mut out, 1300, 1300).unwrap();
        assert!(c.compose(&g, 2, 3000, off_x, off_y, &mut buf, &lut));
        let (x, y) = (700 - off_x, 800 - off_y); // content (700,800) is in tile (1,1)
        let o = ((y * 1300 + x) * 4) as usize;
        assert_eq!(buf.bytes()[o], content_pixel(700, 800));
    }
}
