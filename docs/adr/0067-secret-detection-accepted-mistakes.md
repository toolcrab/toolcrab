# 0067. Accepted mistakes of the secret detector

- Status: Accepted
- Date: 2026-12-28

## Context

The detector guesses from the text alone, so it has false positives and misses. The tests hold the
ones we know, so a change of the rules shows when it moves one. The rules are in
[Rules of the secret detector](0068-secret-detection-rules.md).

## Decision

We accept these false positives, which are hidden although they are no secrets:

- A long kebab name after `sk-`, such as `sk-this-is-a-long-kebab-name`: any 20 word characters
  count as a key. This also holds inside a link.
- Dense code without spaces, such as `foo(bar1,baz2)`: it mixes every class and holds no dictionary
  word.
- A name of up to 12 characters with three technical parts, such as `src/v2/db.rs`. It is judged
  whole. From 13 characters on a text is cut at its joiners, and `src/v2/db2.rs` passes.
- Chinese, Japanese or Korean words mixed with letters, digits and symbols: zxcvbn knows no such
  words, so the mix reads as random.
- A placeholder with a colon, such as `${env:DB_PASSWORD}`: the colon starts a default or a scheme, so it is
  no plain name.

We accept these misses:

- Passwords made by people, such as `Summer2024!`: zxcvbn finds them easy to guess, or they mix too
  few classes. `Пароль2024!` is missed because zxcvbn sees the year.
- A recovery code without its dashes: it mixes two classes in fewer than 16 characters.
- A webhook link with a secret path: it is no known token shape.
- A password in a link with an unencoded `/` or `#`: that ends the user part before the `@`.
- `password= hunter=2`: after an empty value, `hunter=2` is by its shape as good a pair as
  `port=5432`. Hiding every such line is worse.

## Consequences

- The user sometimes has to keep a hidden entry by hand, and a weak password stays in the history.
- A test here that fails after a change is not always a bug: when the detector got better, move the
  example and update this list.

## Code

- `toolcrab_secret/src/tests.rs`: `sk_api_keys_need_a_tail_of_20`, `recovery_codes_are_likely`,
  `human_and_weak_passwords_are_no`, `unicode_text`, `accepted_false_positives`,
  `link_accepted_false_positives_and_misses`,
  `a_placeholder_inside_a_one_line_mapping_stays_a_placeholder`,
  `a_text_of_13_characters_is_cut_at_its_joiners`,
  `a_password_that_looks_like_a_pair_after_an_empty_value_is_missed`.
