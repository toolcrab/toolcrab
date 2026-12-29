# 0122. A learned name must be close to the heard words in rough Latin

- Status: Accepted
- Date: 2026-12-29

## Context

When a text action corrects a name, Toolcrab can learn the pair of heard and written words as a
replacement. Not every change is a corrected name. A word that was swapped for another one must not
become a rule. A name that was heard right sounds like the written one, also across scripts: "гитхаб"
and "GitHub".

## Decision

`learned_names` compares both sides in rough Latin (`latin_fold`) and refuses a pair whose edit
distance is over `MAX_NAME_DISTANCE`, half of the longer side.

- Accents go by Unicode decomposition (NFD), not by a list of letters.
- A short table (`ascii_of_latin`) spells the Latin letters that do not decompose, such as `ß`, `æ`,
  `ł` and `ø`. Another table spells the letters of the Russian, Ukrainian and Belarusian alphabets.
- Any other Latin or Cyrillic letter stays itself. It then counts as different from every ASCII
  letter, so the check errs towards not teaching.
- A pair with a letter of a third script is taught at any distance: there is no rough Latin to
  compare it with. The owner accepted this limit on 2026-12-29.

## Options considered

- **A list of accented letters.** Letters that the list lacks switched the check off for the whole
  pair, and a wrong pair was taught.

## Consequences

- `é` equals `e`. Names in every Cyrillic alphabet are checked, those outside the table more
  strictly.
- The accent fold of the launcher's search has other rules on purpose (it keeps `й` and `ї`). The two
  are not one function.

## Code

- `crates/toolcrab_dictation_service/src/replacements.rs`: `latin_fold`, `ascii_of_latin`,
  `MAX_NAME_DISTANCE`, `learned_names`.
