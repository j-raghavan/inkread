//! The render path and its caches (RR4, RR24).
//!
//! A page is rendered once into a bounded cache, fit or cropped to the viewport, and the next page
//! is prefetched behind it so a page turn is usually a cache hit. The cache key carries everything
//! that changes pixels, which is why invalidation is a single call rather than a list of places to
//! remember.

use super::*;

impl ReaderSession {
    /// Update the viewport (e.g. `surfaceChanged`/rotation, RR21-FR4); rebuilds the
    /// policy's full-screen rect. Returns nothing; the shell re-renders + re-asks for
    /// a refresh afterward.
    pub fn set_viewport(&mut self, viewport: Viewport) {
        // A surface can be handed the same size more than once (Android delivers surfaceChanged
        // repeatedly for one surface). Rebuilding the policy and dropping every cached render for a
        // viewport that did not change throws away exactly the work that was about to be reused —
        // on the open path, that is the page just rendered (#186).
        if self.viewport == viewport {
            return;
        }
        self.viewport = viewport;
        // Re-point the policy at the new panel rather than rebuilding it. A rebuild reverted the
        // reader's flash interval, night interval and avoid-flashing to their defaults, silently
        // and for the rest of the session — the UI and the store still held the chosen values, so
        // only the policy actually driving the panel had forgotten them (#206). `set_screen` still
        // restarts the flash counters, which is all the rebuild was wanted for: a fresh full is
        // expected after a metrics change anyway (RR21-FR4).
        self.policy
            .set_screen(Rect::full(viewport.width, viewport.height));
        // Cached renders are sized to the old viewport and laid out for it — drop them.
        self.invalidate_render_cache();
    }

    /// Render the current page into the shell's borrowed buffer (RR4 / Amendment 5).
    ///
    /// The buffer must match the session viewport; the borrow does not outlive this call. The
    /// non-magnified page render is served from the bounded render cache when an identical
    /// `(page + view-settings)` buffer is held (RR4-FR6 / RR24) — re-rasterization is skipped on a
    /// revisit (e.g. paging back and forth). `&mut self` because a hit/insert mutates the cache.
    pub fn render_current(&mut self, buf: &mut PixelBuffer<'_>) -> CoreResult<()> {
        if buf.width() != self.viewport.width || buf.height() != self.viewport.height {
            return Err(CoreError::BufferMismatch(format!(
                "buffer {}x{} != viewport {}x{}",
                buf.width(),
                buf.height(),
                self.viewport.width,
                self.viewport.height
            )));
        }
        if self.zoom > 1.0 + 1e-3 {
            // Only a magnified frame clears the soft mark: a fit render in between (the shell's
            // zoom-out backdrop) must not hide that the zoomed view on screen still needs a crisp one.
            self.last_render_partial = false;
            // Magnified view: content is buf*zoom; show a buf-sized window panned over the overscan.
            // (Render quality is not applied during a transient pinch-zoom.) On a gray panel the
            // magnified page is held as gray tiles, so a pan over pixels already rendered is a copy
            // rather than a pdfium raster (see `render::zoom_tiles`).
            if self.gray_panel && self.render_zoom_tiled(buf)? {
                return Ok(());
            }
            let (off_x, off_y) = self.zoom_offset();
            self.document
                .render_zoom(self.page, buf, self.zoom, off_x, off_y)?;
            crate::render::contrast::apply_contrast(
                buf,
                crate::render::contrast::step_to_gamma(self.contrast),
            );
            if self.night {
                crate::render::gray::invert_in_place(buf);
            }
            return Ok(());
        }
        // Non-magnified page render — the page-turn / revisit case. The rendered bytes are a pure
        // function of (page + view-settings): ink is composited by the shell, never baked here, and
        // page content is immutable. So an identical key may be served straight from the cache,
        // skipping the pdfium rasterization. Only the resting view (no pan) is cached; a panned fit
        // window is transient like the zoom case.
        let cacheable = self.pan_x == 0.0 && self.pan_y == 0.0;
        let key = self.render_cache_key();
        if cacheable {
            if let Some(bytes) = self.caches.render().get(&key) {
                if bytes.len() == buf.bytes().len() {
                    buf.bytes_mut().copy_from_slice(bytes);
                    return Ok(());
                }
            }
        }
        self.render_fit_pixels(buf)?;
        // Grayscale + dithering are deliberately NOT applied here. The shell blits this RGBA buffer
        // to a SurfaceView and the device's EPD controller does the waveform grayscale + dithering
        // in hardware; pre-quantizing in the core would double-process (fighting the panel) for no
        // gain. The `render::gray` module (to_grayscale / DitherMode) is retained for host/emulator
        // rendering + golden tests, and for a future direct-framebuffer path (KOReader-style fb
        // ioctl) that WOULD bypass the panel's conversion and need to dither itself — that is the only
        // path where the DitherMode setting becomes live. The cache key fixes DitherMode::None to keep
        // the key honest about this. (Reflow/EPUB is already grayscale-native via inkread-epub's
        // GrayCanvas; this note is about the fixed-layout/PDF RGBA path.)
        if cacheable {
            self.caches.render().insert(key, buf.bytes().to_vec());
        }
        Ok(())
    }

    /// Rasterize the current page's fit/crop pixels (honoring render-quality supersampling) and apply
    /// contrast, into `buf`. The shared core of [`Self::render_current`]'s non-magnified path and
    /// [`Self::prefetch_page`]; touches neither the cache nor zoom.
    fn render_fit_pixels(&self, buf: &mut PixelBuffer<'_>) -> CoreResult<()> {
        let q = render_quality_factor(self.render_quality);
        if (q - 1.0).abs() < 1e-3 {
            self.render_fit_or_crop(buf)?;
        } else {
            // Render at q× the panel resolution, then bilinear-resample down/up to the panel —
            // supersampling (high) smooths e-ink text; sub-sampling (low) is faster/softer.
            let qw = ((self.viewport.width as f32 * q).round() as u32).clamp(1, 8000);
            let qh = ((self.viewport.height as f32 * q).round() as u32).clamp(1, 8000);
            let mut tmp = vec![0u8; (qw as usize) * (qh as usize) * 4];
            {
                let mut tbuf = PixelBuffer::from_rgba(&mut tmp, qw, qh)?;
                self.render_fit_or_crop(&mut tbuf)?;
            }
            crate::render::resample::resample_bilinear(&tmp, qw, qh, buf);
        }
        // Display enhancement (RR4): remap pixels for contrast after the backend renders.
        crate::render::contrast::apply_contrast(
            buf,
            crate::render::contrast::step_to_gamma(self.contrast),
        );
        if self.night {
            crate::render::gray::invert_in_place(buf); // light-on-dark (night mode)
        }
        Ok(())
    }

    /// Render-ahead: rasterize `page` into the render cache **without displaying it**, so a turn to it
    /// is a cache hit (the biggest page-turn cost is the pdfium/reflow raster — RR24). No-op when
    /// magnified (only fit pages are cached) or when the page is already warm. Meant to be called on
    /// the engine thread right after the visible page is rendered, so it never delays the current turn
    /// (and if the reader turns before it finishes, the queued render simply serves the next turn).
    pub fn prefetch_page(&mut self, page: usize) -> CoreResult<()> {
        if self.zoom > 1.0 + 1e-3 {
            return Ok(());
        }
        let page = page.min(self.page_count().saturating_sub(1));
        let saved = self.page;
        self.page = page;
        let result = self.prefetch_current_into_cache();
        self.page = saved; // never leave the displayed page changed, even on error
        result
    }

    /// Render the (temporarily swapped-in) current page into the cache if not already present.
    fn prefetch_current_into_cache(&mut self) -> CoreResult<()> {
        let key = self.render_cache_key();
        if self.caches.render().get(&key).is_some() {
            return Ok(()); // already warm — nothing to do
        }
        let (w, h) = (self.viewport.width, self.viewport.height);
        let mut scratch = vec![0u8; (w as usize) * (h as usize) * 4];
        {
            let mut buf = PixelBuffer::from_rgba(&mut scratch, w, h)?;
            self.render_fit_pixels(&mut buf)?;
        }
        self.caches.render().insert(key, scratch);
        Ok(())
    }

    /// The render-cache key for the current page + view-settings (RR4-FR6). The pixel-pipeline axes
    /// (zoom/rotation/invert/dither/gamma) are at their non-magnified defaults — the cache is only
    /// consulted on the fit path — so only the page and the view-settings vary.
    /// The cache key, for tests that assert a setting participates in it.
    #[cfg(test)]
    pub(super) fn render_cache_key_for_test(&self) -> crate::render::PageHash {
        self.render_cache_key()
    }

    fn render_cache_key(&self) -> crate::render::PageHash {
        crate::render::PageHash::new(
            self.page as u32,
            1.0,
            0,
            self.night, // invert flag — night pages cache separately from day
            crate::render::DitherMode::None,
            1.0,
        )
        .with_view(
            self.fit_mode.code(),
            self.crop_auto,
            self.crop_margin,
            self.render_quality,
            self.contrast,
        )
    }

    /// Drop cached page renders whose content/geometry changed underneath their key — a reflow
    /// toggle, a repagination, or a viewport resize. The view-setting axes live *in* the key, so a
    /// fit/crop/quality/contrast change needs no invalidation; only a change to what a given page
    /// index renders to (or the buffer size) does.
    pub(super) fn invalidate_render_cache(&mut self) {
        self.caches.render().clear();
        self.caches.zoom_tiles().clear();
        self.fit_gray = None;
    }

    /// Enter or leave a live gesture (see the `interactive` field). Returns whether the last frame
    /// drawn was soft — leaving a gesture on a soft frame means the shell must render once more,
    /// which (no longer interactive) fills the missing tiles crisp.
    pub fn set_interactive(&mut self, on: bool) -> bool {
        self.interactive = on;
        self.last_render_partial
    }

    /// Make sure [`Self::fit_gray`] holds the current page; `Ok(false)` if the document has no gray
    /// zoom path (the soft fill is then unavailable and the caller renders as usual). Half the view's
    /// size: a quarter of a full fit render's cost, and the fill is a soft stand-in either way.
    fn ensure_fit_gray(&mut self) -> CoreResult<bool> {
        use crate::render::zoom_tiles::ContentRect;
        if matches!(&self.fit_gray, Some((p, ..)) if *p == self.page) {
            return Ok(true);
        }
        let vw = (self.viewport.width / 2).max(1);
        let vh = (self.viewport.height / 2).max(1);
        let mut g = vec![0u8; (vw as usize) * (vh as usize)];
        let rect = ContentRect {
            x: 0,
            y: 0,
            w: vw,
            h: vh,
        };
        if !self
            .document
            .render_zoom_gray(self.page, vw, vh, 1.0, rect, &mut g)?
        {
            return Ok(false);
        }
        self.fit_gray = Some((self.page, vw, vh, g));
        Ok(true)
    }

    /// The magnified window's top-left in content pixels for the current zoom + pan — the one
    /// formula the direct zoom render, the tile composer and the tile prefetch all share.
    fn zoom_offset(&self) -> (i32, i32) {
        let bw = self.viewport.width as f32;
        let bh = self.viewport.height as f32;
        (
            (self.pan_x * bw * (self.zoom - 1.0)).round() as i32,
            (self.pan_y * bh * (self.zoom - 1.0)).round() as i32,
        )
    }

    /// Serve the magnified window from gray zoom tiles (rendering what is missing). Returns
    /// `Ok(false)` when the document has no gray zoom path, so the caller falls back to the RGBA
    /// `render_zoom`.
    ///
    /// Three cases, cheapest first: every tile held → compose from memory (a pan inside the warm
    /// area: no pdfium at all); a few missing (under ¾ of a window's pixels) → render just those
    /// tiles; mostly cold (the first
    /// render at a new zoom) → render the window in one pdfium call, exactly as before, and keep
    /// the whole tiles it covered.
    fn render_zoom_tiled(&mut self, buf: &mut PixelBuffer<'_>) -> CoreResult<bool> {
        use crate::render::zoom_tiles::{
            display_lut, expand_window, zoom_milli, ContentRect, TileKey, ZoomGeometry,
        };
        let (vw, vh) = (self.viewport.width, self.viewport.height);
        let geo = ZoomGeometry::new(vw, vh, self.zoom);
        let zm = zoom_milli(self.zoom);
        let page = self.page as u32;
        let (off_x, off_y) = self.zoom_offset();
        let lut = display_lut(
            crate::render::contrast::step_to_gamma(self.contrast),
            self.night,
        );
        let tiles = self.caches.zoom_tiles();
        if tiles.compose(&geo, page, zm, off_x, off_y, buf, &lut) {
            return Ok(true);
        }
        if self.interactive && self.ensure_fit_gray()? {
            let (fw, fh, fit) = match &self.fit_gray {
                Some((_, w, h, g)) => (*w, *h, g.as_slice()),
                None => (0, 0, &[][..]),
            };
            let missing = self.caches.zoom_tiles().compose_soft(
                &geo,
                page,
                zm,
                off_x,
                off_y,
                buf,
                &lut,
                (fit, fw, fh),
            );
            self.last_render_partial = missing > 0;
            return Ok(true);
        }
        let tiles = self.caches.zoom_tiles();
        let needed = geo.tiles_for_window(off_x, off_y);
        let missing: Vec<(u32, u32)> = needed
            .iter()
            .copied()
            .filter(|&(tx, ty)| {
                !tiles.contains(&TileKey {
                    page,
                    zoom_milli: zm,
                    tx,
                    ty,
                })
            })
            .collect();
        // Tiles are cheaper than the window only while they add up to clearly less of it: a tile
        // overhangs the window, so a ring of missing edge tiles can out-weigh one window render.
        let missing_px: u64 = missing
            .iter()
            .map(|&(tx, ty)| {
                let r = geo.tile_rect(tx, ty);
                u64::from(r.w) * u64::from(r.h)
            })
            .sum();
        let window_px = u64::from(vw) * u64::from(vh);
        if missing_px * 4 <= window_px * 3 {
            for t in missing {
                if !self.render_zoom_tile(self.page, &geo, self.zoom, t)? {
                    return Ok(false);
                }
            }
            if self
                .caches
                .zoom_tiles()
                .compose(&geo, page, zm, off_x, off_y, buf, &lut)
            {
                return Ok(true);
            }
            // Budget too small to hold one window's tiles at once — fall through to the window.
        }
        let mut window = vec![0u8; (vw as usize) * (vh as usize)];
        let rect = ContentRect {
            x: off_x,
            y: off_y,
            w: vw,
            h: vh,
        };
        if !self
            .document
            .render_zoom_gray(self.page, vw, vh, self.zoom, rect, &mut window)?
        {
            return Ok(false);
        }
        expand_window(&window, buf, &lut);
        self.caches
            .zoom_tiles()
            .harvest(&geo, page, zm, off_x, off_y, &window);
        Ok(true)
    }

    /// Render one gray zoom tile of `page` at the current zoom into the tile cache. `Ok(false)` if
    /// the document has no gray zoom path.
    fn render_zoom_tile(
        &mut self,
        page: usize,
        geo: &crate::render::ZoomGeometry,
        zoom: f32,
        (tx, ty): (u32, u32),
    ) -> CoreResult<bool> {
        use crate::render::zoom_tiles::{zoom_milli, TileKey};
        let r = geo.tile_rect(tx, ty);
        let mut gray = vec![0u8; (r.w as usize) * (r.h as usize)];
        if !self.document.render_zoom_gray(
            page,
            self.viewport.width,
            self.viewport.height,
            zoom,
            r,
            &mut gray,
        )? {
            return Ok(false);
        }
        self.caches.zoom_tiles().insert(
            TileKey {
                page: page as u32,
                zoom_milli: zoom_milli(zoom),
                tx,
                ty,
            },
            gray,
        );
        Ok(true)
    }

    /// Warm the zoom tiles the reader is likely to need next, rendering at most `max_tiles` of them,
    /// and report whether any remain cold — the shell calls this repeatedly on the engine thread
    /// while it stays idle, so a gesture never waits behind more than one small slice.
    ///
    /// The working set, nearest first: the current page around the view (the window grown by half
    /// a viewport each way — a typical drag), then the window a zoomed page turn lands on (next
    /// page, same column, top). It is capped below the tile budget so warming never evicts the
    /// tiles on screen. A no-op (`Ok(false)`) at fit, on a colour panel, or for a reflowed view.
    pub fn prefetch_zoom_tiles(&mut self, max_tiles: usize) -> CoreResult<bool> {
        use crate::render::zoom_tiles::{ContentRect, ZoomGeometry};
        if !self.gray_panel || self.zoom <= 1.0 + 1e-3 || !self.document.is_magnifiable() {
            return Ok(false);
        }
        self.ensure_fit_gray()?; // the soft stand-in for a gesture over cold tiles
        let (vw, vh) = (self.viewport.width, self.viewport.height);
        let geo = ZoomGeometry::new(vw, vh, self.zoom);
        let (off_x, off_y) = self.zoom_offset();

        let around = ContentRect {
            x: off_x - (vw / 2) as i32,
            y: off_y - (vh / 2) as i32,
            w: vw * 2,
            h: vh * 2,
        };
        let (cx, cy) = (off_x + (vw / 2) as i32, off_y + (vh / 2) as i32);
        let mut here = geo.tiles_in(around);
        here.sort_by_key(|&(tx, ty)| {
            let r = geo.tile_rect(tx, ty);
            let (dx, dy) = (
                (r.x + (r.w / 2) as i32 - cx).abs(),
                (r.y + (r.h / 2) as i32 - cy).abs(),
            );
            dx.max(dy)
        });
        let mut plan: Vec<(usize, (u32, u32))> = here.into_iter().map(|t| (self.page, t)).collect();
        if self.page + 1 < self.page_count() {
            plan.extend(
                geo.tiles_for_window(off_x, 0)
                    .into_iter()
                    .map(|t| (self.page + 1, t)),
            );
        }

        self.warm_tiles(&geo, self.zoom, plan, max_tiles)
    }

    /// Warm the **whole current page** at `zoom` while the reader is still at fit, centre-out, so a
    /// later zoom to that level composes from memory instead of paying the cold pdfium render.
    /// Returns `true` while more tiles remain (the shell calls again while idle). Stops at ¾ of the
    /// tile budget, so it never evicts more than a page's worth of what is already warm.
    pub fn prefetch_page_zoom_tiles(&mut self, zoom: f32, max_tiles: usize) -> CoreResult<bool> {
        use crate::render::zoom_tiles::{ContentRect, ZoomGeometry};
        let zoom = if zoom.is_finite() {
            zoom.clamp(1.0, super::MAX_ZOOM)
        } else {
            1.0
        };
        if !self.gray_panel || zoom <= 1.0 + 1e-3 || !self.document.is_magnifiable() {
            return Ok(false);
        }
        // The soft stand-in a live gesture shows over cold tiles comes first: warm, it costs the
        // gesture nothing.
        self.ensure_fit_gray()?;
        let (vw, vh) = (self.viewport.width, self.viewport.height);
        let geo = ZoomGeometry::new(vw, vh, zoom);
        let (cx, cy) = ((geo.content_w / 2) as i32, (geo.content_h / 2) as i32);
        let mut all = geo.tiles_in(ContentRect {
            x: 0,
            y: 0,
            w: geo.content_w,
            h: geo.content_h,
        });
        all.sort_by_key(|&(tx, ty)| {
            let r = geo.tile_rect(tx, ty);
            let (dx, dy) = (
                (r.x + (r.w / 2) as i32 - cx).abs(),
                (r.y + (r.h / 2) as i32 - cy).abs(),
            );
            dx.max(dy)
        });
        let plan = all.into_iter().map(|t| (self.page, t)).collect();
        self.warm_tiles(&geo, zoom, plan, max_tiles)
    }

    /// Warm the soft stand-in a live gesture shows over cold zoom tiles (the current page at fit, gray,
    /// half size) so the first zoom on this page — even the session's first, before any zoom level
    /// is known to warm — shows at once. One half-size gray render; a no-op once held, on a colour
    /// panel, or for a view that cannot magnify. Returns whether the stand-in is held.
    pub fn prefetch_fit_gray(&mut self) -> CoreResult<bool> {
        if !self.gray_panel || !self.document.is_magnifiable() {
            return Ok(false);
        }
        self.ensure_fit_gray()
    }

    /// Render up to `max_tiles` of `plan` that are not cached yet, in order; `true` while more
    /// remain. The plan is cut at ¾ of the tile budget: the rest would evict what is being read.
    fn warm_tiles(
        &mut self,
        geo: &crate::render::ZoomGeometry,
        zoom: f32,
        plan: Vec<(usize, (u32, u32))>,
        max_tiles: usize,
    ) -> CoreResult<bool> {
        use crate::render::zoom_tiles::{zoom_milli, TileKey};
        let zm = zoom_milli(zoom);
        let cap = self.caches.zoom_tiles().capacity_bytes() * 3 / 4;
        let mut planned = 0usize;
        let mut rendered = 0usize;
        for (page, t) in plan {
            let r = geo.tile_rect(t.0, t.1);
            planned += (r.w as usize) * (r.h as usize);
            if planned > cap {
                break; // the rest would evict what the reader is looking at
            }
            let key = TileKey {
                page: page as u32,
                zoom_milli: zm,
                tx: t.0,
                ty: t.1,
            };
            if self.caches.zoom_tiles().contains(&key) {
                continue;
            }
            if rendered == max_tiles {
                return Ok(true); // more to do — the shell calls again while idle
            }
            if !self.render_zoom_tile(page, geo, zoom, t)? {
                return Ok(false);
            }
            rendered += 1;
        }
        Ok(false)
    }

    /// Render the current page fit (or auto-cropped) into `buf` (RR4). With auto-crop on, the white
    /// margins are trimmed to the detected content box; otherwise an aspect-preserving fit. PDF
    /// honors both; reflowable backends fall back to a full-buffer render.
    fn render_fit_or_crop(&self, buf: &mut PixelBuffer<'_>) -> CoreResult<()> {
        match self
            .crop_auto
            .then(|| self.cached_crop_bbox(self.page))
            .flatten()
        {
            Some(b) => {
                let crop = self.expand_crop(b);
                self.document.render_cropped(
                    self.page,
                    buf,
                    crop,
                    self.fit_mode,
                    self.pan_x,
                    self.pan_y,
                )
            }
            None => self
                .document
                .render_fit(self.page, buf, self.fit_mode, self.pan_x, self.pan_y),
        }
    }

    /// The content bounding box for `page`, memoized per page (recomputed on a page change).
    pub(super) fn cached_crop_bbox(&self, page: usize) -> Option<NormRect> {
        if let Some((p, b)) = self.crop_cache.borrow().as_ref() {
            if *p == page {
                return *b;
            }
        }
        let b = self.document.content_bbox(page);
        *self.crop_cache.borrow_mut() = Some((page, b));
        b
    }

    /// Expand a content box by the current margin (kept within the page).
    pub(super) fn expand_crop(&self, b: NormRect) -> NormRect {
        let m = f32::from(self.crop_margin) * 0.01;
        NormRect {
            x0: (b.x0 - m).clamp(0.0, 1.0),
            y0: (b.y0 - m).clamp(0.0, 1.0),
            x1: (b.x1 + m).clamp(0.0, 1.0),
            y1: (b.y1 + m).clamp(0.0, 1.0),
        }
    }
}
