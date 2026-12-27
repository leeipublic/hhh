"""Negative tests on the actual packaged Windows sandbox, using synthetic data."""

from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


@unittest.skipUnless(sys.platform == "win32", "Windows AppContainer")
class ReceiverTest(unittest.TestCase):
    def test_report_reply_is_scoped_to_the_exporter(self):
        import json
        from windows_receiver import check

        record = dict(signature="missing", attachment="match", trust="unknown", reportId="A" * 22)

        def reply(**fields):
            return json.dumps({**record, **fields}).encode("ascii")

        self.assertEqual(check(reply(), unsigned_only=True), record)
        # A signed-capable reader also imports unsigned reports. An
        # attachment match is independent of publisher authentication.
        self.assertEqual(check(reply(), unsigned_only=False), record)
        for bad in (reply(signature="intact"), reply(trust="self_signed"),
                    reply(signature="invalid"), reply(reportId="x"),
                    reply(signature="intact", trust="self_signed", reportId=None)):
            with self.assertRaises(ValueError):
                check(bad, unsigned_only=False)
        signed = reply(signature="intact", trust="self_signed")
        self.assertEqual(check(signed, unsigned_only=False)["signature"], "intact")
        with self.assertRaises(ValueError):
            check(signed, unsigned_only=True)
        for bad in (reply(reportId=None), reply(reportId="x"), reply(trust="self_signed"),
                    reply(signature="changed"), reply(extra=True), reply(attachment="mismatch")):
            with self.assertRaises(ValueError):
                check(bad, unsigned_only=True)
        error = reply(signature="unsupported", attachment="unchecked", reportId=None)
        for offline in (True, False):
            self.assertIsNone(check(error, unsigned_only=offline)["reportId"])

    def test_untrusted_document_boundary(self):
        import ctypes
        import msvcrt
        import secrets
        import shutil
        import socket
        from windows_receiver import native

        here = Path(__file__).resolve().parent
        bundle = here.parents[1] / "target/project-report"
        with tempfile.TemporaryDirectory() as directory, socket.socket() as listener:
            root = Path(directory)
            listener.bind(("127.0.0.1", 0))
            listener.listen(1)
            listener.settimeout(2)
            with socket.create_connection(listener.getsockname(), timeout=2):
                listener.accept()[0].close()
            probe = root / "probe.exe"
            subprocess.run([
                "cl.exe", "/nologo", "/W4", "/WX", "/MT", "/EHsc",
                here / "receiver_probe.cpp", "ws2_32.lib", "/link", "/OUT:probe.exe",
            ], cwd=root, check=True)
            # A standalone invocation must not be able to parse stdin.
            bad = subprocess.run([bundle / "hhh-report.exe", "receive"], cwd=root,
                                 input=b"invalid", capture_output=True, timeout=20)
            self.assertNotEqual(bad.returncode, 0)
            from unittest.mock import patch
            with patch.object(sys, "frozen", True, create=True), patch.object(
                sys, "_MEIPASS", str(bundle / "_internal"), create=True
            ):
                api = native()
            self.assertFalse(api.restricted_receiver())
            name = "hhh.qa." + secrets.token_hex(16)
            reader = root / "reader"
            self.assertTrue(api.prepare_receiver(name, str(reader)))
            shutil.copyfile(probe, reader / "hhh-report.exe")
            (root / "unshared").write_bytes(b"private")
            fixture = root / "input"
            fixture.write_bytes(listener.getsockname()[1].to_bytes(2, "little"))
            reply = ctypes.create_string_buffer(1024)
            with fixture.open("rb") as data:
                self.assertEqual(api.run_receiver(
                    name, str(reader), msvcrt.get_osfhandle(data.fileno()), reply, len(reply)
                ), 0)
            read, write, connect = map(int, reply.value.split())
            print("sandbox file read, write, loopback status", read, write, connect)
            self.assertEqual((read, write), (5, 5))
            # Access denied, refused, or silently dropped by Windows network
            # isolation. Require no pending connection and a live host control
            # both before and after, even if Winsock reported a timeout.
            self.assertIn(connect, (10013, 10061, 10060))
            with self.assertRaises(TimeoutError):
                listener.accept()
            with socket.create_connection(listener.getsockname(), timeout=2):
                listener.accept()[0].close()
