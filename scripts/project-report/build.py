"""Build an offline onedir helper. Supply CPython 3.12 on the build machine only."""

import argparse
import importlib.metadata
import os
import shutil
import subprocess
import sys
import sysconfig
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TARGET = HERE.parents[1] / "target"
CACHE = TARGET / "report-build"
WINDOWS = sys.platform == "win32"
EXE = "hhh-report" + (".exe" if WINDOWS else "")
PYTHON = CACHE / "venv" / ("Scripts/python.exe" if WINDOWS else "bin/python")
OUTPUT = TARGET / "project-report"


def bootstrap():
    if sys.version_info[:2] != (3, 12):
        for path in ("python3.12", "/opt/homebrew/opt/python@3.12/bin/python3.12"):
            if shutil.which(path):
                subprocess.run([path, "-B", __file__, *sys.argv[1:]], check=True)
                return
        raise SystemExit("Use a CPython 3.12 interpreter to build the report helper.")
    CACHE.mkdir(parents=True, exist_ok=True)
    if not PYTHON.exists():
        subprocess.run([sys.executable, "-m", "venv", CACHE / "venv"], check=True)
    subprocess.run(
        [
            PYTHON,
            "-m",
            "pip",
            "install",
            "--require-hashes",
            "--only-binary=:all:",
            "-r",
            HERE / "requirements.lock",
        ],
        check=True,
    )
    subprocess.run([PYTHON, "-B", __file__, "--prepared", *sys.argv[1:]], check=True)


def notices():
    destination = CACHE / "licenses"
    destination.mkdir(exist_ok=True)
    prefix = Path(sys.base_prefix) if WINDOWS else Path(sysconfig.get_path("stdlib"))
    shutil.copyfile(prefix / "LICENSE.txt", destination / "Python.txt")
    for package in importlib.metadata.distributions():
        name = package.metadata["Name"]
        for entry in package.files or []:
            if ".." in entry.parts or not any(
                p.lower().startswith(("license", "notice", "copying")) for p in entry.parts
            ):
                continue
            output = destination / name / entry
            output.parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(package.locate_file(entry), output)
    return destination


def package():
    if (HERE / "signing.py").exists():
        raise RuntimeError("Unexpected helper module")
    from fonts.prepare import prepare

    static = prepare(CACHE / "fonts")
    native = []
    if WINDOWS:
        subprocess.run([
            "cl.exe", "/nologo", "/W4", "/WX", "/O2", "/MT", "/EHsc", "/guard:cf",
            "/std:c++17", "/LD", HERE / "receiver.cpp", "advapi32.lib", "userenv.lib",
            "/link", "/guard:cf", "/OUT:receiver.dll",
        ], cwd=CACHE, check=True)
        native = ["--add-binary", f"{CACHE}/receiver.dll:."]
    build = CACHE / "dist"
    subprocess.run(
        [
            sys.executable,
            "-m",
            "PyInstaller",
            "--noconfirm",
            "--onedir",
            *native,
            "--name",
            "hhh-report",
            "--distpath",
            build,
            "--workpath",
            CACHE / "work",
            "--specpath",
            CACHE,
            "--add-data",
            f"{HERE.parents[1]}/contracts/project-report.schema.json:contracts",
            "--add-data",
            f"{static}:fonts",
            "--add-data",
            f"{HERE}/fonts/OFL.txt:fonts",
            "--add-data",
            f"{notices()}:licenses",
            "--exclude-module",
            "pyhanko.sign",
            "--exclude-module",
            "signing",
            "--collect-all",
            "pypdfium2_raw",
            "--collect-data",
            "pypdfium2",
            "--exclude-module",
            "tkinter",
            "--exclude-module",
            "_decimal",
            "--exclude-module",
            "fontTools",
            HERE / "worker.py",
        ],
        env=dict(os.environ, PYINSTALLER_CONFIG_DIR=str(CACHE / "pyinstaller")),
        check=True,
    )
    check(build / "hhh-report" / EXE)
    if OUTPUT.exists():
        shutil.rmtree(OUTPUT)
    (build / "hhh-report").rename(OUTPUT)


def check(executable):
    from test_smoke import run_worker

    run_worker([str(Path(executable).resolve())])
    print("Packaged render, preview and attachment check passed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--release", action="store_true")
    mode.add_argument("--check-installed", nargs="?", const=OUTPUT / EXE)
    mode.add_argument("--prepare", action="store_true")
    parser.add_argument("--prepared", action="store_true", help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.check_installed:
        check(args.check_installed)
    elif not args.prepared:
        bootstrap()
    elif args.release:
        package()
    else:
        from fonts.prepare import prepare

        prepare(CACHE / "fonts")
