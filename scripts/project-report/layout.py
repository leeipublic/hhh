"""Measure complete rows first, then paginate and paint the selected plan once."""

import base64
import hashlib
import io
import json
import re
import sys
from collections import Counter, defaultdict
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

from PIL import Image
from reportlab.lib.pagesizes import A4
from reportlab.lib.utils import ImageReader
from reportlab.pdfbase import pdfmetrics
from reportlab.pdfbase.ttfonts import TTFont
from reportlab.pdfgen.canvas import Canvas

from sections import COLUMNS, LABELS, SECTIONS, display, rows
from attachment import attach
from validation import MAX_RECORD, PdfFileReader, attachment

NAVY, TEAL, PALE, RULE = "#122D47", "#006C68", "#EDF6F6", "#CFDDE0"
LEFT, WIDTH, TOP, HEIGHT = 35, 525, 781, 717
ID_SECTIONS = {"sessions", "events", "files", "scenes", "apps", "recordings"}
REF = re.compile(r"([EFCSAV][0-9]+)")
ORDERS = [
    "overview days sessions intervals scenes files events apps appIntervals recordings exceptions verify",
    "overview days sessions intervals apps appIntervals files recordings scenes events exceptions verify",
]


class Text:
    def __init__(self, locale):
        preferred = {"ja": "JP", "yue-Hant": "TC", "zh-Hans": "SC"}.get(locale, "KR")
        self.regions = list(dict.fromkeys([preferred, "KR", "JP", "TC", "SC"]))
        if getattr(sys, "frozen", False):
            self.fonts = Path(sys._MEIPASS) / "fonts"
        else:
            from fonts.prepare import REVISION

            self.fonts = Path(__file__).resolve().parents[2] / "target/report-build/fonts" / REVISION

        self.glyph = lru_cache(maxsize=8192)(self._glyph)

    def _glyph(self, ch):
        for name in self.regions:
            if name not in pdfmetrics.getRegisteredFontNames():
                pdfmetrics.registerFont(TTFont(name, str(self.fonts / f"{name}.ttf")))
            if ord(ch) in pdfmetrics.getFont(name).face.charToGlyph:
                return name, pdfmetrics.stringWidth(ch, name, 1)
        raise ValueError("unsupported glyph")

    def wrap(self, raw, width, size):
        lines, line, used = [], "", 0
        for word in re.split(r"(\s+|/)", display(raw)):
            if not word:
                continue
            if not word.isspace():
                length = sum(self.glyph(c)[1] for c in word) * size
                if used and used + length > width and length <= width:
                    lines.append(line)
                    line, used = "", 0
            for ch in word:
                advance = self.glyph(ch)[1] * size if ch != "\n" else 0
                if ch == "\n" or used + advance > width:
                    lines.append(line)
                    line, used = "", 0
                if ch != "\n":
                    line += ch
                    used += advance
        lines.append(line)
        return lines

    def put(self, canvas, text, x, y, size, color=NAVY, dest=None):
        start = x
        font = None
        run = ""
        for ch in text + "\0":
            face = self.glyph(ch)[0] if ch != "\0" else None
            if face != font and run:
                canvas.setFont(font, size)
                canvas.setFillColor(TEAL if dest else color)
                canvas.drawString(x, y, run)
                x += pdfmetrics.stringWidth(run, font, size)
                run = ""
            font = face
            run += ch
        if dest and x > start:
            canvas.setStrokeColor(TEAL)
            canvas.setLineWidth(0.4)
            canvas.line(start, y - 1.5, x, y - 1.5)
            canvas.linkRect("", dest, (start, y - 2, x, y + size), relative=0, thickness=0)
        return x


@dataclass
class Row:
    section: str
    keys: tuple
    cells: tuple
    widths: tuple
    size: int
    height: int
    images: tuple = ()
    continued: bool = False


def heading(section):
    return 48 if section == "overview" else 38 if section in COLUMNS else 25


def paginate(items):
    """Shortest path over every legal row boundary, charging repeated table headings."""
    best = [(0, 0, 0)] + [None] * len(items)
    previous = [None] * len(best)
    for i, first in enumerate(items):
        if best[i] is None:
            raise ValueError("row exceeds page")
        pages, splits, overhead = best[i]
        repeated = i > 0 and items[i - 1].section == first.section
        cost = pages + 1, splits + int(repeated), overhead + (heading(first.section) if repeated else 0)
        used, section = 0, None
        for j in range(i, len(items)):
            item = items[j]
            if section != item.section:
                section = item.section
                used += heading(section)
            used += item.height
            if used > HEIGHT:
                break
            if best[j + 1] is None or cost <= best[j + 1]:
                best[j + 1], previous[j + 1] = cost, i
    pages, end = [], len(items)
    while end:
        start = previous[end]
        if start is None:
            raise ValueError("layout mismatch")
        pages.append(items[start:end])
        end = start
    return best[-1], pages[::-1]


def measure(text, table):
    result = {}
    for section, values in table.items():
        widths = COLUMNS[section][0] if section in COLUMNS else (WIDTH,)
        result[section] = []
        for n, row in enumerate(values):
            size = 8 if section in COLUMNS else 10
            if section == "overview" and n == 0:
                size = 19
            if section == "verify" and n == 1:
                size = 9
            cells = tuple(
                text.wrap(value, width - 8, size) for value, width in zip(row, widths, strict=True)
            )
            length = max(map(len, cells))
            limit = (HEIGHT - heading(section) - 6) // (size + 3)
            for pos in range(0, length, limit):
                chunk = tuple(lines[pos : pos + limit] for lines in cells)
                if pos:
                    chunk = ([display(row[0]), "(cont.)"], *chunk[1:])
                height = max(map(len, chunk)) * (size + 3) + 6
                result[section].append(
                    Row(section, (n,), chunk, widths, size, height, continued=bool(pos))
                )
    return result


def open_picture(encoded):
    image = Image.open(
        io.BytesIO(base64.b64decode(encoded, validate=True)), formats=("JPEG", "PNG", "WEBP")
    )
    if image.width * image.height > 12_000_000:
        raise ValueError("image too large")
    return image


def scene_rows(text, captions, sizes, cols):
    result = []
    width = WIDTH // cols
    for start in range(0, len(captions), cols):
        group = captions[start : start + cols]
        ids = tuple(scene[0] for scene in group)
        descriptions = tuple(text.wrap("  ".join(map(display, scene)), width - 8, 8) for scene in group)
        height = max(
            (max(1, min(280, round((width - 8) * sizes[k]))) for k in ids if k in sizes), default=0
        )
        result.append(
            Row(
                "scenes",
                tuple(range(start, start + len(group))),
                descriptions,
                (width,) * len(group),
                8,
                height + max(map(len, descriptions)) * 11 + 9,
                ids,
            )
        )
    return result


def plan_layout(text, table, sizes):
    sections = measure(text, table)
    candidates = []
    for cols in (3, 2, 1) if sizes else (0,):
        if cols:
            sections["scenes"] = scene_rows(text, table["scenes"], sizes, cols)
        for order in ORDERS:
            candidates.append(
                paginate([item for name in order.split() for item in sections.get(name, [])])
            )
    return min(candidates, key=lambda pair: pair[0])[1]


def check_coverage(expected, rendered, record, embedded):
    if Counter(expected) != Counter(rendered) or record != embedded:
        raise ValueError("layout_mismatch")


def render(report, images):
    locale = report["locale"]
    text = Text(locale)
    labels = dict(zip(SECTIONS, LABELS[locale].split("|"), strict=True))
    record = json.dumps(report, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode()
    if len(record) > MAX_RECORD:
        raise ValueError("attachment too large")
    digest = hashlib.sha256(record).hexdigest()
    table = rows(report, digest)
    for section in COLUMNS:
        if section == "days":
            continue
        source = report[section]
        measured = table.get(section, [])
        if len(source) != len(measured) or (
            section in ID_SECTIONS and [s["id"] for s in source] != [row[0] for row in measured]
        ):
            raise ValueError("layout_mismatch")
    ids = {r[0] for s, values in table.items() if s in ID_SECTIONS for r in values}
    if len(ids) != sum(len(values) for s, values in table.items() if s in ID_SECTIONS):
        raise ValueError("duplicate record")
    required = {s["id"] for s in report["scenes"] if s["imageStatus"] == "included"}
    if required != set(images):
        raise ValueError("scene mismatch")
    sizes = {}
    for key, encoded in images.items():
        with open_picture(encoded) as picture:
            sizes[key] = picture.height / picture.width
    pages = plan_layout(text, table, sizes)
    output = io.BytesIO()
    canvas = Canvas(output, pagesize=A4, pageCompression=1, invariant=True, pdfVersion=(1, 7))
    canvas.setTitle(labels["title"])
    canvas.setAuthor("hhh")
    canvas.setCreator("hhh")
    canvas.setSubject(f"record.json {report['reportId']} {digest}")
    rendered, pictured, seen = [], [], set()
    printed = defaultdict(str)
    toc = list(dict.fromkeys(row.section for page in pages for row in page))
    for page_no, page in enumerate(pages, 1):
        text.put(canvas, "hhh   /   " + labels["title"], LEFT, 796, 10)
        text.put(canvas, "hhh offline 버전 생성", 235, 39, 9)
        id_length = sum(text.glyph(ch)[1] * 8 for ch in report["reportId"])
        text.put(canvas, report["reportId"], LEFT + WIDTH - id_length, 796, 8)
        text.put(canvas, labels["overview"], LEFT, 39, 9, dest="overview")
        text.put(canvas, f"{page_no}   /   {len(pages)}", 485, 39, 9)
        canvas.setStrokeColor(RULE)
        canvas.line(LEFT, 788, LEFT + WIDTH, 788)
        canvas.line(LEFT, 56, LEFT + WIDTH, 56)
        y, current = TOP, None
        for row in page:
            section = row.section
            if current != section:
                current = section
                if section not in seen:
                    seen.add(section)
                    canvas.bookmarkPage(section, fit="FitH", top=y + 3)
                    canvas.addOutlineEntry(labels[section], section)
                if section == "overview":
                    x, top = LEFT, y - 14
                    for key in toc[1:]:
                        label = labels[key]
                        if x + sum(text.glyph(c)[1] * 9 for c in label) > LEFT + WIDTH:
                            x, top = LEFT, top - 15
                        x = text.put(canvas, label, x, top, 9, dest=key) + 14
                else:
                    text.put(canvas, labels[section], LEFT, y - 16, 13, TEAL)
                y -= heading(section)
                if section in COLUMNS:
                    widths, en, ko = COLUMNS[section]
                    if row.images:
                        headings = [
                            "C    /    E     ·     "
                            + (
                                "시각   /   출처   /   이미지         * 대표 장면"
                                if locale == "ko"
                                else "Time   /   Source   /   Image         * Key scene"
                            )
                        ]
                    else:
                        headings = (ko if locale == "ko" else en).split("|")
                    canvas.setFillColor(NAVY)
                    canvas.rect(LEFT, y, WIDTH, 16, fill=1, stroke=0)
                    x = LEFT
                    for label, width in zip(headings, widths):
                        text.put(canvas, label, x + 4, y + 5, 8, "#FFFFFF")
                        x += width
            if section in COLUMNS and (row.keys[0] % 2 == 0 or section == "exceptions"):
                canvas.setFillColor(PALE if section != "exceptions" else "#FFF1DA")
                canvas.rect(LEFT, y - row.height, WIDTH, row.height, fill=1, stroke=0)
            x = LEFT
            for col, (cell, width) in enumerate(zip(row.cells, row.widths, strict=True)):
                if section in ID_SECTIONS and (row.images or col == 0) and not row.continued:
                    anchor = table[section][row.keys[col]][0]
                    canvas.bookmarkPage(anchor, fit="FitH", top=y + 4)
                baseline = y - 3 - row.size
                if row.images:
                    image_height = row.height - max(map(len, row.cells)) * 11 - 9
                    key = row.images[col]
                    if key in images:
                        with open_picture(images[key]) as picture:
                            picture.thumbnail((900, 650), Image.Resampling.LANCZOS)
                            canvas.drawImage(
                                ImageReader(picture.convert("RGB")),
                                x + 4,
                                y - image_height - 3,
                                width - 8,
                                image_height,
                                preserveAspectRatio=True,
                            )
                        pictured.append(key)
                    baseline -= image_height + 3
                # Reassemble each measured value across wrapping and continuation rows.
                n = row.keys[col if row.images else 0]
                target = (section, n, 0 if row.images else col)
                own_id = table[section][n][0] if section in ID_SECTIONS else None
                for line in cell:
                    if not (row.continued and col == 0):
                        printed[target] += line
                    at = x + 4
                    for part in REF.split(line):
                        link = part if part in ids and part != own_id else None
                        at = text.put(canvas, part, at, baseline, row.size, dest=link)
                    if at > x + width + 0.01 or baseline < y - row.height + 2:
                        raise ValueError("line overflow")
                    baseline -= row.size + 3
                x += width
            if not row.continued:
                rendered.extend((section, k, table[section][k][0]) for k in row.keys)
            y -= row.height
        canvas.showPage()
    canvas.save()
    draft = attach(output.getvalue(), record)
    expected = [(s, n, row[0]) for s, values in table.items() for n, row in enumerate(values)]
    for section, n, _ in expected:
        values = table[section][n]
        if section == "scenes" and sizes:
            values = ("  ".join(map(display, values)),)
        for col, value in enumerate(values):
            if display(value).replace("\n", "") != printed[section, n, col]:
                raise ValueError("layout_mismatch")
    check_coverage(expected, rendered, record, attachment(PdfFileReader(io.BytesIO(draft))))
    if Counter(pictured) != Counter(required):
        raise ValueError("scene mismatch")
    return draft, len(pages)
