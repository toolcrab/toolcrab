#!/usr/bin/env python3
"""Writes <lang>.txt here from the Unicode CLDR spellout rules (common/rbnf/<lang>.xml) of one
release tag: only the cardinal, numbering and year rule sets and the private sets they reference,
one rule per line as in CLDR. Special rules (-x, x.x, Inf, ...) are dropped, as only whole
non-negative numbers are spelled; soft hyphens (U+00AD) are removed, as they are never spoken.
The rules of FIXES replace CLDR's; one that CLDR no longer has stops the script.
Also copies the CLDR licence to LICENSE-UNICODE.txt. Python 3 standard library only.

    python3 crates/toolcrab_tts/data/rbnf/convert.py release-49
"""

import pathlib
import re
import sys
import urllib.request

LANGUAGES = ["es", "fr", "it", "pt", "pt_PT", "tr", "ja"]
# CLDR says "um mil milhões" for 10^9; Portuguese says "mil milhões", as it says "mil" for 1000.
FIXES = {
    "pt_PT": {
        f"1000000000: {many} mil milhões[>%%spellout-cardinal-{gender}-with-e>];": [
            f"1000000000: mil milhões[>%%spellout-cardinal-{gender}-with-e>];",
            f"2000000000: {many} mil milhões[>%%spellout-cardinal-{gender}-with-e>];",
        ]
        for gender, many in [("masculine", "<<"), ("feminine", "<%spellout-cardinal-masculine<")]
    },
}
PUBLIC = {
    "spellout-numbering",
    "spellout-numbering-year",
    "spellout-cardinal",
    "spellout-cardinal-masculine",
    "spellout-cardinal-feminine",
}
SPECIAL = re.compile(r"^(-x|x\.x|x,x|0\.x|x\.0|Inf|NaN):")
RAW = "https://raw.githubusercontent.com/unicode-org/cldr/{tag}/{path}"


def fetch(tag, path):
    url = RAW.format(tag=tag, path=path)
    with urllib.request.urlopen(url, timeout=30) as response:
        return url, response.read().decode("utf-8")


def rule_sets(xml):
    """The SpelloutRules rule sets: name (with its % marks) -> rule lines, in file order."""
    found = re.search(r'type="SpelloutRules">\s*<rbnfRules><!\[CDATA\[(.*?)\]\]>', xml, re.S)
    if not found:
        sys.exit("no SpelloutRules block")
    sets, current = {}, None
    for line in found.group(1).strip().splitlines():
        line = line.strip()
        if line.startswith("%") and line.endswith(":"):
            current = line[:-1]
            sets[current] = []
        elif line:
            sets[current].append(line)
    return sets


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    tag = sys.argv[1]
    here = pathlib.Path(__file__).resolve().parent
    for lang in LANGUAGES:
        url, xml = fetch(tag, f"common/rbnf/{lang}.xml")
        sets = rule_sets(xml)
        for old, new in FIXES.get(lang, {}).items():
            name = next((name for name in sets if old in sets[name]), None)
            if name is None:
                sys.exit(f"{lang}: CLDR no longer has the rule {old}")
            at = sets[name].index(old)
            sets[name][at : at + 1] = new
        wanted = [name for name in sets if name.lstrip("%") in PUBLIC and not name.startswith("%%")]
        keep, todo = set(), list(wanted)
        while todo:
            name = todo.pop()
            if name in keep:
                continue
            if name not in sets:
                sys.exit(f"{lang}: {name} is referenced but not defined")
            keep.add(name)
            for line in sets[name]:
                if not SPECIAL.match(line):
                    todo.extend(re.findall(r"(%%?[\w-]+)", line))
        out = [
            f"# Unicode CLDR {tag}, SpelloutRules of {url}",
            "# Written by convert.py; licence Unicode-3.0, see LICENSE-UNICODE.txt.",
        ]
        if lang in FIXES:
            out.append("# Not all as in CLDR: see FIXES in convert.py.")
        for name in sets:
            if name in keep:
                out.append(f"{name}:")
                out += [l.replace("\u00ad", "") for l in sets[name] if not SPECIAL.match(l)]
        (here / f"{lang}.txt").write_text("\n".join(out) + "\n", encoding="utf-8")
    _, licence = fetch(tag, "LICENSE")
    (here / "LICENSE-UNICODE.txt").write_text(licence, encoding="utf-8")


if __name__ == "__main__":
    main()
