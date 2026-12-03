//! The tray glyph with a `TrayMark` drawn in: a filled dot in the bottom-right corner, cut out
//! of the glyph with a clear ring so it reads apart from it (the Windows and Linux trays show
//! the first mark only). Plain Rust, used by the Windows and
//! Linux trays (macOS draws SF Symbols beside the glyph instead) and tested on every OS.

use crate::TrayMark;

/// The dot's radius as a share of the icon's side.
const DOT_RADIUS: f64 = 0.22;
/// Samples per pixel along each axis for the dot's soft edge.
const SAMPLES: u32 = 4;
/// The recording dot's colour as red, green, blue.
const RECORDING_RED: [u8; 3] = [255, 59, 48];
/// The dot's colour for a running timer or keep awake.
const ACTIVITY_BLUE: [u8; 3] = [0, 122, 255];
/// The dot's colours for an attention: a warning, an error.
const WARNING_YELLOW: [u8; 3] = [255, 204, 0];
const ERROR_RED: [u8; 3] = RECORDING_RED;
/// The dot's colour for information.
const INFO_BLUE: [u8; 3] = [10, 132, 255];

/// The order of a pixel's four bytes (straight alpha).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelOrder {
    /// Alpha, red, green, blue: the StatusNotifierItem's ARGB32 in network byte order.
    Argb,
    /// Blue, green, red, alpha: a Windows icon's 32-bit colour bitmap.
    Bgra,
}

impl PixelOrder {
    /// Positions of alpha, red, green and blue in a pixel.
    fn slots(self) -> [usize; 4] {
        match self {
            PixelOrder::Argb => [0, 1, 2, 3],
            PixelOrder::Bgra => [3, 2, 1, 0],
        }
    }
}

/// `pixels` (a `side` × `side` icon, rows top down) with `mark` drawn in; a copy of `pixels`
/// for `None`, or when its length is not `side * side * 4`.
pub fn marked(pixels: &[u8], side: u32, order: PixelOrder, mark: Option<TrayMark>) -> Vec<u8> {
    let mut out = pixels.to_vec();
    let Some(mark) = mark else {
        return out;
    };
    if pixels.len() != (side as usize).pow(2) * 4 {
        return out;
    }
    let colour = match mark {
        TrayMark::Recording => RECORDING_RED,
        TrayMark::Timer(_) | TrayMark::Awake => ACTIVITY_BLUE,
        TrayMark::Warning => WARNING_YELLOW,
        TrayMark::Error => ERROR_RED,
        TrayMark::Info => INFO_BLUE,
    };
    let side_f = f64::from(side);
    let radius = side_f * DOT_RADIUS;
    let gap = (side_f / 16.0).max(1.0);
    let centre = side_f - radius;
    let [a, r, g, b] = order.slots();
    for y in 0..side {
        for x in 0..side {
            let cut = disc_coverage(x, y, centre, radius + gap);
            if cut == 0.0 {
                continue;
            }
            let dot = disc_coverage(x, y, centre, radius);
            let at = ((y * side + x) * 4) as usize;
            let pixel = &mut out[at..at + 4];
            let under = f64::from(pixel[a]) / 255.0 * (1.0 - cut);
            let alpha = dot + under * (1.0 - dot);
            for (slot, top) in [r, g, b].into_iter().zip(colour) {
                pixel[slot] = if alpha > 0.0 {
                    let mixed = f64::from(top) * dot + f64::from(pixel[slot]) * under * (1.0 - dot);
                    (mixed / alpha).round().clamp(0.0, 255.0) as u8
                } else {
                    0
                };
            }
            pixel[a] = (alpha * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    out
}

/// The share of pixel `(x, y)` inside the disc of `radius` around `(centre, centre)`.
fn disc_coverage(x: u32, y: u32, centre: f64, radius: f64) -> f64 {
    let step = 1.0 / f64::from(SAMPLES);
    let inside = (0..SAMPLES)
        .flat_map(|sy| (0..SAMPLES).map(move |sx| (sx, sy)))
        .filter(|&(sx, sy)| {
            let dx = f64::from(x) + (f64::from(sx) + 0.5) * step - centre;
            let dy = f64::from(y) + (f64::from(sy) + 0.5) * step - centre;
            dx * dx + dy * dy <= radius * radius
        })
        .count();
    inside as f64 / f64::from(SAMPLES * SAMPLES)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDES: [u32; 6] = [16, 20, 24, 32, 48, 64];

    /// A `side` icon of one ARGB pixel everywhere.
    fn filled(side: u32, pixel: [u8; 4]) -> Vec<u8> {
        pixel.repeat((side * side) as usize)
    }

    fn pixel(pixels: &[u8], side: u32, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * side + x) * 4) as usize;
        pixels[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn no_mark_gives_the_original_unchanged() {
        for side in SIDES {
            let glyph: Vec<u8> = (0..side * side * 4).map(|v| (v % 251) as u8).collect();
            for order in [PixelOrder::Argb, PixelOrder::Bgra] {
                assert_eq!(marked(&glyph, side, order, None), glyph, "side {side}");
            }
        }
    }

    #[test]
    fn the_dot_stays_inside_the_bottom_right_quarter_at_every_size() {
        for side in SIDES {
            let clear = filled(side, [0; 4]);
            let out = marked(&clear, side, PixelOrder::Argb, Some(TrayMark::Recording));
            assert_eq!(out.len(), clear.len(), "side {side}");
            for y in 0..side {
                for x in 0..side {
                    if pixel(&out, side, x, y)[0] > 0 {
                        assert!(
                            x >= side / 2 && y >= side / 2,
                            "side {side}: ({x}, {y}) is outside the corner"
                        );
                    }
                }
            }
            let centre = side - (f64::from(side) * DOT_RADIUS) as u32 - 1;
            let [alpha, red, green, blue] = pixel(&out, side, centre, centre);
            assert_eq!(
                (alpha, [red, green, blue]),
                (255, RECORDING_RED),
                "side {side}"
            );
            assert_eq!(
                pixel(&out, side, side - 1, side - 1)[0],
                0,
                "side {side}: the very corner is outside the round dot"
            );
        }
    }

    #[test]
    fn marking_then_unmarking_restores_the_exact_original() {
        for side in SIDES {
            let glyph = filled(side, [200, 255, 255, 255]);
            let shown = marked(&glyph, side, PixelOrder::Argb, Some(TrayMark::Recording));
            assert_ne!(shown, glyph, "side {side}: the mark shows");
            assert_eq!(
                marked(&glyph, side, PixelOrder::Argb, Some(TrayMark::Recording)),
                shown,
                "side {side}: marking again draws the same"
            );
            assert_eq!(
                marked(&glyph, side, PixelOrder::Argb, None),
                glyph,
                "side {side}"
            );
        }
    }

    #[test]
    fn a_clear_ring_parts_the_dot_from_the_glyph_and_the_rest_is_untouched() {
        for side in SIDES {
            let white = filled(side, [255; 4]);
            let out = marked(&white, side, PixelOrder::Argb, Some(TrayMark::Recording));
            let radius = f64::from(side) * DOT_RADIUS;
            let centre = f64::from(side) - radius;
            let gap = (f64::from(side) / 16.0).max(1.0);
            let ring_x = (centre - radius - gap / 2.0) as u32;
            let row = centre as u32;
            assert!(
                pixel(&out, side, ring_x, row)[0] < 255,
                "side {side}: the ring at ({ring_x}, {row}) lets the background through"
            );
            assert_eq!(pixel(&out, side, 0, 0), [255; 4], "side {side}");
            assert_eq!(pixel(&out, side, side - 1, 0), [255; 4], "side {side}");
            assert_eq!(pixel(&out, side, 0, side - 1), [255; 4], "side {side}");
        }
    }

    #[test]
    fn each_mark_draws_its_dot_colour() {
        let side = 32;
        let at = side - (f64::from(side) * DOT_RADIUS) as u32 - 1;
        for (mark, colour) in [
            (TrayMark::Recording, RECORDING_RED),
            (TrayMark::Timer(7), ACTIVITY_BLUE),
            (TrayMark::Awake, ACTIVITY_BLUE),
            (TrayMark::Warning, WARNING_YELLOW),
            (TrayMark::Error, ERROR_RED),
            (TrayMark::Info, INFO_BLUE),
        ] {
            let out = marked(&filled(side, [0; 4]), side, PixelOrder::Argb, Some(mark));
            let [alpha, red, green, blue] = pixel(&out, side, at, at);
            assert_eq!((alpha, [red, green, blue]), (255, colour), "{mark:?}");
        }
    }

    #[test]
    fn both_byte_orders_draw_the_same_pixels() {
        for side in SIDES {
            let argb = filled(side, [128, 10, 20, 30]);
            let bgra = filled(side, [30, 20, 10, 128]);
            let from_argb = marked(&argb, side, PixelOrder::Argb, Some(TrayMark::Recording));
            let from_bgra = marked(&bgra, side, PixelOrder::Bgra, Some(TrayMark::Recording));
            let swapped: Vec<u8> = from_bgra
                .chunks(4)
                .flat_map(|p| [p[3], p[2], p[1], p[0]])
                .collect();
            assert_eq!(swapped, from_argb, "side {side}");
        }
    }

    #[test]
    fn a_buffer_of_the_wrong_size_or_no_size_is_left_as_it_is() {
        let short = vec![255u8; 16 * 16 * 4 - 4];
        assert_eq!(
            marked(&short, 16, PixelOrder::Argb, Some(TrayMark::Recording)),
            short
        );
        let long = vec![255u8; 16 * 16 * 4 + 4];
        assert_eq!(
            marked(&long, 16, PixelOrder::Bgra, Some(TrayMark::Recording)),
            long
        );
        assert!(marked(&[], 0, PixelOrder::Argb, Some(TrayMark::Recording)).is_empty());
        let one = vec![0u8; 4];
        let dot = marked(&one, 1, PixelOrder::Argb, Some(TrayMark::Recording));
        assert_eq!(dot.len(), 4, "a one-pixel icon stays one pixel");
    }
}
