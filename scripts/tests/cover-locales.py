"""Run from the repository root with the release image tag as the only argument."""
import json
from pathlib import Path
import subprocess
import sys

ui = json.loads(Path("crates/templates/locales/ui.json").read_text())
langs = "ru en de es fr uk kk be uz az hy ka ro sr".split()
assert set(ui) == set(langs[1:])
themes = sorted(Path("crates/templates/static/cover-themes").glob("*.avif"))
assert len(themes) >= 10
renderer = Path("crates/app/src/services/cover.py").read_text()
key = "Продавайте модули для OpenCart"
for index, lang in enumerate(langs):
    title = key if lang == "ru" else ui[lang][key]
    for shape, expected in [("wide", "1280x720"), ("social", "1200x630"),
                            ("square", "1080x1080"), ("portrait", "1080x1350")]:
        result = subprocess.run(
            ["docker", "run", "--rm", "-i", "--network", "none", "--entrypoint",
             "python3", sys.argv[1], "-I", "-c", renderer, title, "MIA POS",
             "Мир OpenCart", shape, "80", str(int(shape == "square"))],
            input=themes[index % len(themes)].read_bytes(), capture_output=True,
            check=True, timeout=30).stdout
        assert result[4:12] == b"ftypavif", (lang, shape)
        pos = result.index(b"ispe") + 8
        dimensions = "x".join(str(int.from_bytes(result[i:i+4], "big")) for i in (pos, pos+4))
        assert dimensions == expected, (lang, shape, dimensions)
    print(lang, "OK", flush=True)
