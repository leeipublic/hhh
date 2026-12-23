# Project records

Build with CPython 3.12 on macOS arm64. Run `python3 scripts/project-report/build.py --release` before starting a development desktop. The Mac app recording build includes this step. The resulting app runs offline with the packaged interpreter, fonts and licences. The build machine needs access to the pinned packages and font sources. Keep the complete project-report folder, including symlinks.

Run `target/report-build/venv/bin/python -B -m unittest discover -s scripts/project-report` and set `HHH_TEST_REPORT_HELPER` to the absolute helper path when running `cargo test --locked -p hhh-desktop --lib report::`. Inspect the built app with `python3 scripts/project-report/build.py --check-installed /path/to/app/Contents/Resources/project-report/hhh-report`.

The report contains a readable record.json attachment. Content is limited to the selected project, visible evidence and explicit disclosures. Hidden originals, paths, private editor counters and video bytes stay on the device. Send the final PDF SHA-256 separately over a trusted channel. A self-signed document can establish whether its signed bytes changed. It cannot establish authorship, the accuracy of a device clock or whether the original collection was complete. Anyone can create another self-signed PDF.

The current packaged receiver is validated on macOS arm64 only. Do not distribute on another platform without a tested native file and network sandbox.

After building, run `python3 scripts/qa/project-report-check.py --suite submission` on macOS. For a two-way comparison add `--peer /trusted/path/to/another/app/Contents/Resources/project-report/hhh-report`. Both executables run locally. The check creates synthetic Korean and English submissions, compares their visible references and embedded records, and rejects three modified files per language. Use `--output /path/to/new/folder` to keep the two originals.
