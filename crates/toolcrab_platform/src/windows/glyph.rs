//! The tray glyph: the Linux tray's white wrench-and-screwdriver drawn in the colour the
//! taskbar needs (dark on a light taskbar), at the size the taskbar's scale asks for.

/// The glyph's coverage at 32 and 64 pixels: the alpha of the Linux tray's ARGB32 pixels.
const SOURCES: [(u32, &[u8]); 2] = [
    (32, include_bytes!("../linux/tray-32.argb")),
    (64, include_bytes!("../linux/tray-64.argb")),
];

/// A colour as red, green, blue.
pub type Rgb = [u8; 3];

const WHITE: Rgb = [255, 255, 255];
const BLACK: Rgb = [0, 0, 0];

/// The glyph's colour for the taskbar's theme: `SystemUsesLightTheme` as the registry holds it
/// (`None` when unset, as before Windows 10 1903, whose taskbar is dark).
pub fn colour(system_uses_light_theme: Option<u32>) -> Rgb {
    match system_uses_light_theme {
        Some(light) if light != 0 => BLACK,
        _ => WHITE,
    }
}

/// The side of a small icon at `dpi` (`SM_CXSMICON`: 16 at 96 dpi), for when the system does
/// not say.
pub fn icon_side(dpi: u32) -> u32 {
    (16 * dpi.max(96)).div_ceil(96)
}

/// The glyph as a `side` × `side` mask: coverage per pixel, rows top down. Drawn from the
/// smallest source at least that big (else the largest), averaged over the area each pixel
/// covers.
pub fn mask(side: u32) -> Vec<u8> {
    let (source_side, argb) = SOURCES
        .iter()
        .find(|(size, _)| *size >= side)
        .unwrap_or(&SOURCES[SOURCES.len() - 1]);
    let alpha: Vec<u8> = argb.iter().step_by(4).copied().collect();
    resample(&alpha, *source_side, side)
}

/// The square mask `source` (`from` pixels a side) at `to` pixels a side: each new pixel is the
/// average of the old ones under it, weighted by how much of each it covers.
pub fn resample(source: &[u8], from: u32, to: u32) -> Vec<u8> {
    if to == 0 {
        return Vec::new();
    }
    let weights: Vec<Vec<(usize, f64)>> = (0..to).map(|i| coverage(i, from, to)).collect();
    let mut out = Vec::with_capacity((to * to) as usize);
    for rows in &weights {
        for columns in &weights {
            let sum: f64 = rows
                .iter()
                .flat_map(|&(y, wy)| {
                    columns
                        .iter()
                        .map(move |&(x, wx)| f64::from(source[y * from as usize + x]) * wy * wx)
                })
                .sum();
            out.push(sum.round().clamp(0.0, 255.0) as u8);
        }
    }
    out
}

/// The old pixels under new pixel `index` along one axis, with the share of the new pixel each
/// covers (the shares add up to 1).
fn coverage(index: u32, from: u32, to: u32) -> Vec<(usize, f64)> {
    let step = f64::from(from) / f64::from(to);
    let (start, end) = (f64::from(index) * step, f64::from(index + 1) * step);
    (start.floor() as usize..(end.ceil() as usize).min(from as usize))
        .map(|old| {
            let overlap = end.min(old as f64 + 1.0) - start.max(old as f64);
            (old, overlap / step)
        })
        .filter(|&(_, share)| share > 0.0)
        .collect()
}

/// `mask` in `colour` as the 32-bit BGRA pixels of an icon's colour bitmap (straight alpha).
pub fn bgra(mask: &[u8], colour: Rgb) -> Vec<u8> {
    let [red, green, blue] = colour;
    mask.iter()
        .flat_map(|&alpha| [blue, green, red, alpha])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_light_taskbar_gets_a_dark_glyph_and_anything_else_a_white_one() {
        assert_eq!(colour(Some(1)), BLACK);
        assert_eq!(colour(Some(0)), WHITE);
        assert_eq!(
            colour(None),
            WHITE,
            "an unset value is the dark taskbar of old"
        );
        assert_eq!(colour(Some(u32::MAX)), BLACK);
    }

    #[test]
    fn the_icon_side_follows_the_scale_and_never_shrinks_below_16() {
        assert_eq!(icon_side(96), 16);
        assert_eq!(icon_side(120), 20);
        assert_eq!(icon_side(144), 24);
        assert_eq!(icon_side(192), 32);
        assert_eq!(icon_side(97), 17, "a part of a pixel rounds up");
        assert_eq!(icon_side(0), 16);
    }

    #[test]
    fn the_sources_are_square_argb_of_their_size() {
        for (side, data) in SOURCES {
            assert_eq!(data.len(), (side * side * 4) as usize);
        }
    }

    #[test]
    fn the_mask_has_the_side_asked_for_from_the_nearest_source() {
        for side in [16, 20, 24, 32, 33, 48, 64, 80] {
            assert_eq!(mask(side).len(), (side * side) as usize, "side {side}");
        }
        let alpha_32: Vec<u8> = SOURCES[0].1.iter().step_by(4).copied().collect();
        assert_eq!(mask(32), alpha_32, "an exact size is copied");
        assert!(mask(16).iter().any(|&a| a > 0) && mask(16).contains(&0));
    }

    #[test]
    fn halving_averages_each_square_of_four() {
        let source = [
            0, 255, 255, 255, 0, 0, 0, 0, 100, 100, 7, 9, 100, 100, 11, 13,
        ];
        assert_eq!(resample(&source, 4, 2), vec![64, 128, 100, 10]);
    }

    #[test]
    fn a_fractional_step_weights_the_pixels_it_cuts() {
        // 3 → 2: each new pixel covers one and a half old ones.
        let source = [90, 0, 0, 90, 0, 0, 90, 0, 0];
        assert_eq!(resample(&source, 3, 2), vec![60, 0, 60, 0]);
        let full = [255; 9];
        assert_eq!(
            resample(&full, 3, 2),
            vec![255; 4],
            "a full mask stays full"
        );
    }

    #[test]
    fn the_same_size_is_unchanged_and_zero_is_empty() {
        let source: Vec<u8> = (0..16).map(|v| v * 16).collect();
        assert_eq!(resample(&source, 4, 4), source);
        assert!(resample(&source, 4, 0).is_empty());
    }

    #[test]
    fn bgra_puts_the_colour_under_the_mask() {
        assert_eq!(
            bgra(&[0, 128, 255], [10, 20, 30]),
            vec![30, 20, 10, 0, 30, 20, 10, 128, 30, 20, 10, 255]
        );
    }
}
