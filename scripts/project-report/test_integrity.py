import unittest

from layout import render
from test_smoke import sample
from validation import verify


class IntegrityTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.draft, _ = render(sample(), {})

    def test_unsigned(self):
        self.assertEqual(verify(self.draft)["signature"], "missing")
        self.assertEqual(verify(self.draft)["attachment"], "match")

    def test_appended(self):
        self.assertEqual(verify(self.draft + b"extra")["signature"], "changed")

    def test_mutated_attachment(self):
        replaced = self.draft.replace(b'"sessions":1', b'"sessions":2')
        self.assertNotEqual(replaced, self.draft)
        self.assertEqual(verify(replaced)["attachment"], "mismatch")

    def test_digest_visible_in_body(self):
        from validation import visible_report
        self.assertFalse(visible_report(self.draft, "A" * 22, "f" * 64))

    def test_active_document_rejected(self):
        from io import BytesIO

        from pyhanko.pdf_utils import generic
        from pyhanko.pdf_utils.incremental_writer import IncrementalPdfFileWriter

        writer = IncrementalPdfFileWriter(BytesIO(self.draft))
        writer.root["/OpenAction"] = generic.DictionaryObject()
        writer.update_root()
        updated = BytesIO()
        writer.write(updated)
        self.assertEqual(verify(updated.getvalue())["signature"], "unsupported")

    def test_unknown_fields_are_unsupported(self):
        report = sample()
        report["extra"] = "unsupported"
        draft, _ = render(report, {})
        self.assertEqual(verify(draft)["signature"], "unsupported")
