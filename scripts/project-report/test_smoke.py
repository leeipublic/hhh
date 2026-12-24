import base64
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


def sample(count=1, locale="en"):
    start = 1735689600000
    return {
        "schema": "project-report/1",
        "reportId": "A" * 22,
        "appVersion": "1.0",
        "layoutVersion": "1",
        "locale": locale,
        "timeZone": "+09:00",
        "cutoffMs": start + 200000,
        "issuedMs": start + 300000,
        "projectLabel": "바다 海邊 海辺 Étude",
        "creatorLabel": None,
        "scope": "full",
        "disclosures": {"includeImages": False, "includeApps": False, "showAppNames": False},
        "totals": {
            "sessions": count,
            "files": 0,
            "events": 0,
            "scenes": 0,
            "images": 0,
            "apps": 0,
            "recordings": 0,
            "exceptions": 0,
            "workMs": 0,
            "excluded": 0,
            "pauseMs": 0,
            "gapMs": 0,
        },
        "sessions": [
            {
                "id": f"S{i:02}",
                "startMs": start + i * 1000,
                "endMs": start + i * 1000 + 500,
                "endState": "closed",
            }
            for i in range(1, count + 1)
        ],
        "intervals": [],
        "events": [],
        "files": [],
        "apps": [],
        "appIntervals": [],
        "recordings": [],
        "scenes": [],
        "exceptions": [],
    }


def run_worker(command):
    with tempfile.TemporaryDirectory() as directory:
        env = {"HOME": directory, "TMPDIR": directory}
        if "SystemRoot" in os.environ:
            env["SystemRoot"] = os.environ["SystemRoot"]

        def invoke(operation, **payload):
            reply = subprocess.run(
                [*command, operation],
                input=json.dumps(payload).encode(),
                cwd=directory,
                env=env,
                stdout=subprocess.PIPE,
                check=True,
                timeout=60,
            )
            return json.loads(reply.stdout)

        if not invoke("qr", text="sample")["image"].startswith("iVBOR"):
            raise AssertionError("QR failed")
        model = sample(48)
        model["timeZone"] = "Asia/Seoul"
        result = invoke("render", report=model, images={})
        if result["pages"] != 2:
            raise AssertionError(result)
        png = base64.b64decode(invoke("preview", page=2)["image"])
        if not png.startswith(b"\x89PNG"):
            raise AssertionError("preview failed")
        if not invoke("sign")["ok"]:
            raise AssertionError("sign failed")
        verified = invoke("verify")
        if verified != {
            "signature": "intact",
            "attachment": "match",
            "trust": "self_signed",
            "reportId": "A" * 22,
        }:
            raise AssertionError(verified)
        return (Path(directory) / "signed.pdf").read_bytes()


class SmokeTest(unittest.TestCase):
    def test_two_pages_offline(self):
        import pypdfium2 as pdfium

        if sys.platform == "win32":
            data = run_worker([str(Path(__file__).resolve().parents[2] / "target/project-report/hhh-report.exe")])
        else:
            data = run_worker([sys.executable, str(Path(__file__).with_name("worker.py").resolve())])
        with pdfium.PdfDocument(data) as document:
            self.assertEqual(len(document), 2)
            self.assertEqual(document.count_attachments(), 1)
            self.assertEqual(document.get_attachment(0).get_name(), "record.json")
            raw = pdfium.raw
            self.assertEqual(raw.FPDF_GetSignatureCount(document), 1)
            signature = raw.FPDF_GetSignatureObject(document, 0)
            self.assertEqual(raw.FPDFSignatureObj_GetDocMDPPermission(signature), 1)
            self.assertIn(sample()["projectLabel"], document[0].get_textpage().get_text_bounded())
        self.assertIn(b"/Link", data)
