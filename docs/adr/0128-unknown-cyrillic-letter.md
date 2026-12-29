# 0128. A Cyrillic letter that no known language has means no answer

- Status: Accepted
- Date: 2026-12-29

## Context

`text_language` tells the language of a text for the text window. Its detector knows six languages in
Cyrillic script: Russian, Ukrainian, Belarusian, Bulgarian, Serbian and Macedonian. It gives Kazakh,
Kyrgyz or Uzbek text to one of these; Kazakh came out as Belarusian. A wrong language is worse than
none, because the caller can handle `None`.

## Decision

A mostly Cyrillic text with a letter that none of the six languages has (Kazakh `қ`, Mongolian `ө`)
gives `None`. `OTHER_KNOWN_CYRILLIC` lists the letters that the four languages beyond Russian and
Ukrainian add.

A name with such a letter in a Russian or Ukrainian text ("Мы приехали в город Қарағанды и сразу …")
does not count (`quotes_names`). The rest of the text gives the answer when both are true:

- Every word with such a letter starts with a capital. A text really written in Kazakh or Mongolian
  has lower-case ones too.
- The rest has more words of `OWN_CYRILLIC_WORDS` in that language ("и", "это", "що") than there are
  such names. The detector alone is no proof here: it is sure that some Kazakh is Belarusian. The lists
  leave out words that Turkic languages or Tajik also write ("не", "он", "у").

## Options considered

- **Refuse Belarusian when the text has a letter that Belarusian lacks.** It lost because a
  Belarusian text that quotes a Russian title ("Война и мир") would lose its right answer.

## Consequences

- A Russian or Ukrainian text with as many such names as own words ("Поезд ушёл в Қарағанды и
  Өскемен."), or with such a word in lower case ("слово «қала»"), gives `None`.
- A Belarusian, Bulgarian, Serbian or Macedonian text with such a name gives `None`: these languages
  have no list of own words.
- When the detector learns another Cyrillic language, its letters go into the list.

## Code

- `crates/toolcrab_tts/src/prepare/language.rs`: `cyrillic`, `quotes_names`,
  `OTHER_KNOWN_CYRILLIC`, `OWN_CYRILLIC_WORDS`, test
  `text_language_of_a_text_with_an_unknown_name`.
