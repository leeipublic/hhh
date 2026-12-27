"""Exercise real packaged helpers in both directions with synthetic records only."""

import argparse
from datetime import datetime, timedelta, timezone
import hashlib
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
WINDOWS = sys.platform == "win32"
ENV = ROOT / "target/report-build/venv" / ("Scripts/python.exe" if WINDOWS else "bin/python")
if ENV.is_file() and Path(sys.prefix) != ENV.parent.parent:
    os.execv(ENV, [str(ENV), "-B", *sys.argv])
if not __debug__:
    raise SystemExit("QA requires Python assertions enabled")

sys.path.insert(0, str(ROOT / "scripts/project-report"))
import pypdfium2 as pdfium
from test_layout import full_sample
from validation import validate_record

MINUTE = 60_000
SCENES = (1, 3, 6, 7, 9, 12, 13, 16, 18, 20, 22, 24)


def at(day, hour):
    return int(datetime(2026, 7, day, hour, tzinfo=timezone(timedelta(hours=9))).timestamp() * 1000)


def poolside(lang):
    report, images = full_sample(lang)
    report.update(
        appVersion="0.1.3", timeZone="Asia/Seoul", reportId=secrets.token_urlsafe(16),
        cutoffMs=at(14, 19), issuedMs=at(14, 20), projectLabel="Poolside · QA", intervals=[],
    )
    times = [at(12, 9), at(13, 10), at(13, 14), at(14, 15)]
    for i, (session, start, minutes) in enumerate(
        zip(report["sessions"], times, [55, 70, 65, 50], strict=True)
    ):
        parts = [("running", 30), ("manual", 10), ("running", 40)] if i == 1 else [("running", minutes)]
        session["startMs"] = start
        for kind, length in parts:
            end = start + length * MINUTE
            report["intervals"].append(dict(sessionId=session["id"], startMs=start, endMs=end, kind=kind))
            start = end
        session["endMs"] = start
    for i, event in enumerate(report["events"]):
        group, step = divmod(i, 6)
        minute = (step + 1) * 6 + (10 if group == 1 and step >= 4 else 0)
        event.update(sessionId=f"S{group + 1:02}", observedMs=times[group] + minute * MINUTE, sceneIds=[])
    for scene, index in zip(report["scenes"], SCENES, strict=True):
        event = report["events"][index - 1]
        scene.update(eventId=event["id"], capturedMs=event["observedMs"])
        event["sceneIds"].append(scene["id"])
    for i, video in enumerate(report["recordings"]):
        video.update(
            sessionId=f"S{2*i + 1:02}", durationUs=(35 + 5*i) * MINUTE * 1000, startedUs=times[2*i] * 1000,
            links=[dict(eventId=report["events"][i*12]["id"], kind="sync", offsetUs=6 * MINUTE * 1000)],
        )
    for i, app in enumerate(report["appIntervals"]):
        app.update(startMs=times[0] + i*5*MINUTE, endMs=times[0] + (i+1)*5*MINUTE)
    report["totals"].update(workMs=240*MINUTE, pauseMs=10*MINUTE)
    validate_record(report)
    return report, images


def inspect(data, pages, report):
    with pdfium.PdfDocument(data) as pdf:
        assert len(pdf) == pages and 0 < pages <= 6
        assert pdf.count_attachments() == 1
        assert json.loads(bytes(pdf.get_attachment(0).get_data())) == report
        body = "\n".join(page.get_textpage().get_text_bounded() for page in pdf)
        for prefix, count in (("F", 2), ("S", 4), ("E", 24), ("A", 3), ("C", 12), ("V", 2)):
            assert all(f"{prefix}{i:02}" in body for i in range(1, count + 1))
        assert "01:15:00" in body and "04:00:00" in body and "00:10:00" in body
        assert b"/Link" in data and "/Users/" not in body and "/private/tmp/" not in body


def exercise(lang, issuer, receiver, output):
    report, images = poolside(lang)
    with tempfile.TemporaryDirectory() as directory:
        def invoke(helper, command, **payload):
            result = subprocess.run(
                [helper, command], cwd=directory,
                env={"HOME": directory, "TMPDIR": directory,
                     **({"SystemRoot": os.environ["SystemRoot"]} if WINDOWS else {})},
                input=json.dumps(payload).encode(), capture_output=True, timeout=90, check=True,
            )
            return json.loads(result.stdout)

        pages = invoke(issuer, "render", report=report, images=images)["pages"]
        (Path(directory) / "draft.pdf").rename(Path(directory) / "signed.pdf")
        path = Path(directory) / "signed.pdf"
        data = path.read_bytes()
        result = invoke(receiver, "verify")
        assert result["signature"] == "missing" and result["attachment"] == "match"
        assert result["reportId"] == report["reportId"]
        inspect(data, pages, report)
        for changed in (
            data + b"!\n", data[:len(data)//2], data[:1000] + bytes([data[1000] ^ 1]) + data[1001:]
        ):
            path.write_bytes(changed)
            assert hashlib.sha256(path.read_bytes()).digest() != hashlib.sha256(data).digest()
            assert invoke(receiver, "verify")["signature"] != "intact"
        if output:
            with (output / f"poolside-{lang}.pdf").open("xb") as handle:
                handle.write(data)
        print(lang, pages, "pages", hashlib.sha256(data).hexdigest(), "attachment checked, 3 SHA-256 mismatches")
    return {k: v for k, v in report.items() if k not in ("reportId", "locale")}


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--suite", choices=["submission"], required=True)
    parser.add_argument("--peer", type=Path, help="Trusted helper from another installed edition")
    parser.add_argument("--output", type=Path, help="New folder for synthetic unsigned PDFs")
    options = parser.parse_args()
    if options.output:
        options.output.mkdir(mode=0o700)
    local = ROOT / "target/project-report" / ("hhh-report.exe" if WINDOWS else "hhh-report")
    peer = options.peer.resolve() if options.peer else local
    ko = exercise("ko", local, peer, options.output)
    en = exercise("en", peer, local, options.output)
    assert ko == en
