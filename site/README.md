# Project page

The page at <https://toolcrab.github.io/toolcrab/>: one template, one static page per language.
`.github/workflows/pages.yml` builds it for the latest published release and deploys it.

Build and preview (Python 3, standard library only):

```sh
python3 site/build.py --version 0.1.2 --out site/dist     # --base-url for another host
python3 -m http.server 8000 --bind 127.0.0.1 -d site/dist   # then open http://127.0.0.1:8000/
python3 -m unittest discover -s site                        # the tests, as CI runs them
```

The texts are in `site/i18n/<code>.json`; `en.json` is the source, and every file has exactly
its keys. `{{key}}` in `template.html` is a text (escaped; keys ending in `_html` are inserted
as written), `{{@name}}` a value the build computes. A missing or extra key fails the build.

Add a language: copy `en.json` to `<code>.json`, translate every value, and add
`(code, path)` to `LANGUAGES` in `build.py`. Screenshots: drop `site/assets/screens/mcp.png`
or `dictation.png` in and rebuild; without them the slots stay empty.
