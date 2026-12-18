"""Tests of the project page build: python3 -m unittest site/test_build.py"""

import json
import re
import shutil
import sys
import tempfile
import unittest
from unittest import mock
from html.parser import HTMLParser
from pathlib import Path

SITE = Path(__file__).resolve().parent
PHRASES = SITE.parent / "crates" / "toolcrab_dictation" / "src" / "service" / "phrases.tsv"
sys.path.insert(0, str(SITE))
import build  # noqa: E402

VERSION = "0.1.2"
BASE = "https://toolcrab.github.io/toolcrab/"
PAGE_BUDGET = 80 * 1024
DOWNLOAD = f"https://github.com/toolcrab/toolcrab/releases/download/v{VERSION}/"
PACKAGE_FILES = {
    f"Toolcrab-{VERSION}-macos-arm64.dmg",
    f"Toolcrab-{VERSION}-windows-x64-setup.exe",
    f"Toolcrab-{VERSION}-windows-arm64-setup.exe",
    f"Toolcrab-{VERSION}-linux-amd64.deb",
    f"Toolcrab-{VERSION}-linux-arm64.deb",
    f"Toolcrab-{VERSION}-linux-x86_64.AppImage",
    f"Toolcrab-{VERSION}-linux-aarch64.AppImage",
}
AGENT_DEMO_KEYS = [
    "ag.tab_dict", "ag.tab", "ag.connect", "ag.chatgpt", "ag.show_more", "ag.connected", "ag.five",
    "ag.week", "ag.reset5", "ag.resetw", "ag.session", "ag.call", "ag.try", "ag.try_ex", "ag.demo_alt",
    "ag.sample_note",
]


class Page(HTMLParser):
    """The parts of a built page the tests look at."""

    def __init__(self, text):
        super().__init__()
        self.html_attrs = {}
        self.links = []  # (tag, attrs) of every element with href or src
        self.alternates = {}
        self.canonical = None
        self.h1 = 0
        self.landmarks = set()
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if tag == "html":
            self.html_attrs = attrs
        if tag == "h1":
            self.h1 += 1
        if tag in ("header", "main", "footer", "nav"):
            self.landmarks.add(tag)
        if tag == "link" and attrs.get("rel") == "alternate":
            self.alternates[attrs["hreflang"]] = attrs["href"]
        if tag == "link" and attrs.get("rel") == "canonical":
            self.canonical = attrs["href"]
        for name in ("href", "src", "data-src"):
            if name in attrs:
                self.links.append((tag, attrs, attrs[name]))


class BuiltSite(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = Path(tempfile.mkdtemp())
        cls.out = cls.tmp / "dist"
        build.build(VERSION, cls.out, BASE)
        cls.pages = {
            code: (cls.out / path / "index.html").read_text(encoding="utf-8")
            for code, path in build.LANGUAGES
        }

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp)

    def test_every_language_has_a_page(self):
        self.assertEqual(len(build.LANGUAGES), 12)
        self.assertEqual(len({path for _, path in build.LANGUAGES}), 12)
        for code, path in build.LANGUAGES:
            self.assertTrue((self.out / path / "index.html").is_file(), code)

    def test_lang_and_dir_match_the_language(self):
        for code, text in self.pages.items():
            page = Page(text)
            self.assertEqual(page.html_attrs.get("lang"), code)
            self.assertIn(page.html_attrs.get("dir"), ("ltr", "rtl"))

    def test_one_h1_and_the_landmarks(self):
        for code, text in self.pages.items():
            page = Page(text)
            self.assertEqual(page.h1, 1, code)
            self.assertEqual(page.landmarks, {"header", "main", "footer", "nav"}, code)

    def test_exactly_the_seven_packages_of_the_version(self):
        for code, text in self.pages.items():
            urls = {href for _, _, href in Page(text).links if href.startswith(DOWNLOAD)}
            packages = {url[len(DOWNLOAD):] for url in urls} - {"SHA256SUMS"}
            self.assertEqual(packages, PACKAGE_FILES, code)
            self.assertIn(DOWNLOAD + "SHA256SUMS", urls, code)
            # Each package is linked once, from its row in the list.
            for name in PACKAGE_FILES:
                self.assertEqual(text.count(f'href="{DOWNLOAD}{name}"'), 1, f"{code} {name}")
            self.assertNotIn("/download/v0.0.0", text)

    def test_hreflang_set_is_complete_and_consistent(self):
        expected = {code: BASE + path for code, path in build.LANGUAGES}
        expected["x-default"] = BASE
        for code, path in build.LANGUAGES:
            page = Page(self.pages[code])
            self.assertEqual(page.alternates, expected, code)
            self.assertEqual(page.canonical, BASE + path, code)
            self.assertEqual(page.alternates[code], page.canonical, code)

    def test_internal_links_are_relative_and_resolve(self):
        for code, path in build.LANGUAGES:
            page_dir = self.out / path
            for tag, attrs, href in Page(self.pages[code]).links:
                if tag == "link" and attrs.get("rel") in ("canonical", "alternate"):
                    continue
                if re.match(r"^(https?:|mailto:)", href):
                    self.assertNotIn("toolcrab.github.io", href, f"{code}: absolute internal link {href}")
                    continue
                self.assertFalse(href.startswith("/"), f"{code}: root-relative link {href}")
                if href.startswith("#"):
                    self.assertIn(f'id="{href[1:]}"', self.pages[code], f"{code}: no target for {href}")
                    continue
                target = (page_dir / href).resolve()
                if target.is_dir():
                    target = target / "index.html"
                self.assertTrue(target.is_file(), f"{code}: {href} does not resolve")

    def test_language_list_links_every_page_and_marks_this_one(self):
        for code, text in self.pages.items():
            items = re.findall(r'<li><a href="([^"]+)" hreflang="([^"]+)"[^>]*?( aria-current="page")?>', text)
            self.assertEqual([lang for _, lang, _ in items], [c for c, _ in build.LANGUAGES], code)
            self.assertEqual([lang for _, lang, cur in items if cur], [code], code)

    def test_language_hints_name_the_other_languages(self):
        for code, text in self.pages.items():
            data = json.loads(re.search(r'<script type="application/json" id="langs">(.*?)</script>', text).group(1))
            self.assertEqual(set(data), {c for c, _ in build.LANGUAGES} - {code}, code)

    def test_no_placeholder_left_and_the_version_is_filled_in(self):
        for code, text in self.pages.items():
            left = re.findall(r"\{\{[^}]*\}\}|\{version\}", text)
            self.assertEqual(left, [], code)
            self.assertIn(VERSION, text, code)

    def test_no_external_requests_before_the_shader(self):
        for code, text in self.pages.items():
            for tag, attrs, src in Page(text).links:
                if tag in ("script", "img", "iframe") or (tag == "link" and attrs.get("rel") in ("stylesheet", "preload", "icon")):
                    self.assertNotRegex(src, r"^(https?:)?//", f"{code}: external {tag} {src}")

    def test_the_donation_link_and_card_are_on_every_page_without_bank_details(self):
        self.assertTrue((self.out / "assets" / "donate-qr.svg").is_file())
        for code, path in build.LANGUAGES:
            text = self.pages[code]
            texts = build.load_language(code)
            self.assertEqual(text.count(f'href="{build.DONATE_URL}"'), 1, code)
            self.assertIn('<details class="support">', text, code)
            self.assertIn(build.DONATE_CARD, text, code)
            for key in build.BANK_TEXT_KEYS:
                self.assertNotIn(build.html.escape(texts[key], quote=True), text, f"{code}: {key}")
            self.assertNotIn(build.DONATE_PURPOSE, text, code)
            qr = [src for tag, attrs, src in Page(text).links if tag == "img" and src.endswith("donate-qr.svg")]
            self.assertEqual(len(qr), 1, code)
            self.assertTrue((self.out / path / qr[0]).resolve().is_file(), f"{code}: {qr[0]}")

    def test_weight_budget(self):
        assets = self.out / "assets"
        fonts = sum(f.stat().st_size for f in (assets / "fonts").glob("*.woff2"))
        self.assertLessEqual(fonts, 40 * 1024, "fonts")
        for code, path in build.LANGUAGES:
            text = self.pages[code]
            self.assertLessEqual(len(text.encode("utf-8")), PAGE_BUDGET, code)
            inline = sum(len(s.encode("utf-8")) for s in re.findall(r"<script>(.*?)</script>", text, re.S))
            self.assertLessEqual(inline + (assets / "shader.js").stat().st_size, 25 * 1024, code)
            # Images the page itself loads (the og image and the touch icon are fetched by others).
            images = {src for tag, attrs, src in Page(text).links if tag == "img" or attrs.get("rel") == "icon"}
            size = sum((self.out / path / src).resolve().stat().st_size for src in images)
            self.assertLessEqual(size, 60 * 1024, code)

    def test_dictation_comes_before_selection_before_mcp(self):
        for code, text in self.pages.items():
            dictation, selection, mcp = (text.index(f'id="{block}"') for block in ("dictation", "selection", "mcp"))
            self.assertLess(dictation, selection, code)
            self.assertLess(selection, mcp, code)
            self.assertIn('<span class="n">01</span>', text[dictation:selection], code)
            self.assertIn('<span class="n">02</span>', text[selection:mcp], code)
            self.assertIn('<span class="n">03</span>', text[mcp:], code)
            nav = re.search(r"<nav.*?</nav>", text, re.S).group(0)
            links = [nav.index(f'href="#{block}"') for block in ("dictation", "selection", "mcp")]
            self.assertEqual(links, sorted(links), code)

    def test_voice_command_examples_are_real_built_in_phrases(self):
        first = {}
        for line in PHRASES.read_text(encoding="utf-8").splitlines():
            if line.strip() and not line.startswith("#"):
                lang, command, phrase = line.split("\t")
                first.setdefault((lang, command), phrase)
        self.assertGreaterEqual(len({lang for lang, _ in first}), 44)
        for code, _ in build.LANGUAGES:
            texts = json.loads((SITE / "i18n" / f"{code}.json").read_text(encoding="utf-8"))
            lang = code.split("-")[0]
            for key, command in (("dict.cmd_new_line", "new_line"), ("dict.cmd_stop", "stop")):
                self.assertEqual(texts[key], first[(lang, command)], f"{code} {key}")
                self.assertIn(texts[key], texts["dict.p1"], f"{code} dict.p1 names {key}")
            self.assertIn(texts["dict.cmd_new_line"], texts["dict.demo_alt"], code)
            self.assertIn(f"<mark>{texts['dict.cmd_new_line']}</mark>".replace("'", "&#x27;"), self.pages[code], code)
            for wrong in ("Ukrainian and Russian", "украинском и русском", "українською та російською"):
                self.assertNotIn(wrong, texts["dict.p1"], code)

    def test_demo_words_are_the_spoken_text(self):
        span = r'<span style="--d:([\d.]+)s">([^<]*)</span>'
        for code, text in self.pages.items():
            texts = json.loads((SITE / "i18n" / f"{code}.json").read_text(encoding="utf-8"))
            words = re.findall(span, text[text.index('id="dictation"'):text.index('id="selection"')])
            spoken = texts["dict.raw1"].split() + texts["dict.raw2"].split()
            self.assertEqual([w for _, w in words], [build.html.escape(w) for w in spoken], code)
            delays = [float(d) for d, _ in words]
            self.assertEqual(delays, sorted(delays), f"{code}: words appear in order")
            self.assertLessEqual(delays[-1], 5.6, f"{code}: the last word comes before the stop")
            selected = re.findall(span, text[text.index('id="selection"'):text.index('id="mcp"')])
            sentence, result = texts["sel.text"].split(), texts["sel.result"].split()
            self.assertEqual([w for _, w in selected], [build.html.escape(w) for w in sentence + result], code)
            delays = [float(d) for d, _ in selected]
            self.assertEqual(delays, sorted(delays), f"{code}: the selection, then the translation")
            self.assertLessEqual(delays[len(sentence) - 1], 2.0, f"{code}: selected before the buttons show")
            self.assertGreaterEqual(delays[len(sentence)], 4.3, f"{code}: translated once the window is open")
            self.assertEqual(len(re.findall(span, text)), len(words) + len(selected), f"{code}: no word span elsewhere")

    def test_language_files_share_one_key_set_without_the_retired_keys(self):
        keys = {code: set(build.load_language(code)) for code, _ in build.LANGUAGES}
        for code, found in keys.items():
            self.assertEqual(found, keys["en"], code)
            self.assertFalse(found & {"down.mac_open", "down.unsigned", "down.unsigned_title", "ui.timer", "ag.intro"}, code)
            self.assertLessEqual({"down.win_note_title", "down.win_note", "down.win_open", "down.mac_signed", "down.mac_brew"}, found, code)
            self.assertLessEqual(set(AGENT_DEMO_KEYS) | {"mcp.g5_html"}, found, code)

    def test_every_text_is_used(self):
        template = (SITE / "template.html").read_text(encoding="utf-8")
        used = {key for key in build.TEMPLATE_KEY_RE.findall(template) if not key.startswith("@")}
        used |= {f"shot.{slot}_alt" for slot in build.SLOTS}
        used |= set(build.BANK_TEXT_KEYS)
        used |= {key for key, _, _ in build.DEMO_WORDS}
        used |= {key for _, files in build.PACKAGES for _, key in files}
        used |= {"lang.name", "lang.dir", "lang.hint", "lang.hint_close", "ui.percent"}
        used.add("dict.cmd_stop")  # checked against dict.p1 by the voice command test
        self.assertEqual(set(build.load_language("en")) - used, set(), "texts no page shows")

    def mcp_section(self, text):
        return text[text.index('id="mcp"'):text.index('id="tools"')]

    def test_agents_demo_shows_the_tab_in_every_language(self):
        for code, text in self.pages.items():
            texts = build.load_language(code)
            section = self.mcp_section(text)
            demo = re.search(r'<figure class="ag-f rv">(.*?)</figure>', section, re.S).group(1)
            self.assertIn('<div class="ag demo" aria-hidden="true">', demo, code)
            for key in AGENT_DEMO_KEYS:
                self.assertIn(build.html.escape(texts[key], quote=True), demo, f"{code} {key}")
            connect = f'">{build.html.escape(texts["ag.connect"], quote=True)}</span>'
            self.assertEqual(demo.count(connect), 3, f"{code}: one Connect per row")
            for value in (23, 41):
                self.assertIn(build.html.escape(texts["ui.percent"].replace("{value}", str(value))), demo, code)
            self.assertIn(f'<span class="ag-t1">{build.html.escape(texts["ag.tab"])}<i class="ag-dot"></i></span>', demo, code)
            # The Agents tab sits right after Dictation, as in the app.
            tabs = re.findall(r"<span(?: class=\"ag-t1\")?>([^<]*)", re.search(r'<div class="ag-tb">(.*?)</div>', demo).group(1))
            self.assertEqual(tabs, [build.html.escape(texts["ag.tab_dict"]), build.html.escape(texts["ag.tab"])], code)

    def test_agents_texts_are_the_apps_own_words(self):
        locales = SITE.parent / "crates" / "toolcrab_ui" / "locales"
        for code, _ in build.LANGUAGES:
            texts = build.load_language(code)
            yml = (locales / f"{code}.yml").read_text(encoding="utf-8")
            for key in ("ag.tab", "ag.tab_dict", "ag.connect", "ag.connected", "ag.chatgpt", "ag.show_more",
                        "ag.five", "ag.week", "ag.try", "ag.try_ex", "ui.stop", "ui.paused", "ui.cancel",
                        "ui.paste", "ui.copy", "act.translate", "ui.read_aloud", "ui.text"):
                self.assertIn(f': "{texts[key]}"', yml, f"{code} {key}")

    def test_agents_copy_promises_usage_only_for_claude_code_with_connect(self):
        for code, _ in build.LANGUAGES:
            texts = build.load_language(code)
            caption = texts["ag.demo_alt"]
            self.assertIn(texts["ag.connect"], caption, code)
            self.assertIn("Claude Code", caption, code)
            self.assertTrue(texts["ag.sample_note"].strip(), code)
            self.assertIn(texts["ag.tab"], texts["mcp.lede_html"], f"{code}: the lede names the Agents tab")
            for agent in ("Claude Code", "Claude Desktop", "Codex", "OpenCode", "Hermes Agent"):
                self.assertIn(agent, texts["mcp.lede_html"], f"{code} {agent}")

    def test_example_call_is_run_change_and_run_action_stays_for_deleting(self):
        for code, text in self.pages.items():
            call = re.search(r"tools/call</span></p>\s*<pre>(.*?)</pre>", self.mcp_section(text), re.S).group(1)
            self.assertIn('<span class="s">"run_change"</span>', call, code)
            self.assertIn('"audio.set"', call, code)
            self.assertNotIn("run_action", call, code)
            guard = build.load_language(code)["mcp.g5_html"]
            self.assertEqual(re.findall(r"<code>(\w+)</code>", guard), ["run_change", "run_action"], code)

    def motion_and_still(self):
        """The English page's CSS, its reduced-motion query, and the rules outside it without the keyframes."""
        css = re.search(r"<style>(.*?)</style>", self.pages["en"], re.S).group(1)
        start = css.index("@media (prefers-reduced-motion:no-preference){")
        depth, end = 0, start
        for end in range(css.index("{", start), len(css)):
            depth += {"{": 1, "}": -1}.get(css[end], 0)
            if depth == 0:
                break
        motion, still = css[start:end], css[:start] + css[end:]
        return css, motion, re.findall(r"([^{}]+)\{([^{}]*)\}", re.sub(r"@keyframes [\w-]+\{(?:[^{}]*\{[^{}]*\})*[^{}]*\}", "", still))

    def test_agents_demo_moves_only_without_reduced_motion(self):
        css, motion, still_rules = self.motion_and_still()
        for selector, body in still_rules:
            if ".ag" in selector:
                self.assertNotIn("animation", body, selector)
        animated = re.findall(r"([^{}]*\.ag[^{}]*)\{animation:([\w-]+)", motion)
        self.assertGreaterEqual(len(animated), 8)
        for _, name in animated:
            self.assertIn(f"@keyframes {name}{{", css, name)
        # Without motion the still picture is the connected card: the list and the dot hidden.
        rules = {selector.strip(): body for selector, body in still_rules}
        for selector in (".ag-l", ".ag-dot"):
            self.assertIn("opacity:0", rules[selector], selector)
        for selector in (".ag-c", ".ag-bars", ".ag-s", ".ag-k"):
            for group, body in still_rules:
                if selector in [s.strip() for s in group.split(",")]:
                    self.assertNotIn("opacity:0", body, f"{selector} shows in the still picture")
        self.assertIn("transform:scaleX(var(--v))", rules[".ag-m>i i"])

    def test_selection_demo_moves_only_without_reduced_motion(self):
        css, motion, still_rules = self.motion_and_still()
        for selector, body in still_rules:
            if ".sx" in selector:
                self.assertNotIn("animation", body, selector)
        animated = re.findall(r"([^{}]*\.sx[^{}]*)\{animation:([\w-]+)", motion)
        self.assertGreaterEqual(len(animated), 8)
        for _, name in animated:
            self.assertIn(f"@keyframes {name}{{", css, name)
        # Without motion the still picture is the selected sentence and the window with the whole
        # translation: the row of buttons is gone by then, and nothing is being read.
        rules = {selector.strip(): body for selector, body in still_rules}
        for selector in (".sx-p", ".sx-so"):
            self.assertIn("opacity:0", rules[selector], selector)
        self.assertIn("background-color:var(--mark)", rules[".sx-t span"])
        for selector in (".sx-f", ".sx-t", ".sx-t span", ".sx-w", ".sx-r", ".sx-r span"):
            for group, body in still_rules:
                if selector in [s.strip() for s in group.split(",")]:
                    self.assertNotIn("opacity:0", body, f"{selector} shows in the still picture")
                    self.assertNotIn("display:none", body, f"{selector} shows in the still picture")

    def test_selection_row_is_icons_only_in_a_narrow_scene(self):
        css, _, still_rules = self.motion_and_still()
        self.assertRegex(css, r"\.sx[\w-]*\{[^}]*container-type:inline-size")
        narrow = re.search(r"@container \(max-width:\d+px\)\{(.*?)\}\}", css)
        self.assertIsNotNone(narrow, "a container query for the narrow scene")
        self.assertRegex(narrow.group(1), r"\.sx-p \.kb\{[^}]*font-size:0")
        # Every button is icon-only at 360 px; from 470 px down only Read aloud (the second group) is.
        rules = dict(re.findall(r"@container \(max-width:(\d+)px\)\{(.*?)\}\}", css))
        self.assertRegex(rules.get("360", ""), r"^\.sx-p \.kb\{gap:0;font-size:0$")
        self.assertRegex(rules.get("470", ""), r"^\.sx-p \.sx-g:nth-child\(2\) \.kb\{gap:0;font-size:0$")
        middle = re.search(r'<div class="sx-p">(<span class="sx-g">.*?</span></span>)(<span class="sx-g">.*?</span></span>)', self.pages["en"]).group(2)
        self.assertEqual(middle.count('class="kb'), 1)
        self.assertIn("#i-sp", middle)
        for selector in (".sx-w", ".sx-r", ".sx-r span"):
            self.assertNotIn(selector, narrow.group(1))
            for group, body in still_rules:
                if selector in [s.strip() for s in group.split(",")]:
                    self.assertNotIn("opacity:0", body, f"{selector} shows in the still picture")
                    self.assertNotIn("display:none", body, f"{selector} shows in the still picture")

    def test_selection_row_is_the_apps_row(self):
        # Copy, Paste | Read aloud | Translate, More | quick action | Close; Summarize waits under More.
        for code, text in self.pages.items():
            texts = build.load_language(code)
            esc = lambda key: build.html.escape(texts[key], quote=True)
            row = re.search(r'<div class="sx-p">(.*?)</div>', text).group(1)
            groups = re.findall(r'<span class="sx-g( sx-x)?">', row)
            self.assertEqual(len(groups), 5, code)
            self.assertTrue(row.endswith('<span class="sx-g sx-x">×</span>'), code)
            self.assertEqual(re.findall(r'<use href="#(i-[\w-]+)"/>', row), ["i-cp", "i-ps", "i-sp", "i-tr", "i-mo", "i-qk"], code)
            self.assertLess(row.index(esc("ui.read_aloud")), row.index(esc("act.translate")), code)
            self.assertIn(f'<span class="kb sx-go"><svg class="i"><use href="#i-tr"/></svg>{esc("act.translate")}</span>', row, code)
            self.assertNotIn(esc("act.summarize"), row, code)
            self.assertNotIn("i-sm", text, code)
            for symbol in ("i-mo", "i-qk"):
                self.assertEqual(text.count(f'<symbol id="{symbol}"'), 1, f"{code} {symbol}")

    def test_the_first_start_note_is_for_windows_only(self):
        # The macOS "Open Anyway" button as the old notes named it, in every language.
        open_anyway = ["Open Anyway", "Dennoch öffnen", "Abrir de todos modos", "Abrir igualmente", "Ouvrir quand même",
                       "Apri comunque", "このまま開く", "Abrir Mesmo Assim", "Всё равно открыть", "Yine de Aç",
                       "Усе одно відкрити", "Privacy & Security"]
        for code, text in self.pages.items():
            texts = build.load_language(code)
            esc = lambda key: build.html.escape(texts[key], quote=True)
            for phrase in open_anyway:
                self.assertFalse(build.html.escape(phrase) in text, f"{code}: {phrase}")
            note = re.search(r'<div class="warn">(.*?)</div>', text, re.S).group(1)
            self.assertEqual(re.findall(r"<p>(.*?)</p>", note), [esc("down.win_note"), esc("down.win_open")], code)
            self.assertIn(esc("down.win_note_title"), note, code)
            self.assertNotIn("macOS", note, code)
            mac, windows = re.findall(r'<div class="os">(.*?)</div>', text, re.S)[:2]
            self.assertIn("<h3>macOS</h3>", mac, code)
            self.assertIn(f'<p class="ok">{esc("down.mac_signed")}</p>', mac, code)
            self.assertIn(f'<p class="brew">{esc("down.mac_brew")} <code>brew install --cask toolcrab/tap/toolcrab</code></p>', mac, code)
            self.assertNotIn('class="ok"', windows, code)
            self.assertNotIn('class="brew"', windows, code)

    def test_font_is_preloaded_except_in_japanese(self):
        for code, text in self.pages.items():
            preload = 'rel="preload" href="' in text and "onest-display.woff2" in text.split("<style>")[0]
            self.assertEqual(preload, code != "ja", code)
        self.assertTrue((self.out / "assets" / "fonts" / "OFL-Onest.txt").is_file())

    def test_screenshot_slot_is_empty_without_an_image(self):
        if (SITE / "assets" / "screens").exists():
            self.skipTest("screenshots exist")
        for text in self.pages.values():
            self.assertNotIn('class="shot"', text)


FAKE_BANK = {"iban": "UA000000000000000000000000000", "recipient": "Test Recipient", "tax_id": "0000000000"}


class BankDetails(unittest.TestCase):
    """The bank transfer block is built from the environment's values, all three or none."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def test_all_three_values_show_on_every_page(self):
        build.build(VERSION, self.tmp / "out", BASE, bank=FAKE_BANK)
        for code, path in build.LANGUAGES:
            text = (self.tmp / "out" / path / "index.html").read_text(encoding="utf-8")
            texts = build.load_language(code)
            for value in [*FAKE_BANK.values(), build.DONATE_PURPOSE, build.DONATE_CARD]:
                self.assertIn(value, text, f"{code}: {value}")
            for key in build.BANK_TEXT_KEYS:
                self.assertIn(build.html.escape(texts[key], quote=True), text, f"{code}: {key}")
            self.assertEqual(text.count(f'href="{build.DONATE_URL}"'), 1, code)

    def test_pages_with_the_block_stay_within_the_weight_budget(self):
        bank = {"iban": "UA" + "1" * 27, "recipient": "Р" * 40, "tax_id": "1" * 10}
        build.build(VERSION, self.tmp / "out", BASE, bank=bank)
        for code, path in build.LANGUAGES:
            size = len((self.tmp / "out" / path / "index.html").read_bytes())
            self.assertLessEqual(size, PAGE_BUDGET, code)

    def test_values_are_escaped(self):
        build.build(VERSION, self.tmp / "out", BASE, bank={**FAKE_BANK, "recipient": "A <b> & Co"})
        text = (self.tmp / "out" / "index.html").read_text(encoding="utf-8")
        self.assertIn("A &lt;b&gt; &amp; Co", text)

    def test_environment_values_are_stripped_and_empty_means_unset(self):
        env = {"DONATE_IBAN": " UA1 ", "DONATE_RECIPIENT": "R\n", "DONATE_TAX_ID": "1"}
        self.assertEqual(build.bank_from_env(env), {"iban": "UA1", "recipient": "R", "tax_id": "1"})
        self.assertIsNone(build.bank_from_env({}))
        self.assertIsNone(build.bank_from_env({"DONATE_IBAN": "  ", "DONATE_RECIPIENT": "", "DONATE_TAX_ID": ""}))

    def test_a_half_set_block_fails_naming_the_missing_variables(self):
        with self.assertRaises(build.BuildError) as error:
            build.bank_from_env({"DONATE_IBAN": "UA1"})
        self.assertIn("DONATE_RECIPIENT, DONATE_TAX_ID", str(error.exception))
        half = {"DONATE_IBAN": "UA1", "DONATE_RECIPIENT": "", "DONATE_TAX_ID": "1"}
        with mock.patch.dict(build.os.environ, half):
            code = build.main(["--version", VERSION, "--out", str(self.tmp / "out")])
        self.assertEqual(code, 1)
        self.assertFalse((self.tmp / "out").exists())


class ReleaseAssets(unittest.TestCase):
    """The page links only files the release has: the macOS dmg when present, else the zip."""

    ZIP = f"Toolcrab-{VERSION}-macos-arm64.zip"
    DMG = f"Toolcrab-{VERSION}-macos-arm64.dmg"
    OTHERS = PACKAGE_FILES - {DMG}

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())

    def tearDown(self):
        shutil.rmtree(self.tmp)

    def build_with(self, assets):
        build.build(VERSION, self.tmp / "out", BASE, assets)
        return {code: (self.tmp / "out" / path / "index.html").read_text(encoding="utf-8") for code, path in build.LANGUAGES}

    def mac_row(self, text):
        return re.search(r'<a data-pkg="mac-arm64" href="([^"]+)"><span><b>(.*?)<em>', text).groups()

    def test_a_release_with_the_dmg_links_the_dmg(self):
        pages = self.build_with(self.OTHERS | {self.ZIP, self.DMG, "SHA256SUMS"})
        for code, text in pages.items():
            label = build.html.escape(build.load_language(code)["down.dmg"])
            self.assertEqual(self.mac_row(text), (DOWNLOAD + self.DMG, label), code)
            self.assertNotIn(self.ZIP, text, code)

    def test_a_release_with_only_the_zip_links_the_zip(self):
        pages = self.build_with(self.OTHERS | {self.ZIP, "SHA256SUMS"})
        for code, text in pages.items():
            label = build.html.escape(build.load_language(code)["down.zip"])
            self.assertEqual(self.mac_row(text), (DOWNLOAD + self.ZIP, label), code)
            self.assertNotIn(self.DMG, text, code)
            self.assertIn(f"<small>{self.ZIP}</small>", text, code)

    def test_other_packages_keep_their_labels(self):
        text = self.build_with(self.OTHERS | {self.ZIP, "SHA256SUMS"})["de"]
        texts = build.load_language("de")
        row = re.search(r'data-pkg="win-arm64" href="[^"]+"><span><b>(.*?)<em>', text).group(1)
        self.assertEqual(row, build.html.escape(texts["down.installer"]))

    def test_a_release_without_any_mac_file_fails(self):
        with self.assertRaises(build.BuildError) as error:
            self.build_with(self.OTHERS | {"SHA256SUMS"})
        self.assertIn(f"{self.DMG} or {self.ZIP}", str(error.exception))
        self.assertFalse((self.tmp / "out").exists())

    def test_a_release_without_a_linux_package_or_sums_fails(self):
        appimage = f"Toolcrab-{VERSION}-linux-aarch64.AppImage"
        with self.assertRaises(build.BuildError) as error:
            self.build_with(PACKAGE_FILES - {appimage})
        self.assertIn(appimage, str(error.exception))
        self.assertIn("SHA256SUMS", str(error.exception))

    def test_assets_of_another_version_do_not_count(self):
        other = {name.replace(VERSION, "0.1.1") for name in PACKAGE_FILES} | {"SHA256SUMS"}
        with self.assertRaises(build.BuildError):
            self.build_with(other)

    def test_the_command_line_reads_the_asset_list(self):
        listing = self.tmp / "assets.txt"
        listing.write_text("\n".join(sorted(self.OTHERS | {self.ZIP, "SHA256SUMS"})) + "\n\n", encoding="utf-8")
        self.assertEqual(build.main(["--version", VERSION, "--out", str(self.tmp / "out"), "--assets", str(listing)]), 0)
        text = (self.tmp / "out" / "index.html").read_text(encoding="utf-8")
        self.assertEqual(self.mac_row(text)[0], DOWNLOAD + self.ZIP)

    def test_a_missing_asset_list_fails(self):
        code = build.main(["--version", VERSION, "--out", str(self.tmp / "out"), "--assets", str(self.tmp / "none.txt")])
        self.assertEqual(code, 1)


class BrokenInput(unittest.TestCase):
    """The build refuses a language file that does not match English, and a bad template."""

    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp())
        self.site = self.tmp / "site"
        shutil.copytree(SITE, self.site, ignore=shutil.ignore_patterns("dist", "__pycache__"))
        self.old_site = build.SITE
        build.SITE = self.site

    def tearDown(self):
        build.SITE = self.old_site
        shutil.rmtree(self.tmp)

    def edit(self, code, change):
        path = self.site / "i18n" / f"{code}.json"
        data = json.loads(path.read_text(encoding="utf-8"))
        change(data)
        path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")

    def fails(self, *, version=VERSION, message):
        with self.assertRaises(build.BuildError) as error:
            build.build(version, self.tmp / "out", BASE)
        self.assertIn(message, str(error.exception))
        self.assertFalse((self.tmp / "out").exists(), "nothing is written when the build fails")

    def test_a_missing_key_fails(self):
        self.edit("de", lambda d: d.pop("hero.title"))
        self.fails(message="de.json misses keys: hero.title")

    def test_an_extra_key_fails(self):
        self.edit("ja", lambda d: d.update({"hero.extra": "x"}))
        self.fails(message="ja.json has extra keys: hero.extra")

    def test_a_key_missing_only_in_the_last_language_fails(self):
        last = build.LANGUAGES[-1][0]
        self.edit(last, lambda d: d.pop("foot.security"))
        self.fails(message=f"{last}.json misses keys: foot.security")

    def test_an_unknown_text_placeholder_fails(self):
        self.edit("uk", lambda d: d.update({"hero.cta_note": "Версія {versoin}"}))
        self.fails(message="unknown placeholder {versoin}")

    def test_an_unknown_template_key_fails(self):
        path = self.site / "template.html"
        path.write_text(path.read_text(encoding="utf-8").replace("{{skip}}", "{{skip.nope}}"), encoding="utf-8")
        self.fails(message="unknown key {{skip.nope}}")

    def test_an_unfilled_placeholder_fails(self):
        path = self.site / "template.html"
        path.write_text(path.read_text(encoding="utf-8").replace("</footer>", "{{ }}</footer>"), encoding="utf-8")
        self.fails(message="unfilled placeholders")

    def test_a_missing_language_file_fails(self):
        (self.site / "i18n" / "tr.json").unlink()
        self.fails(message="missing language file")

    def test_a_version_with_a_v_fails(self):
        self.fails(version="v0.1.2", message="expected a version such as 0.1.2")

    def test_an_empty_version_fails(self):
        self.fails(version="", message="expected a version")

    def test_a_pre_release_version_builds(self):
        build.build("0.2.0-beta.1", self.tmp / "out", BASE)
        text = (self.tmp / "out" / "index.html").read_text(encoding="utf-8")
        self.assertIn("/releases/download/v0.2.0-beta.1/Toolcrab-0.2.0-beta.1-macos-arm64.dmg", text)

    def test_a_base_url_without_slash_gets_one(self):
        build.build(VERSION, self.tmp / "out", "https://example.org")
        text = (self.tmp / "out" / "de" / "index.html").read_text(encoding="utf-8")
        self.assertIn('<link rel="canonical" href="https://example.org/de/">', text)

    def test_a_foreign_output_directory_is_not_deleted(self):
        foreign = self.tmp / "foreign"
        foreign.mkdir()
        (foreign / "keep.txt").write_text("x")
        with self.assertRaises(build.BuildError):
            build.build(VERSION, foreign, BASE)
        self.assertTrue((foreign / "keep.txt").exists())

    def test_the_command_line_exits_non_zero_on_a_missing_key(self):
        self.edit("fr-CA", lambda d: d.pop("down.title"))
        code = build.main(["--version", VERSION, "--out", str(self.tmp / "out")])
        self.assertEqual(code, 1)

    def test_a_screenshot_fills_its_slot(self):
        screens = self.site / "assets" / "screens"
        screens.mkdir()
        shutil.copy(self.site / "assets" / "favicon-32.png", screens / "mcp.png")
        build.build(VERSION, self.tmp / "out", BASE)
        text = (self.tmp / "out" / "uk" / "index.html").read_text(encoding="utf-8")
        self.assertIn('<figure class="shot"><img src="../assets/screens/mcp.png" width="32" height="32"', text)
        self.assertNotIn('src="../assets/screens/dictation.png"', text)


class Indentation(unittest.TestCase):
    def test_indentation_goes_and_line_breaks_stay(self):
        self.assertEqual(build.without_indent("<ul>\n    <li>a</li>\n  <li>b</li>\n</ul>\n"), "<ul>\n<li>a</li>\n<li>b</li>\n</ul>\n")

    def test_each_pre_keeps_its_spaces(self):
        page = "<pre>{\n  a\n}</pre>\n  <p>x</p>\n  <pre>  b\n    c</pre>\n  <pre></pre>"
        self.assertEqual(build.without_indent(page), "<pre>{\n  a\n}</pre>\n<p>x</p>\n<pre>  b\n    c</pre>\n<pre></pre>")

    def test_spaces_inside_a_line_and_an_empty_page_stay(self):
        self.assertEqual(build.without_indent("<p>a  b</p>   \n"), "<p>a  b</p>   \n")
        self.assertEqual(build.without_indent(""), "")

    def test_the_built_config_example_keeps_its_indentation(self):
        with tempfile.TemporaryDirectory() as tmp:
            build.build(VERSION, Path(tmp) / "dist", BASE)
            text = (Path(tmp) / "dist" / "index.html").read_text(encoding="utf-8")
        self.assertIn('\n  <span class="k">"mcpServers"</span>', text)
        self.assertIn('\n      <span class="k">"command"</span>', text)
        self.assertNotIn("\n  <section", text)


if __name__ == "__main__":
    unittest.main()
