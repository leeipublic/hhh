import base64
import ctypes
import io
import json
import unittest

import pypdfium2 as pdfium
from PIL import Image

from layout import HEIGHT, LABELS, Row, check_coverage, heading, paginate, render
from signing import sign
from test_smoke import sample
from validation import PdfFileReader, attachment, verify


class LayoutTest(unittest.TestCase):
    def test_one_page_when_all_fit(self):
        self.assertEqual(render(sample(), {})[1], 1)

    def test_no_forced_section_breaks(self):
        data = sample()
        data["intervals"] = [
            {"sessionId": "S01", "startMs": 1735689601000, "endMs": 1735689601500, "kind": "running"}
        ]
        self.assertEqual(render(data, {})[1], 1)

    def test_poolside_ko_en(self):
        for lang in ("ko", "en"):
            report, images = full_sample(lang)
            draft, pages = render(report, images)
            self.assertLessEqual(pages, 6)
            with pdfium.PdfDocument(draft) as pdf:
                body = "\n".join(p.get_textpage().get_text_bounded() for p in pdf)
                for section in ["files", "sessions", "events", "scenes", "apps", "recordings"]:
                    for row in report[section]:
                        self.assertIn(row["id"], body)

    def test_same_count_wrong_ids(self):
        with self.assertRaisesRegex(ValueError, "layout_mismatch"):
            check_coverage(["E01", "E02"], ["E02", "E02"], b"ok", b"ok")
        report, images = full_sample("ko")
        images["C25"] = images.pop("C01")
        with self.assertRaisesRegex(ValueError, "scene mismatch"):
            render(report, images)

    def test_attachment_identical(self):
        report, images = full_sample("ko")
        draft, _ = render(report, images)
        record = attachment(PdfFileReader(io.BytesIO(draft)))
        self.assertEqual(record, json.dumps(report, ensure_ascii=False, separators=(",", ":")).encode())
        self.assertEqual(verify(sign(draft))["signature"], "intact")

    def test_min_pages_against_exhaustive_breaks(self):
        for lengths in [(195, 140, 65, 260, 400, 190), (245, 400, 320, 80, 47)]:
            items = [Row("days" if n < 3 else "files", (), (), (), 8, h) for n, h in enumerate(lengths)]

            def minimum(start, items=items):
                if start == len(items):
                    return 0
                options = []
                for end in range(start + 1, len(items) + 1):
                    part = items[start:end]
                    total = sum(i.height for i in part) + sum(
                        heading(s) for s in {i.section for i in part}
                    )
                    if total <= HEIGHT:
                        options.append(1 + minimum(end))
                return min(options)

            self.assertEqual(paginate(items)[0][0], minimum(0))

    def test_boundary_rows(self):
        for adjustment in (-1, 0, 1):
            heights = (200, HEIGHT - heading("days") - 200 + adjustment)
            rows = [Row("days", (), (), (), 8, h) for h in heights]
            self.assertEqual(paginate(rows)[0][0], 1 + (adjustment > 0))
        for n in (17, 18, 19):
            report, images = full_sample("ja", n)
            self.assertGreater(render(report, images)[1], 1)

    def test_long_cjk_and_no_pictures(self):
        for locale in LABELS:
            report, _ = full_sample(locale)
            report["projectLabel"] = "綠色空間을 지키다" * 13
            report["events"][0]["measurements"] *= 125
            report["events"][0]["measurements"].append(
                {
                    "key": "last",
                    "unit": "count",
                    "value": 98765,
                    "basisEventId": None,
                    "delta": None,
                    "reason": None,
                }
            )
            report["scenes"] = []
            for e in report["events"]:
                e["sceneIds"] = []
            draft, pages = render(report, {})
            with pdfium.PdfDocument(draft) as pdf:
                self.assertEqual(pages, len(pdf))
                body = "".join(p.get_textpage().get_text_bounded() for p in pdf)
                self.assertIn("98765", body)

    def test_all_rows_linked(self):
        report, images = full_sample("ko")
        draft, _ = render(report, images)
        with pdfium.PdfDocument(draft) as pdf:
            for page in pdf:
                position = ctypes.c_int()
                link = pdfium.raw.FPDF_LINK()
                while pdfium.raw.FPDFLink_Enumerate(page, ctypes.byref(position), ctypes.byref(link)):
                    destination = pdfium.raw.FPDFLink_GetDest(pdf, link)
                    self.assertTrue(destination)
                    self.assertIn(
                        pdfium.raw.FPDFDest_GetDestPageIndex(pdf, destination), range(len(pdf))
                    )


def full_sample(locale, scenes=12):
    r = sample(4, locale)
    start = r["sessions"][0]["startMs"]
    r["intervals"] = [
        {"sessionId": s["id"], "startMs": s["startMs"], "endMs": s["endMs"], "kind": "running"}
        for s in r["sessions"]
    ]
    r["intervals"].append({"sessionId": "S01", "startMs": start, "endMs": start + 200, "kind": "manual"})
    r["apps"] = [{"id": f"A{i:02}", "label": None, "labelMode": "alias"} for i in range(1, 4)]
    r["appIntervals"] = [
        {
            "sessionId": "S01",
            "captureId": "P01",
            "appId": f"A{i % 3 + 1:02}",
            "kind": "foreground",
            "startMs": start + i * 100,
            "endMs": start + i * 100 + 80,
            "reason": None,
        }
        for i in range(9)
    ]
    r["files"] = [{"id": f"F{i:02}", "alias": f"F{i:02}", "format": "kra"} for i in range(1, 3)]
    r["events"] = [
        {
            "id": f"E{i:02}",
            "fileId": "F01" if i <= 20 else "F02",
            "sessionId": "S01",
            "sequence": i,
            "previousId": f"E{i - 1:02}" if i not in (1, 21) else None,
            "observedMs": start + i * 100,
            "source": "local_snapshot",
            "correction": False,
            "measurements": [
                {
                    "key": "layers",
                    "unit": "count",
                    "value": i,
                    "delta": None,
                    "basisEventId": None,
                    "reason": None,
                }
            ],
            "limits": [],
            "sceneIds": [],
        }
        for i in range(1, scenes + 13)
    ]
    r["recordings"] = [
        {
            "id": f"V{i:02}",
            "sessionId": "S01",
            "durationUs": 7500000,
            "gaps": [],
            "links": [{"eventId": "E01", "kind": "sync", "offsetUs": 100}],
        }
        for i in (1, 2)
    ]
    image = io.BytesIO()
    Image.new("RGB", (320, 180), "#76a2bc").save(image, "PNG")
    images = {}
    for i in range(1, scenes + 1):
        key = f"C{i:02}"
        event = r["events"][i - 1]
        event["sceneIds"].append(key)
        r["scenes"].append(
            {
                "id": key,
                "eventId": event["id"],
                "source": "local_snapshot",
                "capturedMs": start + i * 100,
                "imageStatus": "included",
            }
        )
        images[key] = base64.b64encode(image.getvalue()).decode()
    r["exceptions"] = [{"kind": "coverage", "count": None, "reason": "unavailable"}]
    r["totals"] = {
        k: len(r[k])
        for k in ["files", "scenes", "events", "apps", "sessions", "recordings", "exceptions"]
    }
    r["totals"].update(images=scenes, workMs=2000, pauseMs=200, gapMs=0, excluded=0)
    r.update(
        scope="limited", disclosures={"includeImages": True, "includeApps": True, "showAppNames": False}
    )
    return r, images


class ReconciliationTest(unittest.TestCase):
    def test_missing_source_event_is_a_failure(self):
        from unittest.mock import patch

        import layout

        report, images = full_sample("en")
        parts = layout.rows(report, "0" * 64)
        parts["events"].pop()
        with (
            patch("layout.rows", return_value=parts),
            self.assertRaisesRegex(ValueError, "layout_mismatch"),
        ):
            render(report, images)

    def test_missing_measurement_is_a_failure(self):
        from unittest.mock import patch

        import layout

        report, images = full_sample("en")
        plan = layout.plan_layout

        def drop(*args):
            pages = plan(*args)
            event = next(row for page in pages for row in page if row.section == "events")
            event.cells[4].clear()
            return pages

        with patch("layout.plan_layout", drop), self.assertRaisesRegex(ValueError, "layout_mismatch"):
            render(report, images)

class CalendarAndCoverageTest(unittest.TestCase):
    def test_dst_utc_scene_day_and_overlap(self):
        from sections import rows

        r, _ = full_sample("en")
        r["timeZone"] = "America/New_York"
        r["intervals"] = [dict(sessionId="S01", startMs=1741496400000, endMs=1741579200000, kind="running")]
        r["scenes"][0].update(capturedMs=None, capturedDayUtc="2025-03-09")
        r["recordings"] = [
            dict(id="V01", sessionId="S01", startedUs=1000, durationUs=2000, gaps=[], links=[]),
            dict(id="V02", sessionId="S01", startedUs=2000, durationUs=2000, gaps=[dict(startUs=1600,endUs=2000)], links=[]),
        ]
        table = rows(r, "0" * 64)
        self.assertIn("2025-03-09 UTC", table["scenes"][0])
        self.assertTrue(any(d[1] == "23:00:00" for d in table["days"]))
        self.assertTrue(any("00:00:00.002600" in d[0] for d in table["overview"]))

    def test_local_qr(self):
        from worker import run

        result = run("qr", {"text": "https://example.org/" + "A"*22})
        self.assertTrue(result["image"].startswith("iVBOR"))


class SubmissionTimeTest(unittest.TestCase):
    def test_elapsed_time_preserves_subseconds_and_long_hours(self):
        from sections import elapsed
        self.assertEqual(elapsed(None), "?")
        self.assertEqual(elapsed(0), "00:00:00")
        self.assertEqual(elapsed(3300000), "00:55:00")
        self.assertEqual(elapsed(90000001), "25:00:00.001")
        self.assertEqual(elapsed(4500000000, 1000000), "01:15:00")
        self.assertEqual(elapsed(2600, 1000000), "00:00:00.002600")
        self.assertEqual(elapsed(-1, 1000000), "-00:00:00.000001")
