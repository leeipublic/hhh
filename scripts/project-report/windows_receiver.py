"""Broker for one packaged verification. Never import a document parser here."""

import ctypes
import json
import msvcrt
import os
from pathlib import Path
import re
import secrets
import shutil
import sys
import tempfile
from ctypes import wintypes


def native():
    if sys.platform != "win32" or not getattr(sys, "frozen", False):
        raise PermissionError()
    lib = ctypes.WinDLL(str(Path(sys._MEIPASS) / "receiver.dll"))
    lib.prepare_receiver.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
    lib.prepare_receiver.restype = wintypes.BOOL
    lib.run_receiver.argtypes = [
        wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD
    ]
    lib.run_receiver.restype = wintypes.DWORD
    lib.restricted_receiver.argtypes = []
    lib.restricted_receiver.restype = wintypes.BOOL
    return lib


def copy_runtime(source, target):
    # Copy only the immutable installed runtime, never the working folder.
    target.mkdir()
    for item in source.iterdir():
        if item.lstat().st_file_attributes & 0x400:  # FILE_ATTRIBUTE_REPARSE_POINT
            raise PermissionError()
        dest = target / item.name
        if item.is_dir():
            copy_runtime(item, dest)
        else:
            shutil.copyfile(item, dest)


def check(reply):
    status = json.loads(reply.decode("ascii"))
    if set(status) != {"signature", "attachment", "trust", "reportId"}:
        raise ValueError()
    if status["signature"] == "intact":
        if status["attachment"] != "match" or status["trust"] != "self_signed":
            raise ValueError()
        if not re.fullmatch(r"[A-Za-z0-9_-]{22}", status["reportId"]):
            raise ValueError()
    elif (status["signature"] not in {"unreadable", "invalid", "unsupported", "changed", "missing"}
          or status["attachment"] not in {"unchecked", "mismatch"}
          or status["trust"] != "unknown" or status["reportId"] is not None):
        raise ValueError()
    return status


def broker():
    api = native()
    name = "hhh.pdf." + secrets.token_hex(16)
    with open("signed.pdf", "rb") as pdf, tempfile.TemporaryDirectory(dir=".") as scratch:
        runtime = str(Path(scratch).resolve() / "reader")
        if not api.prepare_receiver(name, runtime):
            raise PermissionError()
        shutil.copyfile(sys.executable, Path(runtime) / "hhh-report.exe")
        copy_runtime(Path(sys._MEIPASS), Path(runtime) / "_internal")
        buffer = ctypes.create_string_buffer(1024)
        if api.run_receiver(name, runtime, msvcrt.get_osfhandle(pdf.fileno()), buffer, len(buffer)):
            raise PermissionError()
        return check(buffer.value)


def receive():
    if not native().restricted_receiver():
        raise PermissionError()
    from validation import MAX_FILE, verify

    if os.fstat(sys.stdin.fileno()).st_size > MAX_FILE:
        raise ValueError()
    msvcrt.setmode(sys.stdin.fileno(), os.O_BINARY)
    data = sys.stdin.buffer.read(MAX_FILE + 1)
    if len(data) > MAX_FILE:
        raise ValueError()
    return verify(data)
