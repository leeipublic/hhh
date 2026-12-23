# hhh Offline

*for human, by human, of human*

**hhh** helps creators show the work behind a finished piece. **Seeing how a work took shape can build trust, even when no one can prove it was made without AI.**

**hhh Offline** is the open-source edition for macOS and Windows. Work in your usual editor while hhh records changes in a folder you choose. Compare saved versions and export a record as JSON, all on your device. No account or internet connection is required.

[Build and run](#build-and-run) · [Record your first change](#record-your-first-change) · [Supported file formats](#supported-file-formats) · [Verify an exported record](#verify-an-exported-record)

## What we believe

Each **h** stands for *human*. Creators deserve recognition and fair compensation for their work. Imagine an illustrator who spends years making a graphic novel. **We want the process behind that work to be respected as much as the finished pages.**

Now imagine someone else training an AI model solely on the finished pages of that novel, then using it to produce a close imitation or an exact copy in a fraction of the time. **That’s the practice hhh aims to discourage.**

Speed and resemblance alone cannot tell us what a model was trained on or whether anyone copied a work.

Creators choose what to share. They can describe how AI helped them or say, “I made this without AI.” Either way, the statement comes from the creator. **hhh cannot tell for certain whether a work was made with AI.** If a creator says nothing about AI, hhh draws no conclusion. By showing the human creative process, hhh helps audiences judge the value of the work for themselves.

## What can a sketch tell you?

Imagine you’re commissioning a picture book about a child’s first day at school. Two artists each show you a finished illustration. You love both.

Artist A shares only the finished piece. Artist B also shares the original idea, 12 sketches, three layouts they set aside, and revisions spanning 14 days. Beside one sketch, they’ve left a note.

> I wanted the school to feel as big as it did on my first day. So I drew the gates from a six-year-old’s eye level.

Neither artist can prove they worked without AI. Even a detailed history could be fabricated. And Artist A may have put just as much thought into the illustration.

So what did you learn from Artist B? You can follow the shift in perspective from sketch to sketch and see how the gates came to loom over the child. That choice might be what convinces you to trust this artist with your story.

That’s why we’re building hhh. We want creators to be able to show what they contributed and let their audiences and clients decide for themselves what that means to them.

## What went into one line of dialogue?

Imagine Mina, a writer on an open-source game, sharing two drafts of a line from scene 4.

| Draft | Dialogue |
| --- | --- |
| First | “She left the light on.” |
| Final | “She left the **porch** light on.” |

Mina explains why she added that word.

> I tried three ways to say she was waiting for him. Then I realized he’d see the porch light from the road.

The file comparison shows six extra characters, including the space. Mina’s note lets players see the thought behind them. hhh shows the changes without scoring Mina’s effort by character count or time spent in an editor.

Mina can keep writing in her usual editor. With hhh Offline, she can compare the two drafts on her computer and send the exported record to the team herself. She can share the two lines and her note separately.

## Why this edition stays offline

hhh Offline keeps the official app’s local features and leaves out sign-in, publishing, file uploads, and online catalog updates. **The app never sends your files or records to hhh.zone.**

Anyone can inspect and modify this code. A person could change a timestamp in an exported record or modify the app to record a different time. In either case, the JSON could still pass a format check. **A record alone cannot prove authorship, time spent, or whether AI was used.**

We keep publishing to hhh.zone in the official app so the service can check where public records come from and reduce the risk of tampering. With hhh Offline, you decide whether to share an exported file yourself.

<details>
<summary>How Mina could share the same change in the official app</summary>

She could publish the change on the project’s timeline, then return to that entry later to add the two excerpts, a photo of her handwritten notes, or an explanation. Each addition would show when she posted it, without changing the date of the original entry.

From the desktop app’s feed and Creator Zone, Mina could write a project update and link to that entry. She could also edit a post she wrote on the web, replace an attachment, or take the post down. Her unpublished drafts would stay on her device.

**Anyone could read every posted entry and attachment without signing in.** The rest of Mina’s script and any history she chose to keep off the timeline would stay on her device.

On Mina’s work timeline, a player could scan her projects by date and see when she revised scene 4. Selecting that entry would show the two passages she shared, her explanation, and the source of the character count. A separate Updates tab would collect her announcements.

On the hhh website, a player could sign in to follow Mina across projects, cheer for this entry, or ask, “Why did you choose the porch light?” Mina could reply right below the question. Anyone could read the conversation in a browser without installing the app.

On the hhh home page, players who follow both Mina and her game team would see her work once, grouped by project. **Discover** would let them explore how other creators developed a scene, a page, or a design, even before they sign in.

</details>

## Build and run

Install the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/), Rust 1.100.1, Node.js 24.24.0, and pnpm 10.34.10. Setup may require internet access. Run these commands from the repository root to build the app with its interface bundled locally.

```sh
pnpm install --frozen-lockfile
pnpm -r build
cargo build --locked -p hhh-cli -p hhh-desktop --features custom-protocol
cargo run --locked -p hhh-desktop --features custom-protocol
```

### Try app recording (Apple Silicon)

Standard builds record files only. On **Record running apps**, Settings shows why. To record app names and open time for the sessions you choose, run this script on an Apple Silicon Mac to build the local trial.

```sh
scripts/build-mac-app-recording.sh
```

The script builds with the `mac-session-recording` feature and signs the app ad hoc. App recording works only on the macOS build the app was made on. After a macOS update, app recording turns off, the app shows the old and new build numbers, and you need to run the script again. Because the signature changes with each build, macOS may ask again for access to the app's keychain item.

## Record your first change

1. Choose **Add folder**, select a project, and exclude any paths you want to leave out. If app activity recording is available, review what it collects before enabling it.
2. Select **Start recording**. Save a supported file, edit it, and save it again. Open the history to compare the two versions.
3. Choose **Export record**. Review the timestamps and measurements in the JSON before sharing it. Keep separate backups of your original files.
4. Closing the window can leave hhh Offline running in the background. Choose **Quit** from the menu bar or system tray to stop it completely.

Changes discovered after a pause are marked as rescans.

### Import older drafts

Pause live recording, choose **Import past work**, and check the exclusions for your project folder. Imported copies remain local and undated until you choose a work date. Only connect drafts if you know their order. Stopping a batch preserves completed rows. Restarting it scans again and skips matching copies.

Mina could also import drafts she saved years ago. If both drafts survived, hhh could compare them today. With only the final document, it could still record that version and summarize any tracked edits left inside. The gap between file dates would never count as time spent writing.

### Where your records live

| Platform | Data folder |
| --- | --- |
| macOS | `~/Library/Application Support/hhh-offline` |
| Windows | `%LOCALAPPDATA%\hhh-offline` |

hhh Offline uses your operating system’s credential store to manage the encryption keys for local records. It keeps its database and credentials separate from the official app. Losing a key can make your records unrecoverable. Avoid moving or replacing the database by hand.

## Supported file formats

The [format registry](crates/core/src/registry.rs) lists 13 extensions. Seven have [measurement rules](contracts/formats.json). The other six keep version history by default. You can turn on private comparisons for each one.

| Working files | What the folder watcher compares |
| --- | --- |
| DOCX, HWPX | Body text in DOCX and text by section in HWPX |
| PSD, KRA | Layer counts in supported 8-bit PSD files and composite images in KRA files |
| XLSX, PPTX | Worksheet and slide counts, including hidden sheets and slides |
| TSCN | Directly declared nodes. Referenced scenes are never opened. |
| AI | Optional PDF page operations and supported Illustrator layer and subpath data |
| CLIP | Optional layer order, properties and changes in decoded layer images |
| DWG | Optional counts of eight entity types and selected coordinates, radii and angles in supported AC1015, AC1018, AC1021, AC1024, AC1027 and AC1032 drawings |
| BLEND | Optional transforms, mesh totals and comparable vertex positions in supported 64-bit little-endian Blender 3–5 files, including Zstandard and gzip |
| PRPROJ | Optional track settings, clip counts, placement, lengths and source ranges |
| RPP | Optional track and item counts, placement and lengths |

The last six formats keep versions by default. Optional comparisons use the saved file alone. They cannot reconstruct individual gestures or time spent editing. Large, damaged or unfamiliar files may have only partial details. Optional detail input limits are 2 GiB for BLEND, CLIP and PDF-compatible AI, 512 MiB for PRPROJ and 256 MiB for DWG. Decoded BLEND and Premiere XML have the same respective limits, with up to 32 MiB per XML event. CLIP can compare up to 512 MiB of decoded base tiles. The time and memory budgets for individual structures still apply.

For BLEND, matching meshes use up to 240,000 comparison slots per save. Each slot describes one vertex when all positions fit. Larger arrays use consecutive groups of vertices. A change to several vertices in a group counts once for that group. Comparisons require the same mesh name, topology counts and grouping in both saves. The first comparison with an older recording may show only mesh-level changes.

## Track saves from the command line

After building, run these commands from a UTF-8 shell. Choose a local folder outside cloud sync. Stop tracking with Ctrl+C. No account is required.

```sh
cargo run --locked -p hhh-cli -- watch "path/to/folder" --exclude "optional-subfolder"
cargo run --locked -p hhh-cli -- history "path/to/folder"
```

The first scan establishes baselines. The watcher prints new records as JSON lines. After a restart, a changed file is labeled as a rescan. Exclusions persist across restarts and are additive.

The command-line tool and desktop app share the same [local records and credentials](#where-your-records-live).

## Compare local DOCX files

Use two distinct versions in known order. Run these commands in a UTF-8 shell such as PowerShell 7.4+ or Bash. The first command measures the final draft on its own. The second compares it with the earlier draft.

```sh
cargo run --locked -p hhh-cli -- export --after final.docx > single.json
cargo run --locked -p hhh-cli -- export --before draft.docx --after final.docx > change.json
```

## Verify an exported record

Use the included command-line tool to check a record. The first command checks the record alone. The second checks the comparison above against both drafts. Replace the example filenames with your own.

```sh
cargo run --locked -p hhh-cli -- verify change.json
cargo run --locked -p hhh-cli -- verify change.json --before draft.docx --after final.docx
```

Read each result. Exit code `0` means no mismatch was found, which includes checks with insufficient evidence or unsupported formats. Exit code `1` indicates a mismatch and `2` indicates an error.

Only add `--include-fingerprint` to export if you intend to let others test candidate copies. Verify that field separately with `--file final.docx`. The report distinguishes missing evidence from a failed check.

### First experiment

Try the first two changes with the DOCX commands above. For the last two, [import older drafts](#import-older-drafts) in the desktop app. Use invented documents.

| Change | Expected result |
| --- | --- |
| Edit only the document’s title property | Different file fingerprint, unchanged body text |
| Insert one letter in the body | One character added |
| Import only the final file with no tracked changes | One historical entry, amount of change unknown |
| Import an older draft, the final file and an identical copy of that file | Two distinct versions. Compare them once their relationship and order are clear. |

## Why build this in the open?

An editor plugin could export a small record that a game maintainer checks with an independent tool. A publisher could use the same format for a manuscript, or an artist for a character design. Publishing the comparison rules and test cases lets developers check that their tools agree and audit what leaves the creator’s device.

## Run the contract tests

From the repository root, after [building the app](#build-and-run), check the generated files and run the tests with the included [synthetic data](fixtures/contracts/approved-docx.json).

```sh
node contracts/generate.mjs --check
node --test scripts/qa/*.test.mjs
pnpm exec vitest run tests
```

## Contributing

**Which part of your process would you like your audience to see?** As a reader, listener, viewer, or player, what would you love to know about a favorite work? [Open an issue](https://github.com/leeipublic/hhh/issues/new) with a fictional example. Please keep real manuscripts and client files out of public issues.

### Help add a file format

Use the [format proposal template](https://github.com/leeipublic/hhh/issues/new?template=file-format.md) when proposing a file type or improving a comparison. Describe one ordinary edit, what should change in the record, and which backup files to skip. A reproducible example using invented content is enough.

[Contributing guide](CONTRIBUTING.md) · [Record formats and compatibility](contracts/README.md) · [macOS and Windows checks](.github/workflows/offline.yml)

## License

The hhh source code in this repository is licensed under the [Apache License 2.0](LICENSE). When distributing a modified version, include a copy of the license, mark changed files, preserve applicable notices, and clearly identify the distributor. The license does not grant rights to the hhh trademarks or access to the online service.

[Third-party components and distribution notes](THIRD_PARTY.md)

### Experimental local file comparisons

Use `hhh inspect /absolute/folder draft.hwp --before earlier.hwp` for an explicit comparison of two files inside the selected folder. In the desktop app, open the folder’s change history and choose **Closer comparison on this device**. Pause recording first. Enable tracking for other files to add CMC, ASE, ASEPRITE, ORA, HWP, GD, TRES or SKETCH. Their comparisons appear in the other-file history. TXT, MD, PNG and SVG remain available. The six project formats above have separate choices and keep results on the original save row.

Turning off a format clears its comparison basis. To remove prior comparisons, choose **Delete comparisons**, select the disabled format and confirm. File history stays. These measurements are local and excluded from exports. Support is experimental and depends on the file version and save options. A changed container can include metadata or compression differences. Blender block bytes can change even when saving an unedited scene. Compare the results with the authoring application before relying on them.

본 제품은 한컴의 HWP 문서 파일(.hwp) 공개 문서를 참고하여 개발하였습니다.

### Adding a desktop display language

Copy `apps/desktop/locales/en.json` to a new file such as `apps/desktop/locales/de.json`. Set `tag` to `de`, `name` to `Deutsch`, `dir` to `ltr` and `formatLocale` to `de-DE`. Translate every message, keeping parameter names and the plural form `other`. When you add a key, update every installed file. The language menu is generated from valid files.

Run `pnpm locales:check`, `pnpm locales:build` and `node scripts/locales/acceptance.mjs`. If a key, parameter or tag fails validation, fix the JSON source and regenerate. Run `pnpm -r build` and rebuild the native app before checking the language picker, restart and tray menu. Generated files are build output.
