#!/usr/bin/env python3
"""Builds the Toolcrab project page: one static HTML page per language.

Usage: python3 site/build.py --version 0.1.2 --out site/dist [--assets FILE] [--base-url URL]

--assets names a file with the release's file names, one per line (pages.yml writes it from
the release): a package with several formats links the first one the release has, and a
package the release lacks stops the build. Without it the page links each first format.

Inputs: site/template.html, site/i18n/<code>.json (en.json is the source; every file has the
same keys), site/assets/ (copied as is), site/shader.js. In the template `{{key}}` is a text
of the language file (HTML-escaped; keys ending in `_html` are inserted as written) and
`{{@name}}` a value the build computes. A text may hold `{version}`; `ui.percent` holds
`{value}`. Any key that is missing,
extra or left unfilled stops the build with exit code 1.

The bank transfer block comes from the environment variables DONATE_IBAN, DONATE_RECIPIENT and
DONATE_TAX_ID: all three or none (a partial set fails the build).
"""

import argparse
import html
import json
import os
import re
import shutil
import struct
import sys
from pathlib import Path

SITE = Path(__file__).resolve().parent
REPO_URL = "https://github.com/toolcrab/toolcrab"
DONATE_URL = "https://send.monobank.ua/jar/5dT98qVKc"
DONATE_CARD = "4874 1000 3596 0924"
DONATE_PURPOSE = "Поповнення рахунку банки"
# Personal bank details come from the build environment, not the repository.
BANK_ENV = {"iban": "DONATE_IBAN", "recipient": "DONATE_RECIPIENT", "tax_id": "DONATE_TAX_ID"}
# Texts of the bank transfer block, which only a build with all of BANK_ENV shows.
BANK_ROW_KEYS = ["support.iban", "support.recipient", "support.tax_id", "support.purpose"]
BANK_TEXT_KEYS = [*BANK_ROW_KEYS, "support.note"]
DEFAULT_BASE_URL = "https://toolcrab.github.io/toolcrab/"

# (code = file name, hreflang and <html lang>; path under the site root, "" for the root page)
LANGUAGES = [
    ("en", ""),
    ("uk", "uk/"),
    ("ru", "ru/"),
    ("de", "de/"),
    ("es-ES", "es/"),
    ("es-419", "es-419/"),
    ("fr-FR", "fr/"),
    ("fr-CA", "fr-ca/"),
    ("it", "it/"),
    ("ja", "ja/"),
    ("pt-BR", "pt-br/"),
    ("tr", "tr/"),
]

# (id, [(file name pattern, text key of its label)] best first); the ids are what the template
# and the page script use. Releases up to 0.1.3 have the macOS zip only.
PACKAGES = [
    ("mac-arm64", [("Toolcrab-{v}-macos-arm64.dmg", "down.dmg"), ("Toolcrab-{v}-macos-arm64.zip", "down.zip")]),
    ("win-x64", [("Toolcrab-{v}-windows-x64-setup.exe", "down.installer")]),
    ("win-arm64", [("Toolcrab-{v}-windows-arm64-setup.exe", "down.installer")]),
    ("deb-amd64", [("Toolcrab-{v}-linux-amd64.deb", "down.deb")]),
    ("deb-arm64", [("Toolcrab-{v}-linux-arm64.deb", "down.deb")]),
    ("appimage-x86_64", [("Toolcrab-{v}-linux-x86_64.AppImage", "down.appimage")]),
    ("appimage-aarch64", [("Toolcrab-{v}-linux-aarch64.AppImage", "down.appimage")]),
]

# Screenshot slots: a figure appears only when site/assets/screens/<slot>.png exists.
SLOTS = ["mcp", "dictation"]

TEXT_PLACEHOLDERS = {"version", "value"}
VERSION_RE = re.compile(r"^\d+\.\d+\.\d+(-[0-9A-Za-z.]+)?$")
TEMPLATE_KEY_RE = re.compile(r"\{\{\s*(@?[\w.\-]+)\s*\}\}")
TEXT_PLACEHOLDER_RE = re.compile(r"\{(\w+)\}")


class BuildError(Exception):
    pass


def load_language(code):
    path = SITE / "i18n" / f"{code}.json"
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except FileNotFoundError:
        raise BuildError(f"{path}: missing language file")
    except json.JSONDecodeError as error:
        raise BuildError(f"{path}: invalid JSON: {error}")
    if not isinstance(data, dict) or not all(isinstance(v, str) for v in data.values()):
        raise BuildError(f"{path}: must be one object of key → text")
    return data


def check_keys(texts):
    """Every language has exactly the keys of English and only known `{placeholders}`."""
    source = set(texts["en"])
    problems = []
    for code, data in texts.items():
        missing = sorted(source - set(data))
        extra = sorted(set(data) - source)
        if missing:
            problems.append(f"{code}.json misses keys: {', '.join(missing)}")
        if extra:
            problems.append(f"{code}.json has extra keys: {', '.join(extra)}")
        for key, value in data.items():
            unknown = set(TEXT_PLACEHOLDER_RE.findall(value)) - TEXT_PLACEHOLDERS
            if unknown:
                problems.append(f"{code}.json {key}: unknown placeholder {{{', '.join(sorted(unknown))}}}")
    if problems:
        raise BuildError("\n".join(problems))


def choose_packages(version, assets):
    """{id: (file name, label key)}: per package its first format in `assets` (None: any)."""
    chosen, missing = {}, []
    for package_id, formats in PACKAGES:
        names = [(pattern.format(v=version), label) for pattern, label in formats]
        present = [item for item in names if assets is None or item[0] in assets]
        if present:
            chosen[package_id] = present[0]
        else:
            missing.append(" or ".join(name for name, _ in names))
    if assets is not None and "SHA256SUMS" not in assets:
        missing.append("SHA256SUMS")
    if missing:
        raise BuildError(f"the release {version} has no {', '.join(missing)}")
    return chosen


def png_size(path):
    head = path.read_bytes()[:24]
    if head[:8] != b"\x89PNG\r\n\x1a\n":
        raise BuildError(f"{path}: not a PNG")
    return struct.unpack(">II", head[16:24])


def bank_from_env(env):
    """The bank transfer values from `env`, or None when none is set; a partial set fails."""
    values = {name: env.get(var, "").strip() for name, var in BANK_ENV.items()}
    missing = [BANK_ENV[name] for name, value in values.items() if not value]
    if len(missing) == len(values):
        return None
    if missing:
        raise BuildError(f"bank transfer details are half set, missing: {', '.join(missing)}")
    return values


def bank_html(bank, data):
    """The bank transfer rows and the note of the support block, empty without `bank`."""
    if not bank:
        return "", ""
    esc = html.escape
    values = [
        f"<code>{esc(bank['iban'])}</code>",
        esc(bank["recipient"]),
        f"<code>{esc(bank['tax_id'])}</code>",
        esc(DONATE_PURPOSE),
    ]
    rows_html = "\n        ".join(f"<dt>{esc(data[key])}</dt><dd>{value}</dd>" for key, value in zip(BANK_ROW_KEYS, values))
    return rows_html, f'<p class="note">{esc(data["support.note"])}</p>'


def slot_html(slot, prefix, texts):
    path = SITE / "assets" / "screens" / f"{slot}.png"
    if not path.exists():
        return ""
    width, height = png_size(path)
    alt = html.escape(texts[f"shot.{slot}_alt"])
    return (
        f'<figure class="shot"><img src="{prefix}assets/screens/{slot}.png" '
        f'width="{width}" height="{height}" alt="{alt}" loading="lazy" decoding="async"></figure>'
    )


# Spoken words of the dictation demo: (key, first word's start, latest end) in seconds of its loop.
DEMO_WORDS = [("dict.raw1", 0.3, 1.9), ("dict.raw2", 4.3, 5.6), ("sel.text", 0.4, 2.0), ("sel.result", 4.4, 6.0)]
# Values the island, mixer and Agents demos show.
DEMO_PERCENTS = [100, 70, 61, 60, 41, 35, 23]


def without_indent(page):
    """`page` without the template's indentation; a line break stays, and `<pre>` keeps its spaces."""
    parts = re.split(r"(<pre>.*?</pre>)", page, flags=re.S)
    return "".join(part if part.startswith("<pre>") else re.sub(r"\n[ ]+", "\n", part) for part in parts)


def demo_words(text, start, end):
    """`text` as one span per word, each with the moment (`--d`) the demo shows it."""
    words = text.split()
    step = min(0.3, (end - start) / max(len(words), 1))
    return " ".join(
        f'<span style="--d:{start + i * step:.2f}s">{html.escape(word)}</span>' for i, word in enumerate(words)
    )


def render(template, code, path, texts, version, base_url, packages, bank=None):
    data = texts[code]
    prefix = "../" * path.count("/")
    download = f"{REPO_URL}/releases/download/v{version}/"
    values = {
        "@lang": code,
        "@dir": data["lang.dir"],
        "@prefix": prefix,
        "@home": prefix or "./",
        "@version": version,
        "@canonical": base_url + path,
        "@og_image": base_url + "assets/icon-256.png",
        "@repo": REPO_URL,
        "@donate": DONATE_URL,
        "@card": DONATE_CARD,
        "@releases": f"{REPO_URL}/releases",
        "@sha256sums": download + "SHA256SUMS",
        "@hreflang": "\n".join(
            [f'<link rel="alternate" hreflang="{c}" href="{base_url + p}">' for c, p in LANGUAGES]
            + [f'<link rel="alternate" hreflang="x-default" href="{base_url}">']
        ),
        "@langlist": "\n".join(
            f'<li><a href="{(prefix + p) or "./"}" hreflang="{c}" lang="{c}"'
            + (' aria-current="page"' if c == code else "")
            + f">{html.escape(texts[c]['lang.name'])}</a></li>"
            for c, p in LANGUAGES
        ),
        # Read by the page script: the other languages' hint lines, by code.
        "@langs_json": json.dumps(
            {c: [prefix + p or "./", texts[c]["lang.hint"], texts[c]["lang.hint_close"]] for c, p in LANGUAGES if c != code},
            ensure_ascii=False,
        ).replace("</", "<\\/"),
    }
    for package_id, (name, label) in packages.items():
        values[f"@url.{package_id}"] = download + name
        values[f"@file.{package_id}"] = name
        values[f"@label.{package_id}"] = html.escape(data[label])
    for key, start, end in DEMO_WORDS:
        values[f"@w.{key.split('.')[1]}"] = demo_words(data[key], start, end)
    for value in DEMO_PERCENTS:
        values[f"@pct.{value}"] = html.escape(data["ui.percent"].replace("{value}", str(value)))
    # Japanese headings keep the system font, so their page does not fetch the Latin/Cyrillic one.
    values["@font_preload"] = "" if code == "ja" else (
        f'<link rel="preload" href="{prefix}assets/fonts/onest-display.woff2" as="font" type="font/woff2" crossorigin>'
    )
    values["@bank_rows"], values["@bank_note"] = bank_html(bank, data)
    for slot in SLOTS:
        values[f"@slot.{slot}"] = slot_html(slot, prefix, data)

    def fill_text(key):
        if key not in data:
            raise BuildError(f"template: unknown key {{{{{key}}}}}")
        text = data[key].replace("{version}", version)
        return text if key.endswith("_html") else html.escape(text, quote=True)

    def substitute(match):
        key = match.group(1)
        if key.startswith("@"):
            if key not in values:
                raise BuildError(f"template: unknown value {{{{{key}}}}}")
            return values[key]
        return fill_text(key)

    page = without_indent(TEMPLATE_KEY_RE.sub(substitute, template))
    left = re.findall(r"\{\{[^}]*\}\}|\{version\}", page)
    if left:
        raise BuildError(f"{code}: unfilled placeholders: {', '.join(sorted(set(left)))}")
    return page


def build(version, out, base_url, assets=None, bank=None):
    """`assets`: the release's file names, or None to link each package's first format.
    `bank`: the values of BANK_ENV by name, or None to leave the bank transfer out."""
    if not VERSION_RE.match(version):
        raise BuildError(f"--version {version!r}: expected a version such as 0.1.2 (no leading v)")
    packages = choose_packages(version, assets)
    if not base_url.endswith("/"):
        base_url += "/"
    texts = {code: load_language(code) for code, _ in LANGUAGES}
    check_keys(texts)
    template = (SITE / "template.html").read_text(encoding="utf-8")
    pages = {code: render(template, code, path, texts, version, base_url, packages, bank) for code, path in LANGUAGES}

    if out.exists():
        if any(out.iterdir()) and not (out / "index.html").exists():
            raise BuildError(f"{out}: not empty and not an earlier build; choose another --out")
        shutil.rmtree(out)
    (out / "assets").mkdir(parents=True)
    for item in (SITE / "assets").iterdir():
        if item.is_dir():
            shutil.copytree(item, out / "assets" / item.name)
        else:
            shutil.copy2(item, out / "assets" / item.name)
    shutil.copy2(SITE / "shader.js", out / "assets" / "shader.js")
    for code, path in LANGUAGES:
        target = out / path / "index.html"
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(pages[code], encoding="utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(description="Build the Toolcrab project page.")
    parser.add_argument("--version", required=True, help="release version without the v, e.g. 0.1.2")
    parser.add_argument("--out", required=True, type=Path, help="output directory")
    parser.add_argument("--base-url", default=DEFAULT_BASE_URL, help="public URL of the site root")
    parser.add_argument("--assets", type=Path, help="file with the release's file names, one per line")
    args = parser.parse_args(argv)
    try:
        assets = None
        if args.assets:
            try:
                lines = args.assets.read_text(encoding="utf-8").splitlines()
            except OSError as error:
                raise BuildError(f"--assets: {error}")
            assets = {line.strip() for line in lines if line.strip()}
        build(args.version, args.out, args.base_url, assets, bank_from_env(os.environ))
    except BuildError as error:
        print(f"site build failed:\n{error}", file=sys.stderr)
        return 1
    print(f"built {len(LANGUAGES)} pages for {args.version} in {args.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
