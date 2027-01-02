"""Check public UI literals and dictionaries without contacting the translation service."""

import json
import re
from html.parser import HTMLParser
from pathlib import Path
import sys


ROOT = Path(__file__).resolve().parents[1]
TEMPLATES = ROOT / "crates/templates/templates"
PUBLIC = """base social_metadata navigation breadcrumbs header footer home module_search growth_author module_cards
    module_detail module_access purchase_terms article_picks module_gallery image_gallery gallery_video_thumb catalog catalog_results catalog_section archive
    docs_index docs_portal watch_review authors author_invite contact_admin news blog blog_article
    forum forum_topic forum_new forum_feed forum_vote_btn forum_discussion forum_message_field exchange exchange_new exchange_strings exchange_task exchange_task_bids_block exchange_ai_brief_panel recovery chat_widget chat_feed""".split()
PUBLIC_JS = "community-chat image-gallery module-search navigation video-review".split()
CYRILLIC = re.compile(r"[А-Яа-яЁё]")
LITERAL = re.compile(r'"([^"\n]+)"\s*\|tr\b')
TEMPLATE_CODE = re.compile(r"{[{%#].*?[}%#]}", re.S)
READABLE_ATTRIBUTES = {"alt", "title", "placeholder", "aria-label", "aria-description", "aria-valuetext"}


class VisibleCopy(HTMLParser):
    def __init__(self):
        super().__init__()
        self.failures = []
        self.original = None

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if not self.original and (attrs.get("lang") == "ru" or tag in {"script", "style"}):
            self.original = tag
        for key in READABLE_ATTRIBUTES | {name for name in attrs if name.startswith("data-")}:
            self.check(attrs.get(key) or "")

    def handle_endtag(self, tag):
        if tag == self.original:
            self.original = None

    def handle_data(self, data):
        if not self.original:
            self.check(data)

    def check(self, data):
        if CYRILLIC.search(data):
            self.failures.append((self.getpos()[0], " ".join(data.split())))


def main():
    dictionary = json.loads((ROOT / "crates/templates/locales/ui.json").read_text())
    locale_source = (ROOT / "crates/templates/src/locale.rs").read_text()
    langs = set(re.findall(r'\("([a-z]{2})", "[^"]+"\)', locale_source.split("];", 1)[0])) - {"ru"}
    if not langs or set(dictionary) != langs:
        raise SystemExit("The UI dictionaries must match the supported non-Russian locales")
    paths = {TEMPLATES / f"{name}.html" for name in PUBLIC if (TEMPLATES / f"{name}.html").is_file()}
    paths.update(Path(arg).resolve() for arg in sys.argv[1:])
    keys = {key: "product view" for key in (
        "Скриншот модуля", "Обложка модуля", "Установщик", "Сборки не указаны", "Версии PHP не указаны",
    )}
    utilities = (ROOT / "crates/templates/src/lib.rs").read_text()
    for label in ("protection", "download", "license"):
        block = utilities.split(f"fn {label}_label(", 1)[1].split("\n    }", 1)[0]
        keys.update((key, f"{label}_label") for key in re.findall(r'"([^"]+)"', block) if CYRILLIC.search(key))
    site = (ROOT / "crates/templates/src/site.rs").read_text()
    module_tabs = site.split('"Карточка модуля",', 1)[1].split("],", 1)[0]
    keys.update((key, "module tabs") for key in re.findall(r'"([^"]+)"', module_tabs) if CYRILLIC.search(key))
    failures = []
    for path in sorted(paths):
        template = path.read_text()
        keys.update((key, path.name) for key in LITERAL.findall(template))
        parser = VisibleCopy()
        parser.feed(TEMPLATE_CODE.sub(lambda match: "\n" * match[0].count("\n"), template))
        failures.extend(f"{path.name}:{line}: wrap public text in tr: {value}" for line, value in parser.failures)
    for name in PUBLIC_JS:
        path = ROOT / f"crates/templates/static/js/{name}.js"
        for line, value in enumerate(path.read_text().splitlines(), 1):
            # Unquoted token alternatives in classifier regexes are search vocabulary.
            # Keep checking all string literals, templates and the rest of the line.
            copy = re.sub(r"(?<=:)/[a-zA-Zа-яА-ЯёЁ|\[\]]+/i(?=[,}])", "", value)
            if not value.lstrip().startswith("//") and CYRILLIC.search(copy):
                failures.append(f"{path.name}:{line}: provide localized UI text from the template")
    for text, where in sorted(keys.items()):
        missing = [lang for lang in sorted(langs) if not dictionary[lang].get(text, "").strip()]
        if missing:
            failures.append(f"{where}: {text!r} missing in {', '.join(missing)}")
    if failures:
        raise SystemExit("\n".join(failures))
    print(f"Checked {len(paths)} templates, {len(PUBLIC_JS)} scripts and {len(keys)} interface strings across {len(langs)} translated locales")


if __name__ == "__main__":
    main()
