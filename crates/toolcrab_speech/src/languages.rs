//! The languages dictation offers, each with a quality tier.
//!
//! Source: the Whisper paper (arXiv:2212.04356, Appendix D.2.4), word error rate of large-v2 on
//! FLEURS. The cuts at 20 % and 30 % are the product's choice.

use crate::LangCode;
use Tier::{Main, Weaker};

/// How well Whisper recognizes a language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tier {
    /// Word error rate up to 20 %.
    Main,
    /// Word error rate from 20 % to 30 %: the result is noticeably worse.
    Weaker,
}

/// An offered language.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// The Whisper language code.
    pub code: &'static str,
    pub tier: Tier,
}

const fn lang(code: &'static str, tier: Tier) -> Language {
    Language { code, tier }
}

/// Every offered language: the [`Main`] ones, then the [`Weaker`] ones. No other is offered.
pub const LANGUAGES: &[Language] = &[
    lang("es", Main),
    lang("it", Main),
    lang("en", Main),
    lang("pt", Main),
    lang("de", Main),
    lang("ja", Main),
    lang("ru", Main),
    lang("pl", Main),
    lang("fr", Main),
    lang("ca", Main),
    lang("nl", Main),
    lang("id", Main),
    lang("tr", Main),
    lang("ms", Main),
    lang("uk", Main),
    lang("sv", Main),
    lang("vi", Main),
    lang("no", Main),
    lang("fi", Main),
    lang("th", Main),
    lang("ko", Main),
    lang("ro", Main),
    lang("sk", Main),
    lang("tl", Main),
    lang("hr", Main),
    lang("da", Main),
    lang("cs", Main),
    lang("ar", Main),
    lang("bg", Main),
    lang("el", Main),
    lang("gl", Main),
    lang("zh", Main),
    lang("mk", Weaker),
    lang("ta", Weaker),
    lang("bs", Weaker),
    lang("hu", Weaker),
    lang("ur", Weaker),
    lang("et", Weaker),
    lang("hi", Weaker),
    lang("sl", Weaker),
    lang("lv", Weaker),
    lang("az", Weaker),
    lang("sr", Weaker),
    lang("he", Weaker),
];

/// The tier of `code`; `None` when it is not offered.
pub fn tier(code: &LangCode) -> Option<Tier> {
    LANGUAGES.iter().find(|l| l.code == code.0).map(|l| l.tier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::whisper::lang_id;

    fn code(s: &str) -> LangCode {
        LangCode(s.into())
    }

    #[test]
    fn thirty_two_main_then_twelve_weaker() {
        let main = LANGUAGES
            .iter()
            .take_while(|l| l.tier == Tier::Main)
            .count();
        assert_eq!(main, 32);
        assert_eq!(LANGUAGES.len(), 44);
        assert!(LANGUAGES[main..].iter().all(|l| l.tier == Tier::Weaker));
        assert_eq!(LANGUAGES[0].code, "es");
        assert_eq!(LANGUAGES[main].code, "mk");
        assert_eq!(LANGUAGES.last().unwrap().code, "he");
    }

    #[test]
    fn codes_are_unique_and_known_to_whisper() {
        for (i, l) in LANGUAGES.iter().enumerate() {
            assert!(
                LANGUAGES[..i].iter().all(|o| o.code != l.code),
                "{}",
                l.code
            );
            assert!(lang_id(&code(l.code)).is_ok(), "{}", l.code);
        }
    }

    #[test]
    fn tier_of_each_kind() {
        assert_eq!(tier(&code("es")), Some(Tier::Main));
        assert_eq!(tier(&code("uk")), Some(Tier::Main));
        assert_eq!(tier(&code("zh")), Some(Tier::Main));
        assert_eq!(tier(&code("mk")), Some(Tier::Weaker));
        assert_eq!(tier(&code("he")), Some(Tier::Weaker));
    }

    #[test]
    fn languages_not_offered_have_no_tier() {
        assert!(lang_id(&code("cy")).is_ok());
        assert_eq!(tier(&code("cy")), None);
        assert_eq!(tier(&code("xx")), None);
        assert_eq!(tier(&code("")), None);
        assert_eq!(tier(&code("EN")), None);
        assert_eq!(tier(&code("auto")), None);
    }
}
