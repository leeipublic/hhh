from io import BytesIO
from pyhanko.pdf_utils import embed
from pyhanko.pdf_utils.incremental_writer import IncrementalPdfFileWriter


def attach(document: bytes, record: bytes) -> bytes:
    writer = IncrementalPdfFileWriter(BytesIO(document))
    # Our reader accepts unfiltered, bounded attachments only.
    blob = embed.EmbeddedFileObject.from_file_data(
        writer,
        record,
        compress=False,
        mime_type="application/json",
    )
    embed.embed_file(writer, embed.FileSpec(file_spec_string="record.json", embedded_data=blob))
    output = BytesIO()
    writer.write(output)
    return output.getvalue()
