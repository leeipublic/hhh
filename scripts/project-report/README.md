# Project records

Build with CPython 3.12 on macOS arm64. Run `python3 scripts/project-report/build.py --release` before starting a development desktop. The Mac app recording build includes this step. The resulting app runs offline with the packaged interpreter, fonts and licences. The build machine needs access to the pinned packages and font sources. Keep the complete project-report folder, including symlinks.

Run `target/report-build/venv/bin/python -B -m unittest discover -s scripts/project-report` and set `HHH_TEST_REPORT_HELPER` to the absolute helper path when running `cargo test --locked -p hhh-desktop --lib report::`. Inspect the built app with `python3 scripts/project-report/build.py --check-installed /path/to/app/Contents/Resources/project-report/hhh-report`.

The report contains a readable record.json attachment. Content is limited to the selected project, visible evidence and explicit disclosures. Hidden originals, paths, private editor counters and video bytes stay on the device. Send the final PDF SHA-256 separately over a trusted channel. A self-signed document can establish whether its signed bytes changed. It cannot establish authorship, the accuracy of a device clock or whether the original collection was complete. Anyone can create another self-signed PDF.

The packaged receiver uses a native sandbox on macOS arm64 and Windows x64. Do not distribute on another platform without a tested native file and network sandbox.

After building, run `python3 scripts/qa/project-report-check.py --suite submission` on macOS. For a two-way comparison add `--peer /trusted/path/to/another/app/Contents/Resources/project-report/hhh-report`. Both executables run locally. The check creates synthetic Korean and English submissions, compares their visible references and embedded records, and rejects three modified files per language. Use `--output /path/to/new/folder` to keep the two originals.

## Windows x64

Use CPython 3.12 x64 in an x64 MSVC and Windows SDK shell on Windows 10 or later. Run from the repository root. Use a dedicated build tree since a successful build replaces the generated helper folder.

```powershell
py -3.12 -B scripts/project-report/build.py --release
$python = "target/report-build/venv/Scripts/python.exe"
& $python -B -m unittest discover -v -s scripts/project-report
& $python -B scripts/qa/project-report-check.py --suite submission
$env:HHH_TEST_REPORT_HELPER = (Resolve-Path "target/project-report/hhh-report.exe").Path
cargo test --locked -p hhh-desktop --lib report::
```

Package the whole generated `target/project-report` directory under the application's resource directory, including `_internal`, fonts and notices. Recheck the installed executable with `py -3.12 -B scripts/project-report/build.py --check-installed <absolute-path-to-hhh-report.exe>`. Add `--peer <absolute-path-to-hhh-report.exe>` to the submission check to exercise both directions.

Windows verification requires the packaged executable. The broker creates a one-use AppContainer with no capabilities and a read-only copy of the runtime under the request's private temporary directory. The reader gets the selected PDF through a read-only handle and returns a bounded status. It cannot start a child process. The broker checks the token and mitigation before resuming, checks them again in the reader, and removes the temporary profile after the child exits. The verifier fails closed if sandbox setup or teardown fails. A job object terminates the reader if the broker is killed. An interrupted broker may leave temporary files or a one-use profile behind. No installed directory permissions are changed.

The Windows event loop uses an in-process wakeup event so that local signing never needs a TCP socket pair. The Windows test compiles a separate probe in a temporary directory, checks that it cannot read an unrelated synthetic file or write into its runtime, and verifies network isolation against a loopback listener with working host controls. The probe is never bundled.
