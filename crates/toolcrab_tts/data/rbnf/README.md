# Spellout rules from Unicode CLDR

`<lang>.txt` holds the rules that `src/prepare/expand/rbnf.rs` reads to write whole numbers as
words for es, fr, it, pt, pt_PT, tr and ja: the `spellout-numbering`, `spellout-numbering-year` and
`spellout-cardinal[-masculine|-feminine]` rule sets of CLDR `common/rbnf/<lang>.xml` and the
private rule sets they use, one rule per line as in CLDR. Special rules (`-x`, `x.x`, `Inf`, …)
are left out and soft hyphens removed.

One rule of `pt_PT` is not CLDR's: CLDR says "um mil milhões" for 10^9, and `FIXES` in `convert.py`
makes it "mil milhões", as in Portuguese and as CLDR itself does for 1000 ("mil") and for Spanish
("mil millones"). CLDR's "um mil biliões" for 10^15 stays: a text's number has at most 12 digits.

- Source: <https://github.com/unicode-org/cldr>, tag `release-49`, files
  `https://raw.githubusercontent.com/unicode-org/cldr/release-49/common/rbnf/{es,fr,it,pt,pt_PT,tr,ja}.xml`.
- Licence: Unicode-3.0, text in `LICENSE-UNICODE.txt` (the `LICENSE` file of that tag).

## Update

```sh
python3 crates/toolcrab_tts/data/rbnf/convert.py release-NN   # Python 3, standard library only
cargo test -p toolcrab_tts rbnf
```

The script downloads the files of that tag anonymously and rewrites the `.txt` files and the
licence. The tests then check that every shipped rule parses with no construct the interpreter
lacks and pin the words of sample numbers; a changed word fails there, not in the app. Update the
tag here and in `ARCHITECTURE.md` §8. Then compare the output with ICU again on the edge numbers
(every base value × k ± 1; the macOS system ICU through Python `ctypes` was used) and update the
tables in the tests: the words are claimed to equal ICU's only for rule text compared this way.
