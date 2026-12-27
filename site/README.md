# Project page

The page at <https://toolcrab.github.io/toolcrab/>: one template, one static page per language.
`.github/workflows/pages.yml` builds it for the latest published release and deploys it,
with `--assets` naming that release's files: the page links only files the release has (the
macOS `.dmg`, or the `.zip` of releases up to 0.1.3), and a missing package fails the build.

Build and preview (Python 3, standard library only):

```sh
python3 site/build.py --version 0.1.2 --out site/dist     # --base-url for another host
python3 -m http.server 8000 --bind 127.0.0.1 -d site/dist   # then open http://127.0.0.1:8000/
python3 -m unittest discover -s site                        # the tests, as CI runs them
```

The texts are in `site/i18n/<code>.json`; `en.json` is the source, and every file has exactly
its keys. `{{key}}` in `template.html` is a text (escaped; keys ending in `_html` are inserted
as written), `{{@name}}` a value the build computes. A missing or extra key fails the build.

The support block's bank transfer (IBAN, recipient, tax id, payment purpose and a note) is
built from the environment variables `DONATE_IBAN`, `DONATE_RECIPIENT` and `DONATE_TAX_ID`,
which the workflow takes from repository variables, so the personal details stay out of the
repository. Without all three the block shows only the QR code and the card number; with only
some of them the build fails.

Add a language: copy `en.json` to `<code>.json`, translate every value, and add
`(code, path)` to `LANGUAGES` in `build.py`. Screenshots: drop `site/assets/screens/mcp.png`
or `dictation.png` in and rebuild; without them the slots stay empty.

The page stays within the budgets `test_build.py` checks: HTML ≤ 80 KB, JS ≤ 25 KB, images
≤ 60 KB, font ≤ 40 KB, no external requests; the build drops the template's indentation
(`<pre>` keeps its own). The product demos (island, mixer, dictation,
the buttons at a selection, Agents tab) are CSS and inline SVG and move only without `prefers-reduced-motion`; their words
come from the `ui.*`, `mix.*`, `dict.*`, `sel.*` and `ag.*` keys. The spoken command must be the first
phrase of that command in `crates/toolcrab_dictation_service/src/phrases.tsv`, and the Agents
tab's button and label names are the app's own words in `crates/toolcrab_ui/locales/<code>.yml`.
Headings use Onest (SIL OFL 1.1,
`assets/fonts/`), one weight-680 instance subset to Latin and Cyrillic with fontTools:
`fonttools varLib.instancer "Onest[wght].ttf" wght=680`, then `pyftsubset` with
`--unicodes=U+20-7E,U+A0-17F,U+400-45F,U+490-491,U+2013-201E,U+2026,U+2039-203A,U+2192,U+2212
--layout-features=kern,liga,calt,case,locl --flavor=woff2 --no-hinting --desubroutinize`.
