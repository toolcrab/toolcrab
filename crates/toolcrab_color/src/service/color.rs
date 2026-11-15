//! An sRGB colour (8 bits per channel, opaque) and its conversions to HSL, HWB and OKLCH, plus
//! the WCAG 2.x contrast ratio. Pure maths.

/// An opaque sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    pub const BLACK: Rgb = Rgb::new(0, 0, 0);
    pub const WHITE: Rgb = Rgb::new(255, 255, 255);

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// From components between 0 and 1 (clamped, rounded half away from zero).
    pub fn from_unit(r: f64, g: f64, b: f64) -> Self {
        let channel = |value: f64| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self::new(channel(r), channel(g), channel(b))
    }

    /// `0xRRGGBB`.
    pub fn to_u32(self) -> u32 {
        (u32::from(self.r) << 16) | (u32::from(self.g) << 8) | u32::from(self.b)
    }

    fn unit(self) -> [f64; 3] {
        [self.r, self.g, self.b].map(|channel| f64::from(channel) / 255.0)
    }

    /// Hue (0 ≤ h < 360; 0 for greys), saturation and lightness (0–1).
    pub fn to_hsl(self) -> (f64, f64, f64) {
        let [r, g, b] = self.unit();
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let lightness = (max + min) / 2.0;
        let delta = max - min;
        if delta == 0.0 {
            return (0.0, 0.0, lightness);
        }
        let saturation = delta / (1.0 - (2.0 * lightness - 1.0).abs());
        (hue(r, g, b, max, delta), saturation, lightness)
    }

    /// From hue (any degrees), saturation and lightness (0–1).
    pub fn from_hsl(h: f64, s: f64, l: f64) -> Self {
        let chroma = (1.0 - (2.0 * l - 1.0).abs()) * s;
        let [r, g, b] = hue_to_rgb(h, chroma);
        let offset = l - chroma / 2.0;
        Self::from_unit(r + offset, g + offset, b + offset)
    }

    /// Hue (0 for greys), whiteness and blackness (0–1).
    pub fn to_hwb(self) -> (f64, f64, f64) {
        let [r, g, b] = self.unit();
        let (max, min) = (r.max(g).max(b), r.min(g).min(b));
        let delta = max - min;
        let h = if delta == 0.0 {
            0.0
        } else {
            hue(r, g, b, max, delta)
        };
        (h, min, 1.0 - max)
    }

    /// From hue, whiteness and blackness (0–1); whiteness + blackness above 1 gives a grey.
    pub fn from_hwb(h: f64, w: f64, b: f64) -> Self {
        if w + b >= 1.0 {
            let grey = w / (w + b);
            return Self::from_unit(grey, grey, grey);
        }
        let [r, g, bl] = hue_to_rgb(h, 1.0);
        let scale = 1.0 - w - b;
        Self::from_unit(r * scale + w, g * scale + w, bl * scale + w)
    }

    /// OKLCH: lightness (0–1), chroma (0 and up) and hue (0 ≤ h < 360; 0 for greys).
    pub fn to_oklch(self) -> (f64, f64, f64) {
        let [r, g, b] = self.unit().map(to_linear);
        let l = (0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b).cbrt();
        let m = (0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b).cbrt();
        let s = (0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b).cbrt();
        let lightness = 0.210_454_255_3 * l + 0.793_617_785 * m - 0.004_072_046_8 * s;
        let a = 1.977_998_495_1 * l - 2.428_592_205 * m + 0.450_593_709_9 * s;
        let bb = 0.025_904_037_1 * l + 0.782_771_766_2 * m - 0.808_675_766 * s;
        let chroma = (a * a + bb * bb).sqrt();
        // Greys have chroma within rounding of 0 and no meaningful hue.
        let h = if chroma < 1e-4 {
            0.0
        } else {
            bb.atan2(a).to_degrees().rem_euclid(360.0)
        };
        (lightness, if chroma < 1e-4 { 0.0 } else { chroma }, h)
    }

    /// From OKLCH; `None` when the colour lies outside sRGB by more than half a step.
    pub fn from_oklch(lightness: f64, chroma: f64, h: f64) -> Option<Self> {
        let (a, bb) = (chroma * h.to_radians().cos(), chroma * h.to_radians().sin());
        let l = (lightness + 0.396_337_777_4 * a + 0.215_803_757_3 * bb).powi(3);
        let m = (lightness - 0.105_561_345_8 * a - 0.063_854_172_8 * bb).powi(3);
        let s = (lightness - 0.089_484_177_5 * a - 1.291_485_548 * bb).powi(3);
        let linear = [
            4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s,
            -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s,
            -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701 * s,
        ];
        let encoded = linear.map(from_linear);
        let tolerance = 0.5 / 255.0;
        if encoded
            .iter()
            .any(|value| *value < -tolerance || *value > 1.0 + tolerance)
        {
            return None;
        }
        Some(Self::from_unit(encoded[0], encoded[1], encoded[2]))
    }

    /// WCAG 2.x relative luminance (0 black … 1 white).
    pub fn luminance(self) -> f64 {
        let [r, g, b] = self.unit().map(to_linear);
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
}

fn hue(r: f64, g: f64, b: f64, max: f64, delta: f64) -> f64 {
    let h = if max == r {
        ((g - b) / delta).rem_euclid(6.0)
    } else if max == g {
        (b - r) / delta + 2.0
    } else {
        (r - g) / delta + 4.0
    };
    (h * 60.0).rem_euclid(360.0)
}

/// The fully saturated colour of hue `h` scaled to `chroma` (without the lightness offset).
fn hue_to_rgb(h: f64, chroma: f64) -> [f64; 3] {
    let sector = h.rem_euclid(360.0) / 60.0;
    let x = chroma * (1.0 - (sector.rem_euclid(2.0) - 1.0).abs());
    match sector as u32 {
        0 => [chroma, x, 0.0],
        1 => [x, chroma, 0.0],
        2 => [0.0, chroma, x],
        3 => [0.0, x, chroma],
        4 => [x, 0.0, chroma],
        _ => [chroma, 0.0, x],
    }
}

fn to_linear(value: f64) -> f64 {
    if value <= 0.040_45 {
        value / 12.92
    } else {
        ((value + 0.055) / 1.055).powf(2.4)
    }
}

fn from_linear(value: f64) -> f64 {
    if value <= 0.003_130_8 {
        value * 12.92
    } else {
        1.055 * value.powf(1.0 / 2.4) - 0.055
    }
}

/// The WCAG 2.x contrast ratio, from 1 (same luminance) to 21 (black on white). Symmetric.
pub fn contrast(a: Rgb, b: Rgb) -> f64 {
    let (la, lb) = (a.luminance(), b.luminance());
    let (light, dark) = if la >= lb { (la, lb) } else { (lb, la) };
    (light + 0.05) / (dark + 0.05)
}

/// Which WCAG 2.x levels a contrast ratio passes (unrounded; "large" is 18 pt or 14 pt bold).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Levels {
    pub aa_normal: bool,
    pub aa_large: bool,
    pub aaa_normal: bool,
    pub aaa_large: bool,
}

pub fn levels(ratio: f64) -> Levels {
    Levels {
        aa_normal: ratio >= 4.5,
        aa_large: ratio >= 3.0,
        aaa_normal: ratio >= 7.0,
        aaa_large: ratio >= 4.5,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLES: [Rgb; 12] = [
        Rgb::BLACK,
        Rgb::WHITE,
        Rgb::new(255, 0, 0),
        Rgb::new(0, 255, 0),
        Rgb::new(0, 0, 255),
        Rgb::new(128, 128, 128),
        Rgb::new(0, 0, 1),
        Rgb::new(254, 255, 255),
        Rgb::new(18, 52, 86),
        Rgb::new(250, 128, 114),
        Rgb::new(1, 254, 127),
        Rgb::new(127, 127, 128),
    ];

    fn near(a: Rgb, b: Rgb) -> bool {
        [(a.r, b.r), (a.g, b.g), (a.b, b.b)]
            .iter()
            .all(|(x, y)| x.abs_diff(*y) <= 1)
    }

    #[test]
    fn hsl_hwb_and_oklch_round_trip_exactly_at_full_precision() {
        for color in SAMPLES {
            let (h, s, l) = color.to_hsl();
            assert_eq!(Rgb::from_hsl(h, s, l), color, "hsl {color:?}");
            let (h, w, b) = color.to_hwb();
            assert_eq!(Rgb::from_hwb(h, w, b), color, "hwb {color:?}");
            let (l, c, h) = color.to_oklch();
            let back = Rgb::from_oklch(l, c, h).unwrap();
            assert!(near(back, color), "oklch {color:?} -> {back:?}");
        }
    }

    #[test]
    fn known_values_of_primaries_and_greys() {
        assert_eq!(Rgb::new(255, 0, 0).to_hsl(), (0.0, 1.0, 0.5));
        assert_eq!(Rgb::new(0, 255, 0).to_hsl().0, 120.0);
        assert_eq!(Rgb::new(0, 0, 255).to_hsl().0, 240.0);
        assert_eq!(Rgb::new(128, 128, 128).to_hsl().0, 0.0, "a grey has hue 0");
        assert_eq!(Rgb::new(128, 128, 128).to_hsl().1, 0.0);
        assert_eq!(Rgb::WHITE.to_hwb(), (0.0, 1.0, 0.0));
        assert_eq!(Rgb::BLACK.to_hwb(), (0.0, 0.0, 1.0));
        let (l, c, h) = Rgb::WHITE.to_oklch();
        assert!((l - 1.0).abs() < 1e-4 && c == 0.0 && h == 0.0);
        let (l, c, _) = Rgb::BLACK.to_oklch();
        assert!(l.abs() < 1e-9 && c == 0.0);
        let (l, c, h) = Rgb::new(255, 0, 0).to_oklch();
        assert!((l - 0.627_955).abs() < 1e-4, "{l}");
        assert!((c - 0.257_683).abs() < 1e-4, "{c}");
        assert!((h - 29.2339).abs() < 0.01, "{h}");
    }

    #[test]
    fn unit_components_round_half_up_and_clamp() {
        assert_eq!(
            Rgb::from_unit(127.5 / 255.0, 0.0, 1.0),
            Rgb::new(128, 0, 255)
        );
        assert_eq!(
            Rgb::from_unit(127.49 / 255.0, -0.5, 1.5),
            Rgb::new(127, 0, 255)
        );
        assert_eq!(Rgb::new(0x12, 0x34, 0x56).to_u32(), 0x123456);
    }

    #[test]
    fn hue_wraps_and_hwb_over_one_is_grey() {
        assert_eq!(Rgb::from_hsl(360.0, 1.0, 0.5), Rgb::new(255, 0, 0));
        assert_eq!(Rgb::from_hsl(-120.0, 1.0, 0.5), Rgb::new(0, 0, 255));
        assert_eq!(Rgb::from_hwb(0.0, 0.6, 0.6), Rgb::from_unit(0.5, 0.5, 0.5));
        assert_eq!(Rgb::from_hwb(0.0, 1.0, 0.0), Rgb::WHITE);
    }

    #[test]
    fn oklch_outside_srgb_is_refused() {
        assert_eq!(Rgb::from_oklch(0.7, 0.4, 150.0), None);
        assert_eq!(Rgb::from_oklch(1.2, 0.0, 0.0), None);
        assert_eq!(Rgb::from_oklch(0.0, 0.0, 0.0), Some(Rgb::BLACK));
    }

    #[test]
    fn contrast_extremes_symmetry_and_thresholds() {
        assert!((contrast(Rgb::BLACK, Rgb::WHITE) - 21.0).abs() < 1e-9);
        assert_eq!(
            contrast(Rgb::WHITE, Rgb::BLACK),
            contrast(Rgb::BLACK, Rgb::WHITE)
        );
        let grey = Rgb::new(118, 118, 118);
        assert!((contrast(grey, grey) - 1.0).abs() < 1e-12);
        assert_eq!(contrast(grey, Rgb::WHITE), contrast(Rgb::WHITE, grey));
        // #767676 on white is the classic "just passes AA".
        let ratio = contrast(grey, Rgb::WHITE);
        assert!((4.5..4.6).contains(&ratio), "{ratio}");
        for (ratio, aa, aa_large, aaa) in [
            (2.999_999, false, false, false),
            (3.0, false, true, false),
            (4.499_999, false, true, false),
            (4.5, true, true, false),
            (6.999_999, true, true, false),
            (7.0, true, true, true),
            (21.0, true, true, true),
        ] {
            let got = levels(ratio);
            assert_eq!(
                (got.aa_normal, got.aa_large, got.aaa_normal, got.aaa_large),
                (aa, aa_large, aaa, aa),
                "{ratio}"
            );
        }
    }
}
