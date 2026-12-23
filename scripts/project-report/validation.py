"""Read-only verification for the restricted document profile emitted by this helper."""

import hashlib
import json
import logging
import re
import sys
from io import BytesIO
from pathlib import Path

import fastjsonschema
import pypdfium2 as pdfium
from cryptography import x509
from pyhanko.pdf_utils import generic
from pyhanko.pdf_utils.reader import PdfFileReader
from pyhanko.sign.fields import MDPPerm
from pyhanko.sign.validation import validate_pdf_signature
from pyhanko_certvalidator import ValidationContext

# A missing trusted issuer is expected for every issuance. Do not log certificate fields.
logging.getLogger("pyhanko").disabled = True
logging.getLogger("pyhanko.sign.validation.generic_cms").disabled = True
MAX_FILE = 512 * 1024 * 1024
MAX_RECORD = 64 * 1024 * 1024
ASSETS = Path(sys._MEIPASS) if getattr(sys, "frozen", False) else Path(__file__).resolve().parents[2]
# Compile only the fixed application contract, never a schema from the received document.
validate_record = fastjsonschema.compile(
    json.loads((ASSETS / "contracts/project-report.schema.json").read_bytes()),
    use_default=False,
    detailed_exceptions=True,
)


def reject_duplicate_fields(pairs):
    obj = dict(pairs)
    if len(obj) != len(pairs):
        raise ValueError("duplicate JSON key")
    return obj


def result(signature, attachment="unchecked", trust="unknown", report_id=None):
    return {"signature": signature, "attachment": attachment, "trust": trust, "reportId": report_id}


def check_objects(root):
    """Only static pages, internal destinations, and one embedded file are supported."""
    pending = [root]
    visited = set()
    embedded = specs = 0
    prohibited = {
        "/OpenAction",
        "/AA",
        "/A",
        "/JS",
        "/JavaScript",
        "/Launch",
        "/URI",
        "/RichMedia",
        "/XFA",
        "/AF",
        "/Collection",
        "/SubmitForm",
        "/GoToR",
    }
    while pending:
        item = pending.pop()
        if isinstance(item, generic.IndirectObject):
            if item.reference in visited:
                continue
            visited.add(item.reference)
            item = item.get_object()
        if isinstance(item, generic.DictionaryObject):
            if prohibited.intersection(item):
                return False
            kind = item.get("/Type")
            if kind == "/Annot" and item.get("/Subtype") not in ("/Link", "/Widget"):
                return False
            if isinstance(item, generic.StreamObject) and "/F" in item:
                return False
            embedded += kind == "/EmbeddedFile"
            specs += kind == "/Filespec"
            pending.extend(item.values())
        elif isinstance(item, generic.ArrayObject):
            pending.extend(list.__iter__(item))
        if len(visited) + len(pending) > 500_000:
            return False
    return embedded == specs == 1


def attachment(reader):
    tree = reader.root["/Names"]["/EmbeddedFiles"]
    items = tree["/Names"]
    if "/Kids" in tree or len(items) != 2 or items[0] != "record.json":
        raise ValueError("attachment count")
    spec = items[1]
    stream = spec["/EF"]["/F"]
    if (
        spec["/F"] != "record.json"
        or set(spec["/EF"]) != {"/F"}
        or stream["/Type"] != "/EmbeddedFile"
        or "/Filter" in stream
        or len(stream.encoded_data) > MAX_RECORD
    ):
        raise ValueError("unsupported attachment")
    return stream.encoded_data


def visible_report(data, report_id, digest):
    # No JavaScript, form environment, external file specs, or attachment extraction.
    with pdfium.PdfDocument(data) as pdf:
        if not len(pdf) or pdf.count_attachments() != 1:
            return False
        if pdf.get_attachment(0).get_name() != "record.json":
            return False
        header = pdf[0].get_textpage().get_text_bounded(left=340, bottom=785, right=565, top=810)
        tail = pdf[len(pdf) - 1].get_textpage().get_text_bounded()
        return report_id == header.strip() and f"record.jsonSHA-256{digest}" in "".join(tail.split())


def verify(data):
    if not data.startswith(b"%PDF-") or len(data) > MAX_FILE:
        return result("unreadable")
    try:
        reader = PdfFileReader(BytesIO(data), strict=True)
        if reader.encrypted:
            return result("unsupported")
        signatures = reader.embedded_signatures
    except Exception:  # noqa: BLE001 - keep parser and path details inside the child
        return result("unreadable")
    if not signatures:
        return result("missing")
    if len(signatures) != 1:
        return result("unsupported")
    sig = signatures[0]
    try:
        if (
            sig.signed_revision != reader.xrefs.total_revisions - 1
            or sig.evaluate_signature_coverage().name != "ENTIRE_FILE"
        ):
            return result("changed")
        if (
            sig.docmdp_level != MDPPerm.NO_CHANGES
            or sig.md_algorithm != "sha256"
            or reader.root["/Perms"].raw_get("/DocMDP") != sig.sig_field.raw_get("/V")
        ):
            return result("unsupported")
        # No OS trust store, network fetches, or user-supplied trust anchors.
        context = ValidationContext(trust_roots=[], allow_fetching=False)
        status = validate_pdf_signature(
            sig, signer_validation_context=context, ts_validation_context=context
        )
        if not status.intact:
            return result("changed")
        if not status.valid or not status.docmdp_ok:
            return result("invalid")
        cert = x509.load_der_x509_certificate(sig.signer_cert.dump())
        cert.verify_directly_issued_by(cert)
    except Exception:  # noqa: BLE001 - keep parser and path details inside the child
        return result("invalid")
    try:
        if not check_objects(reader.root):
            return result("unsupported")
        raw = attachment(reader)
        report = json.loads(raw, object_pairs_hook=reject_duplicate_fields)
        validate_record(report)
        report_id = report["reportId"]
        if report["schema"] != "project-report/1" or not re.fullmatch(r"[A-Za-z0-9_-]{22}", report_id):
            return result("unsupported")
        digest = hashlib.sha256(raw).hexdigest()
        if reader.trailer["/Info"][
            "/Subject"
        ] != f"record.json {report_id} {digest}" or not visible_report(data, report_id, digest):
            return result("invalid", "mismatch")
        return result("intact", "match", "self_signed", report_id)
    except Exception:  # noqa: BLE001 - keep parser and path details inside the child
        return result("unsupported")
