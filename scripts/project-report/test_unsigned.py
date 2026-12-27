import unittest
import io
import json
import pypdfium2 as pdfium
from layout import render
from test_smoke import sample
from validation import PdfFileReader, attachment
from worker import run

class UnsignedTest(unittest.TestCase):
    def test_origin_and_record(self):
        model = sample(48)
        data, count = render(model, {})
        reader = PdfFileReader(io.BytesIO(data))
        self.assertEqual(json.loads(attachment(reader)), model)
        self.assertNotIn("/Perms", reader.root)
        self.assertNotIn("/AcroForm", reader.root)
        with pdfium.PdfDocument(data) as pdf:
            for page in pdf:
                self.assertIn("hhh offline 버전 생성", page.get_textpage().get_text_bounded())

    def test_no_generation(self):
        for cmd in ["qr", "sign"]:
            with self.assertRaises(ValueError):
                run(cmd, {"text":"x"})
