import unittest

from layout import render
from signing import sign
from test_smoke import sample
from validation import verify


class SigningTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.draft, _ = render(sample(), {})
        cls.signed = sign(cls.draft)

    def test_reissued_copy(self):
        reissued = sign(self.draft)
        self.assertNotEqual(self.signed, reissued)
        for data in (reissued, self.signed):
            self.assertEqual(
                verify(data),
                {
                    "signature": "intact",
                    "attachment": "match",
                    "trust": "self_signed",
                    "reportId": "A" * 22,
                },
            )

    def test_unsigned(self):
        self.assertEqual(verify(self.draft)["signature"], "missing")

    def test_appended(self):
        self.assertEqual(verify(self.signed + b"\n%extra\n")["signature"], "changed")

    def test_mutated(self):
        mutated = self.signed.replace(b"AAAA", b"ABAA", 1)
        self.assertNotEqual(mutated, self.signed)
        self.assertNotEqual(verify(mutated)["signature"], "intact")

    def test_re_signed_attachment_disagreement(self):
        replaced = self.draft.replace(b'"sessions":1', b'"sessions":2')
        self.assertNotEqual(replaced, self.draft)
        self.assertEqual(verify(sign(replaced))["attachment"], "mismatch")

    def test_digest_visible_in_body(self):
        from validation import visible_report

        self.assertFalse(visible_report(self.signed, "A" * 22, "f" * 64))

    def test_active_document_rejected(self):
        from io import BytesIO

        from pyhanko.pdf_utils import generic
        from pyhanko.pdf_utils.incremental_writer import IncrementalPdfFileWriter

        writer = IncrementalPdfFileWriter(BytesIO(self.draft))
        writer.root["/OpenAction"] = generic.DictionaryObject()
        writer.update_root()
        updated = BytesIO()
        writer.write(updated)
        self.assertEqual(verify(sign(updated.getvalue()))["signature"], "unsupported")

    def test_unknown_fields_are_unsupported(self):
        report = sample()
        report["extra"] = "unsupported"
        draft, _ = render(report, {})
        self.assertEqual(verify(sign(draft))["signature"], "unsupported")
