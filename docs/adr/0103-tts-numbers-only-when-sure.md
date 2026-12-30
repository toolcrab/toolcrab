# 0103. Numbers become words only when their reading is sure

- Status: Accepted
- Date: 2026-12-28

## Context

Before synthesis, `toolcrab_tts::prepare` writes numbers as words. A wrong word is worse than
digits, which the model can read itself. The language of a short sentence is a guess, and the same
digits can be a price, a phone number, a year or a count. The full rules, the evidence rule E1 and
the known ceilings are in [ARCHITECTURE.md, section
8](../../ARCHITECTURE.md#8-dictation-speech-and-text-models). This record keeps the reasons behind
single branches.

## Decision

Language:

- A wrong language for a short sentence is acceptable only where no number can be said in it.
- Short English with a digit that the detector gives to a language outside the seven becomes
  `Other`, so the model reads it as written.
- Parts that a join table joins at a dot are one sentence: German, or `Other` when the joined text
  or a part with a number is not surely German. With a default that is not Latin, a short German
  part alone is taken for English, and then there is no join.
- In `goes_on`, digits before a dot are no ordinal after `:` or `,` (a time or a decimal) or after
  a letter (a code).

- The detector gives English such as "Water freezes under 32 Fahrenheit." to German. A higher bar for
  it would lose real German. So text with a digit or a sign such as "€" or "%" gets German words only
  when it shows that it is German (`shows_german`), and does not have more English words than German
  ones (`more_english_than_german`).
  - It shows German by a word that only German writes ("Minuten", "mit"), or by a lower-case word
    with an umlaut or "ß". A capitalised one may be a name ("Müller scored 13 goals.").
  - A word that English writes too, in a name or as its own ("Red hat", "Des Moines"), is half a
    sign: two different ones are needed, and no English word in the text. "von" is no sign at all:
    "Von der Leyen received 5 votes." would have two.
  - A part of one or two words ("Der 3." before "Oktober ist ein Feiertag.") has no room for a sign and
    may take it from the whole sentence. A longer part may not: it can be English after a German dot.
- "Not sure" is only about the words for the numbers. The voice of an `Other` sentence is that of the
  nearest sentence with a language of its own, an earlier one first (`Piece::voice_language`); only a
  text without one is left to the default language. Else one German sentence with a year was read by
  the English voice between two German ones.
- One quoted word or name of another script does not cost a Latin text its language
  (`without_quoted_word`): "Das Wort «мир» hat 3 Buchstaben." has "drei". The check reads the text
  without that word. The text stays as written when a number may belong to the other script:
  - the number is next to the foreign word: "3 кг" is not "drei кг";
  - the foreign words are in more than one place: "Модель BMW 3 GT стоит дорого и т. д. Das neue
    Auto …" has a Russian number between two Latin words;
  - more than 2 letters of 5 are foreign. This lets a title of three short words pass ("Война и мир").
  - A lone Greek letter is a symbol and not a word, so it may stand next to a number ("π = 3,14").
  - A split where the script changes would also cut Russian such as "см. Settings".

Ambiguous shapes:

- Money with more than two decimals stays as written: it may use the group mark of another country
  ("12,505 €").
- A year that a language leaves to the model (`written_years`) stays in digits even when a noun may
  make it a count ("dal 2026 lavoro"). Digits are safe in both readings.
- Numbers with only spaces between them that are no valid phone stay as written: they are a phone
  of another shape or a list.
- A phone number in one run needs the country code or a cue word before it. Digits alone may be an ID
  or an amount.
- A cue word farther away in the clause counts only when no noun follows the number and it does not
  end in "000". One digit after another is still right for an ID, but wrong for an amount.
  - It must also be a cue that always means a phone (`Phone::cues`: "teléfono", "ligue-me", "llama
    gratis"). A cue with another meaning (`Phone::doubtful_cues`: "se llama Acme", "a Liga Portugal",
    "telefonía móvil", the company WhatsApp) counts only among the three words before the number. Far
    back in the clause it often belongs to another thing, and the number is then an amount ("La
    empresa se llama Acme y este año factura 612 345 678").
  - In French a doubtful cue counts anywhere in the clause too (`Phone::other_numbers`: "Appelez notre
    service client au 0612345678"). Every French phone has ten digits and starts with 0, and no amount
    or count starts with 0. What is left is an ID of ten digits, so a word for a thing with its own
    number between the cue and the number ("joindre la facture 0612345678") stops the search, and so
    does "00" at the start, which no French phone has. The other languages have no such rule: a
    Spanish or Portuguese phone looks like an amount, and so does an Italian mobile number.
- A bare "º" may be a degree sign. It makes an ordinal only before a word that may be a noun ("3º
  andar"), before a month, or after a singular article ("no 5º").
  - A word that may show a temperature or an angle ("abaixo", "stasera", "norte") proves nothing, and
    the number stays as written. These words are in `Marks::degree_words` and not in `not_nouns`,
    because the doubt points the other way. In `not_nouns` a word makes other rules say more ("345 678
    9012 domani" is a phone), so a doubtful word must stay out. Here a word makes the rule say less, so
    a doubtful word belongs in.
  - The ordinal's noun is masculine singular. A lower-case word with another ending
    (`Marks::degree_ends`: "5º negativos", "5º esterni") or with an elided word in front ("5º
    all'ombra") is not that noun.
  - A word that no list knows counts as a noun, or "5º andar" would need a list of all nouns.
  - The Italian articles that prove an ordinal are "il" and its compounds and the elided forms
    ("l'8º"). "lo" and its compounds do not: no masculine ordinal from 1 to 10 takes them. "la" does
    not agree with "º". Plural articles come before degrees ("dai 5º ai 10º").
  - After "0º" an article proves nothing: no ordinal is 0, so it is a range of temperatures ("do 0º ao
    5º").
- French "M", "Md", "Mds" and "k" after a number are said only when a currency follows ("5 M€",
  "3 Mds d'euros"). Alone, "5 M" may be another thing.
  - With the sign in front ("€5 M"), or with another short form of one or two letters glued to a sign
    ("5 MM€"), the whole amount stays as written.
  - "k" is multiplied into the number: "1,5 k€" is "mille cinq cents euros", as "un mille euros" is no
    French. With more than three decimals it stays as written.
- In Italian each end of a range of years is said as that year alone is: "1990-1995" is "1990 a
  1995". The model garbles long joined year words.
- In French "M." after a capitalised word is an initial ("Pierre M. Dupont"), unless the word opens a
  sentence or is in `BEFORE_MONSIEUR` ("Bonjour"). A wrong "monsieur" inside a name is worse than an
  "M." that stays. Titles such as "Docteur" are not in the list: "M." after them is an initial.

Grammar:

- In Russian and Ukrainian, a written-out noun makes the number genitive only when the noun is in
  its genitive form ("с 2 минуты" is not).
- In the Romance languages, a decimal before a masculine noun takes the words of the bare number
  ("uno coma cinco metros").
- Italian compounds of 1 have one form for both genders ("ventuno"). Only 1 itself agrees with its
  noun ("milleuno notti" is right; "Mille e una notte" is a fixed title).
- The Italian article elides before any number whose words start with a vowel, not only before a day
  ("l'otto dicembre", "l'ottanta per cento"): elision depends on the sound.
- After an article that is written elided, a number whose words start with a consonant stays as written
  ("dell'1 maggio"): the article is already there, and "dell'primo" is wrong.
- Minutes after an ordinal hour stay nominative ("до вісімнадцятої тридцять").

## Consequences

- Some numbers that a person could read stay as digits. That is the intended failure.
- German text with no word of the lists keeps its digits ("Rezept: 200 g Mehl, 3 Eier"), and so does
  a number next to a foreign word ("in Москва 3 Tage").
- English that the detector rates German still gets German words when it quotes a word that only
  German writes, or two of the shared ones, and has no listed English word to outweigh them. The
  owner accepted this limit on 2026-12-29.
- After a capitalised French word that is not in `BEFORE_MONSIEUR` "M." stays as written.
- "5º" before a word of temperature that is on no list is said as an ordinal ("5º frio").
- A new rule that cannot decide returns the token as written; it does not guess.

## Code

- `crates/toolcrab_tts/src/prepare/language.rs`: tests `short_sentences_alone`,
  `unsure_latin_falls_back`, `german_shows_itself`, `a_quoted_word_is_left_out`;
  `more_english_than_german`, `shows_german`, `without_quoted_word`.
- `crates/toolcrab_tts/src/prepare/mod.rs`: `evident_in`, `Piece::voice_language`, tests
  `sentences_go_on_only_where_a_join_table_says`,
  `an_unsure_sentence_has_the_voice_of_the_nearest_sure_one`.
- `crates/toolcrab_read_aloud_service/src/read/tests.rs`: test
  `an_unsure_sentence_is_read_in_the_voice_of_the_text_around_it`.
- `crates/toolcrab_tts/src/prepare/split.rs`: `goes_on`.
- `crates/toolcrab_tts/src/prepare/expand/mod.rs`: `number`.
- `crates/toolcrab_tts/src/prepare/expand/romance.rs`: `amount`, `amount_at`, `phone`,
  `in_clause_before`, `doubtful_in_clause_before`, `Phone::cues`, `Phone::doubtful_cues`,
  `Phone::other_numbers`, `ordinal`, `year_range`, `degrees_shown`, `after_zero_degrees`,
  `after_elided_singular`, `Marks::singular`, `Marks::degree_words`, `Marks::degree_ends`.
- `crates/toolcrab_tts/src/prepare/expand/it.rs`: `gendered`, `elided`, `number`.
- `crates/toolcrab_tts/src/prepare/expand/fr.rs`: `monsieur`, `first_name`, `BEFORE_MONSIEUR`,
  `multiple`, `thousands`.
- `crates/toolcrab_tts/src/prepare/expand/slavic.rs`: `say`.
