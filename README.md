# hhh Offline

*for human, by human, of human*

**hhh helps creators show the work behind a finished piece.** Each *h* stands for *human*.

**hhh Offline is the offline edition of hhh for macOS and Windows.** Work in your usual editor while hhh records changes in a folder you choose. Compare saved versions and export a record as JSON, all on your device. No account or internet connection is required.

## What went into one line of dialogue?

Imagine Mina, a game writer, comparing two drafts of a scene.

| Draft | Dialogue |
| --- | --- |
| First | “She left the light on.” |
| Final | “She left the **porch** light on.” |

The comparison shows six extra characters, including the space. Mina shares the record with a note.

> I tried three ways to say she was waiting for him. Then I realized he’d see the porch light from the road.

The record shows what changed. Mina’s words tell us why it mattered. hhh never scores a creator’s effort by counting characters or minutes.

## What we believe

Creators deserve recognition and fair compensation for their work. We welcome AI as a creative tool. An illustrator might use it to explore how a scene would look under different lighting. We discourage training a model solely on someone else’s finished work to quickly produce close imitations or exact copies.

Creators decide what to share and how to describe their use of AI. Seeing how a piece took shape can help an audience understand the choices behind it. **A record alone cannot prove authorship, time spent, or whether AI was used.**

## Why this edition stays offline

hhh Offline keeps the official app’s local features and leaves out sign-in, publishing, file uploads, and online catalog updates. **The app never sends your files or records to hhh.zone.**

Anyone can inspect and modify this code. A person could change a timestamp in an exported record or modify the app to record a different time. In either case, the JSON could still pass a format check.

We keep publishing to hhh.zone in the official app so the service can check where public records come from and reduce the risk of tampering. With hhh Offline, you decide whether to share an exported file yourself.

## Record your first change

1. Choose **Add folder**, select a project, and exclude any paths you want to leave out. If app activity recording is available, review what it collects before enabling it.
2. Select **Start recording**. Save a supported file, edit it, and save it again. Open the history to compare the two versions.
3. Choose **Export record**. Review the timestamps and measurements in the JSON before sharing it. Keep separate backups of your original files.
4. Closing the window can leave hhh Offline running in the background. Choose **Quit** from the menu bar or system tray to stop it completely.

Changes discovered after a pause are marked as rescans. You can also import older drafts. hhh does not count the gaps between file dates as time spent working.

### Where your records live

| Platform | Data folder |
| --- | --- |
| macOS | `~/Library/Application Support/hhh-offline` |
| Windows | `%LOCALAPPDATA%\hhh-offline` |

hhh Offline uses your operating system’s credential store to manage the encryption keys for local records. It keeps its database and credentials separate from the official app. Losing a key can make your records unrecoverable. Avoid moving or replacing the database by hand.

## Build and run

Install the [Tauri 2 prerequisites](https://v2.tauri.app/start/prerequisites/), Rust 1.100.1, Node.js 24.24.0, and pnpm 10.34.10. Setup may require internet access. Run these commands from the repository root to build the app with its interface bundled locally.

```sh
pnpm install --frozen-lockfile
pnpm -r build
cargo build --locked -p hhh-cli -p hhh-desktop --features custom-protocol
cargo run --locked -p hhh-desktop --features custom-protocol
```

### Try app recording (Apple Silicon)

Standard builds record files only. On **Record running apps**, Settings shows why. To record app names and open time for the sessions you choose, build the local trial on an Apple Silicon Mac:

```sh
scripts/build-mac-app-recording.sh
```

The script builds with the `mac-session-recording` feature and signs the app ad hoc. App recording works only on the macOS build the app was made on. After a macOS update, app recording turns off, the app shows the old and new build numbers, and you need to run the script again. Because the signature changes with each build, macOS may ask again for access to the app's keychain item.

## Verify an exported record

Use the included command-line tool to check a record. If you have both drafts, supply them to check the comparison against the files. Replace the example filenames with your own.

```sh
cargo run --locked -p hhh-cli -- verify record.json
cargo run --locked -p hhh-cli -- verify record.json --before before.docx --after after.docx
```

Read each result. Exit code `0` means no mismatch was found, which includes checks with insufficient evidence or unsupported formats. Exit code `1` indicates a mismatch and `2` indicates an error.

## Contributing

Which part of your creative process would you like someone to see? To [suggest a file format](https://github.com/leeipublic/hhh/issues/new?template=file-format.md) or report a problem, use fictional examples and files made for testing. Keep private drafts and client files out of public issues.

[Contributing guide](CONTRIBUTING.md) · [Record formats and compatibility](contracts/README.md) · [macOS and Windows checks](.github/workflows/offline.yml)

## License

The hhh source code in this repository is licensed under the [Apache License 2.0](LICENSE). When distributing a modified version, include a copy of the license, mark changed files, preserve applicable notices, and clearly identify the distributor. The license does not grant rights to the hhh trademarks or access to the online service.

[Third-party components and distribution notes](THIRD_PARTY.md)
