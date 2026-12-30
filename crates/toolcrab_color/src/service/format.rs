//! The text formats of a colour: printing every format and parsing every printed one (plus
//! 3- and 4-digit hex). Pure.
//!
//! Parsing rules: case and extra whitespace do not matter; a value outside its range is
//! refused (never clamped), except hue, which wraps; an alpha value is checked and then
//! dropped (colours here are opaque). CSS colour names are not accepted.

use super::color::Rgb;

/// The longest input that is parsed.
pub const MAX_INPUT: usize = 100;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Format {
    Hex,
    HexAlpha,
    Rgb,
    Rgba,
    Hsl,
    Hwb,
    Oklch,
    Tuple,
}

impl Format {
    pub const ALL: [Format; 8] = [
        Format::Hex,
        Format::HexAlpha,
        Format::Rgb,
        Format::Rgba,
        Format::Hsl,
        Format::Hwb,
        Format::Oklch,
        Format::Tuple,
    ];

    /// The name used in the config and the commands.
    pub fn name(self) -> &'static str {
        match self {
            Format::Hex => "hex",
            Format::HexAlpha => "hex_alpha",
            Format::Rgb => "rgb",
            Format::Rgba => "rgba",
            Format::Hsl => "hsl",
            Format::Hwb => "hwb",
            Format::Oklch => "oklch",
            Format::Tuple => "tuple",
        }
    }

    /// In English; the UI shows [`crate::ui::logic::format_label`].
    pub fn label(self) -> &'static str {
        match self {
            Format::Hex => "HEX",
            Format::HexAlpha => "HEX + alpha",
            Format::Rgb => "RGB",
            Format::Rgba => "RGBA",
            Format::Hsl => "HSL",
            Format::Hwb => "HWB",
            Format::Oklch => "OKLCH",
            Format::Tuple => "r, g, b",
        }
    }

    pub fn from_name(name: &str) -> Option<Format> {
        Format::ALL
            .into_iter()
            .find(|format| format.name().eq_ignore_ascii_case(name.trim()))
    }
}

/// How the formats are written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Style {
    pub uppercase_hex: bool,
    /// `rgb(255, 0, 0)` instead of `rgb(255 0 0)` (also for rgba and hsl).
    pub legacy_commas: bool,
}

/// `color` written in `format`.
pub fn print(color: Rgb, format: Format, style: Style) -> String {
    let Rgb { r, g, b } = color;
    let list = |parts: &[String]| {
        if style.legacy_commas {
            parts.join(", ")
        } else {
            parts.join(" ")
        }
    };
    match format {
        Format::Hex | Format::HexAlpha => {
            let alpha = if format == Format::HexAlpha { "ff" } else { "" };
            let hex = format!("#{r:02x}{g:02x}{b:02x}{alpha}");
            if style.uppercase_hex {
                hex.to_uppercase()
            } else {
                hex
            }
        }
        Format::Rgb => format!("rgb({})", list(&[r, g, b].map(|c| c.to_string()))),
        Format::Rgba => {
            let channels = [r, g, b].map(|c| c.to_string());
            if style.legacy_commas {
                format!("rgba({}, 1)", channels.join(", "))
            } else {
                format!("rgba({} / 1)", channels.join(" "))
            }
        }
        Format::Hsl => {
            let (h, s, l) = color.to_hsl();
            let parts = [number(h, 1), percent(s, 1), percent(l, 1)];
            format!("hsl({})", list(&parts))
        }
        Format::Hwb => {
            let (h, w, bl) = color.to_hwb();
            format!("hwb({} {} {})", number(h, 1), percent(w, 1), percent(bl, 1))
        }
        Format::Oklch => {
            let (l, c, h) = color.to_oklch();
            format!("oklch({} {} {})", percent(l, 2), number(c, 4), number(h, 2))
        }
        Format::Tuple => format!("{r}, {g}, {b}"),
    }
}

/// `value` with at most `decimals` decimals, without trailing zeros (and never `-0`).
fn number(value: f64, decimals: usize) -> String {
    // Rounded here, half away from zero; `format!` alone would round half to even.
    let scale = 10f64.powi(decimals as i32);
    let value = (value * scale).round() / scale;
    let text = format!("{value:.decimals$}");
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        text
    };
    if text == "-0" { "0".into() } else { text }
}

fn percent(share: f64, decimals: usize) -> String {
    format!("{}%", number(share * 100.0, decimals))
}

/// Why [`parse`] refused a text. `Display` is the English the commands return; the UI has its
/// own sentences ([`crate::ui::logic::hint_text`]).
#[derive(Debug, Clone, PartialEq)]
pub enum ParseError {
    Empty,
    TooLong,
    MissingParen,
    Unknown(String),
    NotHexDigit(String),
    HexLength(String),
    OneAlpha,
    NeedsThree(String),
    NegativeChroma,
    OutsideSrgb,
    UnknownFunction(String),
    NotANumber(String),
    OutOfRange { token: String, min: f64, max: f64 },
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "type a colour, such as #1e90ff or rgb(30 144 255)"),
            Self::TooLong => write!(f, "too long (at most {MAX_INPUT} characters)"),
            Self::MissingParen => write!(f, "a `)` is missing"),
            Self::Unknown(text) => write!(f, "`{text}` is not a colour this picker reads"),
            Self::NotHexDigit(hex) => {
                write!(f, "`#{hex}` has a character that is not a hex digit")
            }
            Self::HexLength(hex) => write!(f, "`#{hex}` needs 3, 4, 6 or 8 hex digits"),
            Self::OneAlpha => write!(f, "one alpha value is allowed after `/`"),
            Self::NeedsThree(name) => write!(f, "`{name}()` needs three values"),
            Self::NegativeChroma => write!(f, "the chroma cannot be negative"),
            Self::OutsideSrgb => write!(
                f,
                "this colour is outside sRGB, the colour space of the web"
            ),
            Self::UnknownFunction(name) => {
                write!(f, "`{name}()` is not a colour function this picker reads")
            }
            Self::NotANumber(token) => write!(f, "`{token}` is not a number"),
            Self::OutOfRange { token, min, max } => write!(f, "`{token}` is outside {min}–{max}"),
        }
    }
}

impl std::error::Error for ParseError {}

/// The colour written in `input`, in any format [`print()`] writes, or 3- / 4-digit hex.
pub fn parse(input: &str) -> Result<Rgb, ParseError> {
    let text = input.trim();
    if text.is_empty() {
        return Err(ParseError::Empty);
    }
    if text.chars().count() > MAX_INPUT {
        return Err(ParseError::TooLong);
    }
    let lower = text.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        return parse_hex(hex);
    }
    if let Some(open) = lower.find('(') {
        let name = lower[..open].trim();
        let Some(inner) = lower[open + 1..].trim_end().strip_suffix(')') else {
            return Err(ParseError::MissingParen);
        };
        return parse_function(name, inner);
    }
    if lower.chars().all(|c| c.is_ascii_hexdigit()) && [3, 4, 6, 8].contains(&lower.len()) {
        return parse_hex(&lower);
    }
    let parts: Vec<&str> = lower
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|part| !part.is_empty())
        .collect();
    if parts.len() == 3 && parts.iter().all(|part| part.parse::<f64>().is_ok()) {
        let channels = parts
            .iter()
            .map(|part| channel(part))
            .collect::<Result<Vec<_>, _>>()?;
        return Ok(Rgb::new(channels[0], channels[1], channels[2]));
    }
    Err(ParseError::Unknown(text.to_string()))
}

fn parse_hex(hex: &str) -> Result<Rgb, ParseError> {
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(ParseError::NotHexDigit(hex.to_string()));
    }
    let digit = |index: usize, width: usize| {
        u8::from_str_radix(&hex[index * width..index * width + width], 16).unwrap_or(0)
    };
    match hex.len() {
        3 | 4 => {
            let short = |index: usize| digit(index, 1) * 17;
            Ok(Rgb::new(short(0), short(1), short(2)))
        }
        6 | 8 => Ok(Rgb::new(digit(0, 2), digit(1, 2), digit(2, 2))),
        _ => Err(ParseError::HexLength(hex.to_string())),
    }
}

fn parse_function(name: &str, inner: &str) -> Result<Rgb, ParseError> {
    let spaced = inner.replace(',', " ").replace('/', " / ");
    let mut tokens: Vec<&str> = spaced.split_whitespace().collect();
    let commas = inner.contains(',');
    let alpha = match tokens.iter().position(|token| *token == "/") {
        Some(at) if at + 2 == tokens.len() => {
            let alpha = tokens[at + 1];
            tokens.truncate(at);
            Some(alpha)
        }
        Some(_) => return Err(ParseError::OneAlpha),
        None if commas && tokens.len() == 4 => tokens.pop(),
        None => None,
    };
    if let Some(alpha) = alpha {
        check_alpha(alpha)?;
    }
    let [first, second, third] = tokens[..] else {
        return Err(ParseError::NeedsThree(name.to_string()));
    };
    match name {
        "rgb" | "rgba" => Ok(Rgb::new(channel(first)?, channel(second)?, channel(third)?)),
        "hsl" | "hsla" => Ok(Rgb::from_hsl(
            hue(first)?,
            share(second, true)?,
            share(third, true)?,
        )),
        "hwb" => Ok(Rgb::from_hwb(
            hue(first)?,
            share(second, true)?,
            share(third, true)?,
        )),
        "oklch" => {
            let lightness = share(first, false)?;
            let chroma: f64 = plain_number(second)?;
            if chroma < 0.0 {
                return Err(ParseError::NegativeChroma);
            }
            Rgb::from_oklch(lightness, chroma, hue(third)?).ok_or(ParseError::OutsideSrgb)
        }
        other => Err(ParseError::UnknownFunction(other.to_string())),
    }
}

fn plain_number(token: &str) -> Result<f64, ParseError> {
    token
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
        .ok_or_else(|| ParseError::NotANumber(token.to_string()))
}

/// A red, green or blue value: 0–255, or 0–100 %.
fn channel(token: &str) -> Result<u8, ParseError> {
    let value = match token.strip_suffix('%') {
        Some(percent) => in_range(plain_number(percent)?, 0.0, 100.0, token)? * 255.0 / 100.0,
        None => in_range(plain_number(token)?, 0.0, 255.0, token)?,
    };
    Ok(value.round() as u8)
}

/// A hue in degrees (`deg` optional); any value, it wraps.
fn hue(token: &str) -> Result<f64, ParseError> {
    plain_number(token.strip_suffix("deg").unwrap_or(token))
}

/// A share from 0 to 1, written as 0–100 % (a bare number counts as percent when
/// `bare_is_percent`, else as 0–1).
fn share(token: &str, bare_is_percent: bool) -> Result<f64, ParseError> {
    match token.strip_suffix('%') {
        Some(percent) => Ok(in_range(plain_number(percent)?, 0.0, 100.0, token)? / 100.0),
        None if bare_is_percent => Ok(in_range(plain_number(token)?, 0.0, 100.0, token)? / 100.0),
        None => in_range(plain_number(token)?, 0.0, 1.0, token),
    }
}

fn check_alpha(token: &str) -> Result<(), ParseError> {
    match token.strip_suffix('%') {
        Some(percent) => in_range(plain_number(percent)?, 0.0, 100.0, token).map(|_| ()),
        None => in_range(plain_number(token)?, 0.0, 1.0, token).map(|_| ()),
    }
}

fn in_range(value: f64, min: f64, max: f64, token: &str) -> Result<f64, ParseError> {
    if (min..=max).contains(&value) {
        Ok(value)
    } else {
        Err(ParseError::OutOfRange {
            token: token.to_string(),
            min,
            max,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOWER: Style = Style {
        uppercase_hex: false,
        legacy_commas: false,
    };
    const LEGACY: Style = Style {
        uppercase_hex: true,
        legacy_commas: true,
    };

    const SAMPLES: [Rgb; 10] = [
        Rgb::BLACK,
        Rgb::WHITE,
        Rgb::new(255, 0, 0),
        Rgb::new(0, 255, 0),
        Rgb::new(0, 0, 255),
        Rgb::new(128, 128, 128),
        Rgb::new(0, 0, 1),
        Rgb::new(254, 255, 255),
        Rgb::new(30, 144, 255),
        Rgb::new(250, 128, 114),
    ];

    fn near(a: Rgb, b: Rgb) -> bool {
        [(a.r, b.r), (a.g, b.g), (a.b, b.b)]
            .iter()
            .all(|(x, y)| x.abs_diff(*y) <= 1)
    }

    #[test]
    fn every_printed_format_parses_back() {
        for color in SAMPLES {
            for format in Format::ALL {
                for style in [LOWER, LEGACY] {
                    let text = print(color, format, style);
                    let back = parse(&text).unwrap_or_else(|e| panic!("{text}: {e}"));
                    let exact = !matches!(format, Format::Oklch);
                    assert!(
                        if exact {
                            back == color
                        } else {
                            near(back, color)
                        },
                        "{text} -> {back:?}, wanted {color:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn printed_examples() {
        let blue = Rgb::new(30, 144, 255);
        assert_eq!(print(blue, Format::Hex, LOWER), "#1e90ff");
        assert_eq!(print(blue, Format::Hex, LEGACY), "#1E90FF");
        assert_eq!(print(blue, Format::HexAlpha, LOWER), "#1e90ffff");
        assert_eq!(print(blue, Format::Rgb, LOWER), "rgb(30 144 255)");
        assert_eq!(print(blue, Format::Rgb, LEGACY), "rgb(30, 144, 255)");
        assert_eq!(print(blue, Format::Rgba, LOWER), "rgba(30 144 255 / 1)");
        assert_eq!(print(blue, Format::Rgba, LEGACY), "rgba(30, 144, 255, 1)");
        assert_eq!(print(blue, Format::Hsl, LOWER), "hsl(209.6 100% 55.9%)");
        assert_eq!(print(blue, Format::Hsl, LEGACY), "hsl(209.6, 100%, 55.9%)");
        assert_eq!(
            print(Rgb::new(255, 0, 0), Format::Hwb, LOWER),
            "hwb(0 0% 0%)"
        );
        assert_eq!(
            print(Rgb::new(255, 0, 0), Format::Oklch, LOWER),
            "oklch(62.8% 0.2577 29.23)"
        );
        assert_eq!(
            print(Rgb::new(128, 128, 128), Format::Hsl, LOWER),
            "hsl(0 0% 50.2%)"
        );
        assert_eq!(print(blue, Format::Tuple, LOWER), "30, 144, 255");
        assert_eq!(print(Rgb::BLACK, Format::Oklch, LOWER), "oklch(0% 0 0)");
    }

    #[test]
    fn short_hex_bare_hex_case_and_whitespace() {
        assert_eq!(parse("#fff"), Ok(Rgb::WHITE));
        assert_eq!(
            parse("#F00F"),
            Ok(Rgb::new(255, 0, 0)),
            "4 digits: alpha dropped"
        );
        assert_eq!(parse("  #1E90FF  "), Ok(Rgb::new(30, 144, 255)));
        assert_eq!(parse("1e90ff"), Ok(Rgb::new(30, 144, 255)), "without #");
        assert_eq!(parse("#1e90ff80"), Ok(Rgb::new(30, 144, 255)));
        assert_eq!(parse("RGB( 30 ,144,  255 )"), Ok(Rgb::new(30, 144, 255)));
        assert_eq!(
            parse("30 144 255"),
            Ok(Rgb::new(30, 144, 255)),
            "a tuple with spaces"
        );
    }

    #[test]
    fn percent_numbers_deg_and_alpha() {
        assert_eq!(parse("rgb(100% 0% 50%)"), Ok(Rgb::new(255, 0, 128)));
        assert_eq!(parse("hsl(120deg 100% 50%)"), Ok(Rgb::new(0, 255, 0)));
        assert_eq!(
            parse("hsl(480 100 50)"),
            Ok(Rgb::new(0, 255, 0)),
            "hue wraps; bare numbers are percent"
        );
        assert_eq!(parse("hsla(0, 100%, 50%, 0.5)"), Ok(Rgb::new(255, 0, 0)));
        assert_eq!(parse("rgb(0 0 0 / 50%)"), Ok(Rgb::BLACK));
        assert_eq!(
            parse("oklch(0.628 0.2577 29.23)").map(|c| near(c, Rgb::new(255, 0, 0))),
            Ok(true)
        );
    }

    #[test]
    fn out_of_range_is_refused_not_clamped() {
        for bad in [
            "rgb(256 0 0)",
            "rgb(-1 0 0)",
            "rgb(101% 0 0)",
            "hsl(0 101% 50%)",
            "hsl(0 50% -1%)",
            "hwb(0 0% 120%)",
            "rgb(0 0 0 / 1.5)",
            "oklch(101% 0 0)",
            "oklch(50% -0.1 0)",
            "oklch(70% 0.4 150)",
            "256, 0, 0",
        ] {
            assert!(parse(bad).is_err(), "{bad}");
        }
        assert_eq!(
            parse("rgb(255 0 0)"),
            Ok(Rgb::new(255, 0, 0)),
            "at the limit"
        );
        assert_eq!(parse("hwb(0 0% 100%)"), Ok(Rgb::BLACK));
    }

    #[test]
    fn garbage_empty_and_overlong_input() {
        for bad in [
            "",
            "   ",
            "#",
            "#ff",
            "#fffff",
            "#ggg",
            "red",
            "rgb(",
            "rgb(1 2)",
            "rgb(1 2 3 4 5)",
            "rgb(a b c)",
            "lab(50 0 0)",
            "rgb(1 2 3 / )",
            "rgb(1 2 3 / 1 / 1)",
            "1, 2",
            "nan, 0, 0",
            "rgb(inf 0 0)",
            "abcde",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        let long = format!("#fff{}", " ".repeat(MAX_INPUT));
        assert!(
            parse(&long).is_ok(),
            "surrounding whitespace does not count"
        );
        let long = format!("rgb({}0 0 0)", "0".repeat(MAX_INPUT));
        assert_eq!(parse(&long), Err(ParseError::TooLong));
        let exactly = format!("rgb({}0 0 0)", "0".repeat(MAX_INPUT - 10));
        assert_eq!(exactly.len(), MAX_INPUT);
        assert!(parse(&exactly).is_ok());
    }

    #[test]
    fn format_names_round_trip_and_unknown_ones_are_none() {
        for format in Format::ALL {
            assert_eq!(Format::from_name(format.name()), Some(format));
        }
        assert_eq!(Format::from_name(" HEX "), Some(Format::Hex));
        assert_eq!(Format::from_name("lab"), None);
        assert_eq!(number(-0.01, 1), "0");
        assert_eq!(number(2.5, 0), "3", "half rounds up");
        assert_eq!(number(0.125, 2), "0.13");
        assert_eq!(number(10.0, 2), "10", "no trailing zeros");
    }
}
