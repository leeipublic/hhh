"""Build static, embeddable Noto Sans instances from pinned Google Fonts sources."""

import hashlib
from pathlib import Path
from urllib.request import urlopen

from fontTools.ttLib import TTFont
from fontTools.varLib.instancer import instantiateVariableFont

REVISION = "ba5b6e57f9ba58c967fbe54dafb5eaa12fcc77c9"
FONTS = {
    "JP": "c2f3b4d463500a2ddcd3849cded1fceeb9fd6d1c32e6cbecd568453ba50fc68f",
    "KR": "194018e6b2b293a7964f037b25c0249ce1418bc9ab3c971060a03aa57861e252",
    "SC": "a3041811a78c361b1de50f953c805e0244951c21c5bd412f7232ef0d899af0da",
    "TC": "864727d210d54f2537bbe23b3a839436c3992af72de9322af5270897246bd44f",
}


def prepare(cache):
    cache.mkdir(exist_ok=True, parents=True)
    static = cache / REVISION
    static.mkdir(exist_ok=True)
    for region, digest in FONTS.items():
        src = cache / (region + ".ttf")
        out = static / src.name
        if not src.exists():
            url = (
                f"https://raw.githubusercontent.com/google/fonts/{REVISION}/ofl/"
                f"notosans{region.lower()}/NotoSans{region}%5Bwght%5D.ttf"
            )
            with urlopen(url, timeout=90) as stream:
                content = stream.read(25_000_000)
            if hashlib.sha256(content).hexdigest() != digest:
                raise ValueError("Unexpected font download")
            src.write_bytes(content)
        if hashlib.sha256(src.read_bytes()).hexdigest() != digest:
            raise ValueError("Invalid font cache")
        if not out.exists():
            font = TTFont(src, recalcTimestamp=False)
            instantiateVariableFont(font, {"wght": 425}, inplace=True)
            temp = out.with_suffix(".tmp")
            font.save(temp)
            temp.replace(out)
    return static


if __name__ == "__main__":
    prepare(Path(__file__).resolve().parents[3] / "target/report-build/fonts")
