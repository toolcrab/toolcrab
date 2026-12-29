# 0126. Portuguese number words are a setting, and its default follows CLDR's regions

- Status: Accepted
- Date: 2026-12-29

## Context

Brazil and Portugal say some numbers differently: 16 is "dezesseis" or "dezasseis", 10^9 is "um
bilhão" or "mil milhões". Nothing in a text tells the two apart, and there is one set of Portuguese
voices. The number words come from the spellout rules of Unicode CLDR
([0092](0092-rbnf-refuses-where-icu-differs.md)), which has `pt` and `pt_PT`. In CLDR 49 the
cardinals differ in 16, 17, 19 and the scales from 10^9.

## Decision

**The setting** `read_aloud.portuguese_numbers` is `auto`, `brazil` or `portugal`. The owner chose a
setting with a default from the system.

**`auto` follows CLDR.** It takes the first Portuguese in the ordered list of the system's languages
(`toolcrab_platform::preferred_languages`), at any place in it: with English first and `pt-PT`
second it is Portugal's words. The user put that Portuguese in the list, and nothing else tells the
country. That language gives:

- Portugal's words for `pt-PT` and for Portuguese in the regions that CLDR 49 lists under `pt_PT` in
  `parentLocales`: AO, CH, CV, FR, GQ, GW, LU, MO, MZ, ST, TL.
- Brazil's words for all else: `pt-BR`, bare `pt` (CLDR's likely subtags make it `pt_Latn_BR`),
  Portuguese of any other region, which inherits from `pt`, and a list without Portuguese.

**One rule is not CLDR's.** For 10^9 CLDR 49 and ICU say "um mil milhões". Toolcrab says "mil
milhões", as Portuguese does, and as CLDR does for 1000 ("mil") and in Spanish ("mil millones").
`FIXES` in `convert.py` replaces the rule, and the script stops when CLDR no longer has it. The owner
accepted this choice on 2026-12-29.

**In Portugal's words, "mil milhões" and "mil biliões" after a number are a scale**
(`pt::long_scale`). "2 mil milhões" is "dois mil milhões": the number is masculine, whatever noun
follows. Brazil's words do not have the rule.

## Options considered

- **Only the region of the system.** Someone with an English system could not choose.
- **Only the first language of the system.** Someone with an English system and European Portuguese
  second would hear Brazil's words.
- **On Windows, only its display languages** (`GetUserPreferredUILanguages`, all that `sys-locale`
  reads). They are the installed languages of the interface; a second language of the list in
  Settings need not be there.
- **Only Brazil's words, as a known limit.** Listeners in Portugal would keep hearing wrong words.
- **Portugal's words for every region but Brazil.** It is not CLDR's rule: `pt-US` and `pt-GB`
  inherit from `pt`.

## Consequences

- `EUROPEAN_REGIONS` is a copy of CLDR's list. Check it when the rules in `data/rbnf` are updated.
- A comparison of the `pt_PT` words with the ICU of macOS (382,980 results) found the 10^9 rule as
  the only difference.
- For 10^15 CLDR's "um mil biliões" stays: a number in a text has at most 12 digits.
- Portuguese at any place in the system's languages counts; of two, the first decides.
- On Windows `preferred_languages` gives the display languages, then the rest of the list in Settings
  (`GlobalizationPreferences.Languages`). The app's own language and the Translate button read the
  same list, so there they too can take a language that is only in Settings.

## Code

- `crates/toolcrab_read_aloud/src/lib.rs`: `portuguese_of`, `EUROPEAN_REGIONS`,
  `ReadAloudSettings::portuguese`.
- `crates/toolcrab_platform/src/windows.rs`: `joined_languages`.
- `crates/toolcrab_tts/src/prepare/mod.rs`: `Portuguese`.
- `crates/toolcrab_tts/src/prepare/expand/pt.rs`: `long_scale`.
- `crates/toolcrab_tts/data/rbnf/convert.py`: `FIXES`.
