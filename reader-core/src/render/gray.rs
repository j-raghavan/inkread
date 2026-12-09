//! Grayscale + dithering post-step (RR4-FR3).
//!
//! Converts the rendered RGBA buffer to the panel's gray depth in place. Channels are read
//! in **R, G, B** order per [`CHANNEL_ORDER`](crate::render::pixel_buffer::CHANNEL_ORDER) —
//! the explicit half of the BGRA(pdfium)↔RGBA decision (Amendment 3): pdfium is rendered
//! with reverse-byte-order so it emits RGBA, and we read it as RGBA here. The channel-order
//! golden test pins this so a regression (reading B,G,R) is caught on the host.

use crate::render::pixel_buffer::{ChannelOrder, PixelBuffer, BYTES_PER_PIXEL, CHANNEL_ORDER};

/// How to convert tones to the panel's gray depth (RR4-FR3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DitherMode {
    /// Plain luminance quantization (no dithering).
    None,
    /// Ordered (Bayer 4×4) dithering — deterministic, cheap, good for e-ink.
    Ordered,
    /// Floyd–Steinberg error diffusion — higher quality, serial over rows (RR4-FR3).
    FloydSteinberg,
}

/// The target panel class is 16-level gray (RR4-FR3).
pub const GRAY_LEVELS: u16 = 16;

/// Rec. 601 luma of an (r,g,b) triple, rounded, 0..=255.
#[must_use]
pub fn luma(r: u8, g: u8, b: u8) -> u8 {
    // 0.299 R + 0.587 G + 0.114 B in fixed point (sum of weights = 1000).
    let y = 299 * u32::from(r) + 587 * u32::from(g) + 114 * u32::from(b);
    ((y + 500) / 1000) as u8
}

/// Quantize `value` (0..=255) to one of `levels` evenly-spaced gray levels, returning the
/// 0..=255 representative of the chosen level.
#[must_use]
fn quantize(value: u8, levels: u16) -> u8 {
    debug_assert!(levels >= 2);
    let levels = u32::from(levels);
    let v = u32::from(value);
    // Map to level index then back to the 0..255 representative.
    let idx = (v * (levels - 1) + 127) / 255;
    ((idx * 255) / (levels - 1)) as u8
}

/// The 4×4 Bayer ordered-dither threshold matrix, normalized to a signed offset in `-8..8`
/// (scaled to the quantization step at use).
const BAYER_4X4: [[i32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// Ordered (Bayer 4×4) dither of gray `v` at pixel `(x, y)` to one of `levels` steps — the single
/// formula every dithered path shares, so the fit page, the zoom tiles and the soft fill agree.
/// Pure white and pure black are never dithered (paper stays clean, solid text stays solid).
#[must_use]
pub fn ordered_level(v: u8, x: usize, y: usize, levels: u16) -> u8 {
    // Bayer offset centered around 0, scaled to the quantization step.
    let step = 255 / i32::from(levels - 1);
    let threshold = BAYER_4X4[y % 4][x % 4] - 8; // -8..7
    let nudged = (i32::from(v) + threshold * step / 16).clamp(0, 255) as u8;
    quantize(nudged, levels)
}

/// [`ordered_level`] precomputed through a tone curve: `t[(y % 4) * 4 + x % 4][g]` is gray `g`
/// mapped by `base` (contrast / night) then dithered at that matrix cell. 4 KiB; built per render.
pub struct OrderedTables {
    /// One 256-entry table per cell of the 4×4 matrix, row-major.
    pub t: [[u8; 256]; 16],
}

impl OrderedTables {
    /// Tables for tone curve `base` (identity for an already-toned buffer) at `levels` steps.
    #[must_use]
    pub fn new(base: &[u8; 256], levels: u16) -> Self {
        let mut t = [[0u8; 256]; 16];
        for (cell, table) in t.iter_mut().enumerate() {
            for (g, out) in table.iter_mut().enumerate() {
                *out = ordered_level(base[g], cell % 4, cell / 4, levels);
            }
        }
        Self { t }
    }
}

/// Ordered-dither an RGBA page in place to `levels` gray steps (luma of R,G,B into all three,
/// α untouched), with the matrix anchored at the buffer's origin. The fit-page path on a gray panel:
/// the panel shows only `levels` grays, so a smooth gradient handed over at 8 bits bands; dithered,
/// it reads as a gradient.
pub fn dither_ordered_in_place(buf: &mut PixelBuffer<'_>, levels: u16) {
    let order: ChannelOrder = CHANNEL_ORDER;
    let width = buf.width() as usize;
    if width == 0 {
        return;
    }
    let mut identity = [0u8; 256];
    for (i, v) in identity.iter_mut().enumerate() {
        *v = i as u8;
    }
    let tables = OrderedTables::new(&identity, levels);
    let luma_t = LumaTables::new();
    // Word path: RGBA bytes in a little-endian u32 (R low, α high), the layout this core renders.
    let words =
        cfg!(target_endian = "little") && (order.r, order.g, order.b, order.a) == (0, 1, 2, 3);
    for (y, row) in buf
        .bytes_mut()
        .chunks_exact_mut(width * BYTES_PER_PIXEL)
        .enumerate()
    {
        let r0 = (y % 4) * 4;
        let c = [
            &tables.t[r0],
            &tables.t[r0 + 1],
            &tables.t[r0 + 2],
            &tables.t[r0 + 3],
        ];
        // SAFETY: every bit pattern is a valid `u32`; a misaligned row takes the byte path.
        let (head, mid, tail) = unsafe { row.align_to_mut::<u32>() };
        if words && head.is_empty() && tail.is_empty() {
            // Four pixels — one turn of the matrix — per step, so each table is a fixed index.
            let px = |w: u32, t: &[u8; 256]| {
                if w | 0xFF00_0000 == u32::MAX {
                    return w; // paper white never dithers: most of a page, skipped
                }
                let v = u32::from(t[luma_t.of(w) as usize]);
                (w & 0xFF00_0000) | (v * 0x0001_0101)
            };
            let mut quads = mid.chunks_exact_mut(4);
            for q in &mut quads {
                q[0] = px(q[0], c[0]);
                q[1] = px(q[1], c[1]);
                q[2] = px(q[2], c[2]);
                q[3] = px(q[3], c[3]);
            }
            for (k, w) in quads.into_remainder().iter_mut().enumerate() {
                *w = px(*w, c[k]);
            }
        } else {
            for (x, px) in row.chunks_exact_mut(BYTES_PER_PIXEL).enumerate() {
                let w = u32::from_le_bytes([px[order.r], px[order.g], px[order.b], 0]);
                let v = c[x % 4][luma_t.of(w) as usize];
                px[order.r] = v;
                px[order.g] = v;
                px[order.b] = v;
            }
        }
    }
}

/// Rec. 601 luma in 8.8 fixed point by table — three lookups and two adds per pixel. On the
/// e-ink tablets' small in-order cores the three multiplies of the direct formula cost more than
/// the rest of the dither pass together. Exact for gray (`r == g == b`); within one step of
/// [`luma`] otherwise.
struct LumaTables {
    r: [u32; 256],
    g: [u32; 256],
    b: [u32; 256],
}

impl LumaTables {
    fn new() -> Self {
        let mut t = Self {
            r: [0; 256],
            g: [0; 256],
            b: [0; 256],
        };
        for i in 0..256u32 {
            t.r[i as usize] = 77 * i + 128; // the rounding rides on red
            t.g[i as usize] = 150 * i;
            t.b[i as usize] = 29 * i;
        }
        t
    }

    /// Luma of the R, G, B in the low three bytes of `w`.
    #[inline]
    fn of(&self, w: u32) -> u32 {
        (self.r[(w & 0xFF) as usize]
            + self.g[((w >> 8) & 0xFF) as usize]
            + self.b[((w >> 16) & 0xFF) as usize])
            >> 8
    }
}

/// Convert `buf` to `levels`-step grayscale in place, writing the gray value into all of
/// R,G,B (per [`CHANNEL_ORDER`]) and leaving α untouched. Reads channels in R,G,B order.
pub fn to_grayscale(buf: &mut PixelBuffer<'_>, mode: DitherMode, levels: u16) {
    // Floyd–Steinberg needs cross-pixel error diffusion, handled in its own pass (RR4-FR3).
    if mode == DitherMode::FloydSteinberg {
        floyd_steinberg(buf, levels);
        return;
    }

    let order: ChannelOrder = CHANNEL_ORDER;
    let width = buf.width() as usize;
    let bytes = buf.bytes_mut();

    for (i, px) in bytes.chunks_exact_mut(BYTES_PER_PIXEL).enumerate() {
        let r = px[order.r];
        let g = px[order.g];
        let b = px[order.b];
        let y = luma(r, g, b);

        let gray = match mode {
            DitherMode::None => quantize(y, levels),
            DitherMode::Ordered => ordered_level(y, i % width, i / width, levels),
            DitherMode::FloydSteinberg => unreachable!("dispatched to floyd_steinberg above"),
        };

        px[order.r] = gray;
        px[order.g] = gray;
        px[order.b] = gray;
        // α (px[order.a]) left as-is.
    }
}

/// Floyd–Steinberg error-diffusion dithering to `levels` gray steps, in place (RR4-FR3).
///
/// Deterministic: a fixed **raster order** (left→right, top→bottom) with integer error weights,
/// so the output is reproducible for golden tests. Allocates two `i32` error rows once (not
/// per pixel) — the only heap allocation on the cache-miss render path.
fn floyd_steinberg(buf: &mut PixelBuffer<'_>, levels: u16) {
    let order: ChannelOrder = CHANNEL_ORDER;
    let width = buf.width() as usize;
    let bytes = buf.bytes_mut();
    if width == 0 {
        return;
    }
    let height = bytes.len() / (width * BYTES_PER_PIXEL);
    // Error rows padded by 1 each side so the x-1 / x+1 spill at the edges lands in a slot
    // we discard rather than wrapping onto the opposite edge.
    let mut err_curr = vec![0i32; width + 2];
    let mut err_next = vec![0i32; width + 2];

    for y in 0..height {
        for x in 0..width {
            let i = (y * width + x) * BYTES_PER_PIXEL;
            let lum = luma(bytes[i + order.r], bytes[i + order.g], bytes[i + order.b]);
            let old = i32::from(lum) + err_curr[x + 1];
            let newc = quantize(old.clamp(0, 255) as u8, levels);
            let e = old - i32::from(newc);
            // Spread the quantization error to the not-yet-visited neighbours (weights /16).
            err_curr[x + 2] += e * 7 / 16; // right
            err_next[x] += e * 3 / 16; // below-left
            err_next[x + 1] += e * 5 / 16; // below
            err_next[x + 2] += e / 16; // below-right
            bytes[i + order.r] = newc;
            bytes[i + order.g] = newc;
            bytes[i + order.b] = newc;
            // α left as-is.
        }
        std::mem::swap(&mut err_curr, &mut err_next);
        err_next.iter_mut().for_each(|v| *v = 0);
    }
}

/// Invert luminance in place for night mode on a device without `hw_invert` (RR4-FR8).
///
/// Each gray channel becomes `255 - value`; α is left untouched. Applied as a separate pass
/// after [`to_grayscale`] so the grayscale signature stays stable for its callers. Idempotent
/// in pairs (inverting twice restores the original).
pub fn invert_in_place(buf: &mut PixelBuffer<'_>) {
    let order: ChannelOrder = CHANNEL_ORDER;
    let bytes = buf.bytes_mut();
    for px in bytes.chunks_exact_mut(BYTES_PER_PIXEL) {
        px[order.r] = 255 - px[order.r];
        px[order.g] = 255 - px[order.g];
        px[order.b] = 255 - px[order.b];
        // α (px[order.a]) left as-is.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render::pixel_buffer::PixelBuffer;

    #[test]
    fn the_fast_ordered_pass_matches_the_reference_and_spares_paper_and_ink() {
        let (w, h) = (37u32, 9u32);
        let mut a = vec![0u8; (w * h * 4) as usize];
        for (i, px) in a.chunks_exact_mut(4).enumerate() {
            let v = ((i * 255) / (w * h) as usize) as u8;
            px.copy_from_slice(&[v, v, v, 255]);
        }
        a[..4].copy_from_slice(&[255, 255, 255, 255]);
        a[4..8].copy_from_slice(&[0, 0, 0, 255]);
        let mut b = a.clone();
        to_grayscale(
            &mut PixelBuffer::from_rgba(&mut a, w, h).unwrap(),
            DitherMode::Ordered,
            GRAY_LEVELS,
        );
        dither_ordered_in_place(
            &mut PixelBuffer::from_rgba(&mut b, w, h).unwrap(),
            GRAY_LEVELS,
        );
        assert_eq!(a, b);
        assert_eq!(&b[..8], &[255, 255, 255, 255, 0, 0, 0, 255]);
        assert!(b.chunks_exact(4).all(|p| p[0] % 17 == 0 && p[3] == 255));
        // Colour: every pixel lands on a panel level within a step of its luma; α is kept.
        let mut col = vec![0u8; 8 * 8 * 4];
        for (i, px) in col.chunks_exact_mut(4).enumerate() {
            px.copy_from_slice(&[
                (i * 37 % 256) as u8,
                (i * 91 % 256) as u8,
                (i * 13 % 256) as u8,
                200,
            ]);
        }
        let src = col.clone();
        dither_ordered_in_place(
            &mut PixelBuffer::from_rgba(&mut col, 8, 8).unwrap(),
            GRAY_LEVELS,
        );
        for (o, i) in col.chunks_exact(4).zip(src.chunks_exact(4)) {
            let l = i32::from(luma(i[0], i[1], i[2]));
            assert_eq!((o[0], o[1], o[2], o[3]), (o[0], o[0], o[0], 200));
            assert!(
                o[0] % 17 == 0 && (i32::from(o[0]) - l).abs() <= 17,
                "{i:?} -> {o:?}"
            );
        }
        // A flat mid-gray between two levels comes out as a mix of both, not one band.
        let mut flat = vec![0u8; 16 * 16 * 4];
        for px in flat.chunks_exact_mut(4) {
            px.copy_from_slice(&[128, 128, 128, 255]);
        }
        dither_ordered_in_place(&mut PixelBuffer::from_rgba(&mut flat, 16, 16).unwrap(), 16);
        let lo = flat.chunks_exact(4).filter(|p| p[0] == 119).count();
        let hi = flat.chunks_exact(4).filter(|p| p[0] == 136).count();
        assert_eq!(lo + hi, 256);
        assert!(lo > 0 && hi > 0);
    }

    #[test]
    fn luma_pure_channels() {
        assert_eq!(luma(255, 0, 0), 76); // 0.299*255
        assert_eq!(luma(0, 255, 0), 150); // 0.587*255
        assert_eq!(luma(0, 0, 255), 29); // 0.114*255
        assert_eq!(luma(255, 255, 255), 255);
        assert_eq!(luma(0, 0, 0), 0);
    }

    #[test]
    fn quantize_endpoints_and_midpoint() {
        assert_eq!(quantize(0, 16), 0);
        assert_eq!(quantize(255, 16), 255);
        // 16 levels => step 17; ~mid stays mid-ish.
        assert!(quantize(128, 16) > 100 && quantize(128, 16) < 160);
    }

    // Amendment 3 — the channel-order golden test. A pixel that is pure RED in RGBA byte
    // order (bytes [255,0,0,255]) MUST yield the red luma (76), proving gray.rs reads R from
    // byte 0. If gray.rs erroneously read B,G,R, byte 0 would be treated as blue and give 29.
    #[test]
    fn channel_order_red_pixel_yields_red_luma() {
        let mut buf = vec![255u8, 0, 0, 255]; // RGBA = opaque red
        let mut pb = PixelBuffer::from_rgba(&mut buf, 1, 1).unwrap();
        to_grayscale(&mut pb, DitherMode::None, GRAY_LEVELS);
        let gray = pb.bytes()[CHANNEL_ORDER.r];
        // quantize(76,16): 76 is luma of red. Assert it is NOT the blue luma (29).
        assert_ne!(
            gray,
            quantize(29, GRAY_LEVELS),
            "must not be reading blue as red"
        );
        assert_eq!(gray, quantize(76, GRAY_LEVELS));
        // α preserved.
        assert_eq!(pb.bytes()[CHANNEL_ORDER.a], 255);
    }

    #[test]
    fn channel_order_blue_pixel_yields_blue_luma() {
        let mut buf = vec![0u8, 0, 255, 255]; // RGBA = opaque blue
        let mut pb = PixelBuffer::from_rgba(&mut buf, 1, 1).unwrap();
        to_grayscale(&mut pb, DitherMode::None, GRAY_LEVELS);
        assert_eq!(pb.bytes()[CHANNEL_ORDER.b], quantize(29, GRAY_LEVELS));
    }

    #[test]
    fn grayscale_writes_equal_rgb() {
        // A mid-gray-ish pixel: R,G,B should end up equal after conversion.
        let mut buf = vec![120u8, 130, 140, 255];
        let mut pb = PixelBuffer::from_rgba(&mut buf, 1, 1).unwrap();
        to_grayscale(&mut pb, DitherMode::None, GRAY_LEVELS);
        let b = pb.bytes();
        assert_eq!(b[0], b[1]);
        assert_eq!(b[1], b[2]);
    }

    #[test]
    fn ordered_dither_outputs_valid_levels() {
        // A flat 50% gray field dithered to 16 levels: every output must be a valid level.
        let mut buf = vec![128u8; 8 * 8 * 4];
        for px in buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let mut pb = PixelBuffer::from_rgba(&mut buf, 8, 8).unwrap();
        to_grayscale(&mut pb, DitherMode::Ordered, GRAY_LEVELS);
        let valid: Vec<u8> = (0..GRAY_LEVELS)
            .map(|i| quantize((i * 17) as u8, 16))
            .collect();
        for px in pb.bytes().chunks_exact(4) {
            assert!(
                valid.contains(&px[0]),
                "dithered value {} not a level",
                px[0]
            );
        }
    }

    // RR4-FR3: Floyd–Steinberg output is only ever a valid quantized level.
    #[test]
    fn fs_outputs_valid_levels() {
        let mut buf = vec![128u8; 8 * 8 * 4];
        for px in buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let mut pb = PixelBuffer::from_rgba(&mut buf, 8, 8).unwrap();
        to_grayscale(&mut pb, DitherMode::FloydSteinberg, GRAY_LEVELS);
        let valid: Vec<u8> = (0..GRAY_LEVELS)
            .map(|i| quantize((i * 17) as u8, 16))
            .collect();
        for px in pb.bytes().chunks_exact(4) {
            assert!(valid.contains(&px[0]), "FS value {} not a level", px[0]);
        }
    }

    // RR4-FR3: FS is deterministic (fixed raster order) — the golden-image contract depends on
    // identical output for identical input.
    #[test]
    fn fs_is_deterministic() {
        let make = || {
            let mut buf = vec![0u8; 16 * 16 * 4];
            for (i, px) in buf.chunks_exact_mut(4).enumerate() {
                let v = (i % 256) as u8;
                px[0] = v;
                px[1] = v;
                px[2] = v;
                px[3] = 255;
            }
            buf
        };
        let mut a = make();
        let mut b = make();
        let mut pa = PixelBuffer::from_rgba(&mut a, 16, 16).unwrap();
        let mut pb = PixelBuffer::from_rgba(&mut b, 16, 16).unwrap();
        to_grayscale(&mut pa, DitherMode::FloydSteinberg, GRAY_LEVELS);
        to_grayscale(&mut pb, DitherMode::FloydSteinberg, GRAY_LEVELS);
        assert_eq!(pa.bytes(), pb.bytes());
    }

    // RR4-FR3: FS writes equal R,G,B and leaves α untouched.
    #[test]
    fn fs_preserves_alpha_and_writes_equal_rgb() {
        let mut buf = vec![120u8, 130, 140, 200];
        let mut pb = PixelBuffer::from_rgba(&mut buf, 1, 1).unwrap();
        to_grayscale(&mut pb, DitherMode::FloydSteinberg, GRAY_LEVELS);
        let b = pb.bytes();
        assert_eq!(b[0], b[1]);
        assert_eq!(b[1], b[2]);
        assert_eq!(b[3], 200);
    }

    // RR4-FR8: software night invert maps each gray channel to 255-value, leaves α, and is a
    // self-inverse (inverting twice restores the original) — verified on dithered output.
    #[test]
    fn invert_round_trips_and_preserves_alpha() {
        let mut buf = vec![40u8, 200, 0, 128];
        let original = buf.clone();
        let mut pb = PixelBuffer::from_rgba(&mut buf, 1, 1).unwrap();
        invert_in_place(&mut pb);
        assert_eq!(pb.bytes()[CHANNEL_ORDER.r], 215); // 255-40
        assert_eq!(pb.bytes()[CHANNEL_ORDER.g], 55); // 255-200
        assert_eq!(pb.bytes()[CHANNEL_ORDER.b], 255); // 255-0
        assert_eq!(pb.bytes()[CHANNEL_ORDER.a], 128); // α untouched
        invert_in_place(&mut pb);
        assert_eq!(pb.bytes(), original.as_slice());
    }

    #[test]
    fn invert_after_grayscale_inverts_a_quantized_field() {
        let mut buf = vec![30u8; 4 * 4 * 4];
        for px in buf.chunks_exact_mut(4) {
            px[3] = 255;
        }
        let mut pb = PixelBuffer::from_rgba(&mut buf, 4, 4).unwrap();
        to_grayscale(&mut pb, DitherMode::None, GRAY_LEVELS);
        let gray = pb.bytes()[0];
        invert_in_place(&mut pb);
        assert_eq!(pb.bytes()[0], 255 - gray);
    }

    // A tiny dependency-free FNV-1a over the output bytes — the golden discriminator.
    fn fnv1a(bytes: &[u8]) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for &b in bytes {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    fn gradient_rgba(w: usize, h: usize) -> Vec<u8> {
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let v = (x * 255 / (w - 1)) as u8;
                let i = (y * w + x) * 4;
                buf[i] = v;
                buf[i + 1] = v;
                buf[i + 2] = v;
                buf[i + 3] = 255;
            }
        }
        buf
    }

    // RR17-FR1: golden regression guard for the deterministic dither pipeline — a change to the
    // gray/dither output flips the committed hash. (Full PDF-page PNG goldens are still deferred;
    // the host suite here stays pdfium-free, and `pdf_tests` covers the render path where a
    // libpdfium is available.)
    #[test]
    fn golden_floyd_steinberg_gradient() {
        let mut buf = gradient_rgba(64, 8);
        let mut pb = PixelBuffer::from_rgba(&mut buf, 64, 8).unwrap();
        to_grayscale(&mut pb, DitherMode::FloydSteinberg, GRAY_LEVELS);
        assert_eq!(fnv1a(pb.bytes()), 0xd156_cf02_0fe7_c9f7);
    }

    #[test]
    fn golden_ordered_gradient() {
        let mut buf = gradient_rgba(64, 8);
        let mut pb = PixelBuffer::from_rgba(&mut buf, 64, 8).unwrap();
        to_grayscale(&mut pb, DitherMode::Ordered, GRAY_LEVELS);
        assert_eq!(fnv1a(pb.bytes()), 0x4bb3_6e08_3264_f915);
    }

    // RR4-AC2: a smooth tone gradient dithered to the panel depth must show MULTIPLE distinct
    // levels (tones reproduced, not collapsed) with NO all-black gap in a non-black region
    // (catches banding / black-hole regressions in the gray/dither step).
    #[test]
    fn dither_gradient_has_no_banding_or_black_gaps() {
        // A wide, 1-row horizontal gradient 0..=255 (use a tall band so column patterns mix).
        let w = 256usize;
        let h = 8usize;
        let mut buf = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let v = x as u8; // luminance ramps 0..255 left→right
                let i = (y * w + x) * 4;
                buf[i] = v;
                buf[i + 1] = v;
                buf[i + 2] = v;
                buf[i + 3] = 255;
            }
        }
        let mut pb = PixelBuffer::from_rgba(&mut buf, w as u32, h as u32).unwrap();
        to_grayscale(&mut pb, DitherMode::Ordered, GRAY_LEVELS);

        // (a) The gradient reproduces many distinct gray levels — no banding collapse.
        let mut distinct = std::collections::BTreeSet::new();
        for px in pb.bytes().chunks_exact(4) {
            distinct.insert(px[0]);
        }
        assert!(
            distinct.len() >= GRAY_LEVELS as usize - 1,
            "gradient collapsed to {} levels (banding); expected ~{}",
            distinct.len(),
            GRAY_LEVELS
        );

        // (b) No all-black gap in the bright region. The right half of the gradient (input
        // luminance >= 128) must contain NO black (0) output pixel — a black-hole regression
        // (e.g. reading the wrong channel / underflow) would drop bright pixels to 0.
        let bytes = pb.bytes();
        for y in 0..h {
            for x in (w / 2)..w {
                let i = (y * w + x) * 4;
                assert_ne!(
                    bytes[i], 0,
                    "bright pixel at x={x} dithered to black (banding/black gap)"
                );
            }
        }

        // (c) The darkest input (x=0) stays black and the brightest (x=255) stays white —
        // endpoints are not crushed/blown by the dither offset.
        assert_eq!(bytes[0], 0, "black endpoint should remain black");
        let last = (w - 1) * 4; // brightest pixel of the first row
        assert_eq!(bytes[last], 255, "white endpoint should remain white");
    }
}
