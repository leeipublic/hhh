"""Single request per process. Rust owns a private working directory and the timeout."""

import base64
import io
import json
import logging
import os
import sys
import warnings

logging.disable(logging.CRITICAL)
warnings.filterwarnings("ignore", category=Warning)
sys.dont_write_bytecode = True


def deny_external(event, args):
    if event in (
        "socket.connect",
        "socket.bind",
        "socket.getaddrinfo",
        "socket.sendto",
        "os.system",
        "os.posix_spawn",
        "subprocess.Popen",
        "webbrowser.open",
    ):
        raise PermissionError()


def restrict_receiver():
    if sys.platform == "darwin" and getattr(sys, "frozen", False):
        import ctypes

        sandbox = ctypes.CDLL("/usr/lib/libsandbox.dylib")
        root = json.dumps(os.path.dirname(sys.executable), ensure_ascii=False)
        profile = (
            "(version 1)(allow default)(deny network*)(deny file-write*)"
            "(deny process-exec)(deny file-read-data)"
            '(allow file-read-data (subpath "/System") (subpath "/usr/lib")'
            ' (subpath "/private/var/db/timezone") (literal "/dev/urandom")'
            f" (subpath {root}))"
        ).encode()
        if sandbox.sandbox_init(profile, 0, None):
            raise PermissionError()


def preview(pdf, page):
    import pypdfium2 as pdfium

    output = io.BytesIO()
    with pdfium.PdfDocument(pdf) as doc:
        if type(page) is not int or not 1 <= page <= len(doc):
            raise ValueError()
        sheet = doc[page - 1]
        if max(sheet.get_size()) > 850:
            raise ValueError()
        sheet.render(scale=2).to_pil().save(output, "PNG")
    return {"image": base64.b64encode(output.getvalue()).decode("ascii")}


COMMANDS = frozenset({"render", "preview", "verify"})


def run(command, request):
    if command not in COMMANDS:
        raise ValueError()
    if command == "verify" and sys.platform == "win32":
        from windows_receiver import broker

        return broker(unsigned_only="sign" not in COMMANDS)
    from validation import MAX_FILE, verify

    if command == "render":
        from layout import render

        draft, pages = render(request["report"], request["images"])
        if len(draft) > MAX_FILE:
            raise ValueError()
        with open("draft.pdf", "xb") as out:
            out.write(draft)
        return {"pages": pages}
    with open("signed.pdf" if command == "verify" else "draft.pdf", "rb") as source:
        if os.fstat(source.fileno()).st_size > MAX_FILE:
            raise ValueError()
        data = source.read(MAX_FILE + 1)
    if command == "preview":
        return preview(data, request["page"])
    restrict_receiver()
    return verify(data)


if __name__ == "__main__":
    sys.addaudithook(deny_external)
    try:
        if sys.platform == "win32":
            import windows_loop

            windows_loop.install()
        if sys.platform == "win32" and sys.argv[1:] == ["receive"]:
            from windows_receiver import receive

            print(json.dumps(receive()))
            sys.exit(0)
        if len(sys.argv) != 2 or sys.argv[1] not in COMMANDS:
            raise ValueError()
        raw = sys.stdin.buffer.read(400 * 1024 * 1024 + 1)
        if len(raw) > 400 * 1024 * 1024:
            raise ValueError()
        request = json.loads(raw)
        del raw
        print(json.dumps(run(sys.argv[1], request)))
    except Exception:  # noqa: BLE001 - keep parser and path details inside the child
        print('{"error":"report_failed"}')
        sys.exit(1)
