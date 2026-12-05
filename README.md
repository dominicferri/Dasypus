<p align="center">
  <img src="assets/icon-256.png" width="128" height="128" alt="Dasypus icon: an armadillo">
</p>

<h1 align="center">Dasypus</h1>

<p align="center">
  A native macOS cleanup app written in Rust. It shows where your disk space goes,<br>
  lists what you might clear, and moves nothing until you review it.
</p>

<p align="center">
  macOS 12 or later &nbsp;·&nbsp; Apple silicon &nbsp;·&nbsp; MIT license
</p>

<p align="center">
  <a href="https://github.com/dominicferri/Dasypus/actions/workflows/ci.yml"><img src="https://github.com/dominicferri/Dasypus/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
</p>

![The Overview with the storage bar: the Your files part is open under the bar and shows its largest folder](docs/images/storage.png)

## What it does

- **Shows where the space goes.** A storage bar splits the startup disk into macOS, apps, your files, developer tools, device backups, Mail and Messages, caches, the Trash, swap, purgeable space, and System Data. Click any part to see what it holds.

- **Finds items for you to review.** Caches and logs, leftover installers, large files you have not touched in six months, and Cargo and npm build folders. It also finds duplicate files, caches of AI command-line tools, virtual machines and simulator devices.

- **Clears saved terminal chats.** Each saved conversation of 17 command-line AI assistants is one row, and you can move one conversation, one tool's conversations, or all of them. Ten more tools keep their chats in a database, and Dasypus shows those as read-only rows.

- **Removes unused Homebrew items.** Old versions, unused taps, cask records whose app is gone, and formulae nothing depends on.

- **Uninstalls apps cleanly.** An app goes to the Trash with its exact caches and logs. Its settings and data go too, only if you tick the box.

- **Maps any folder.** A treemap draws a folder's contents to scale, and you can open any folder in it.

- **Spots runaway processes.** The System view names any app or system process that kept a processor core busy for the last half minute. It only looks; it never quits anything.

- **Uses the Trash, with one exception.** Files go to the Trash after a review dialog that lists every path, so you can restore anything until you empty the Trash. Homebrew items are the one exception: `brew` uninstalls them, after their own review dialog.

| Overview | Review before anything moves |
| --- | --- |
| ![Overview with the storage bar and its legend](docs/images/overview.png) | ![The review dialog listing the one path that will move](docs/images/review.png) |
| **Caches and logs** | **Build folders** |
| ![Caches and logs list with plain-language explanations](docs/images/caches.png) | ![Cargo target and npm node_modules folders found in projects](docs/images/build-folders.png) |
| **Terminal chats** | **Homebrew** |
| ![Saved conversations grouped by tool, one of them in use and one ticked](docs/images/terminal-chats.png) | ![Homebrew items in groups, with the brew command that removes the selected one](docs/images/homebrew.png) |

## Install

Dasypus runs on Macs with Apple silicon (M1 or later) and macOS 12 or later. It is one self-contained app: nothing else needs to be installed, and it keeps no settings files.

Dasypus is ad-hoc signed, not notarized. The first time you open a copy you downloaded, macOS may say it cannot verify the developer. Open System Settings, then Privacy & Security, and click Open Anyway.

### Download

1. Download `Dasypus-<version>.dmg` from [Releases](https://github.com/dominicferri/Dasypus/releases) and open it.
2. Drag Dasypus onto Applications, or double-click it right in the disk image to run it without installing.

### Build from source

The build needs Rust 1.85 or later (from [rustup](https://rustup.rs)), the Apple silicon target, and the Xcode Command Line Tools for `codesign` and `hdiutil`:

```sh
xcode-select --install
rustup target add aarch64-apple-darwin
git clone https://github.com/dominicferri/Dasypus.git
cd Dasypus
./scripts/build-app.sh      # build/<version>/Dasypus.app
./scripts/build-dmg.sh      # build/<version>/Dasypus-<version>.dmg
```

The app is built for Apple silicon only.

`Dasypus.app/Contents/MacOS/Dasypus --version` prints the version without opening a window.

## Safety model

- **Nothing moves before you review it.** Scans only read. A review dialog lists every path and its size, and nothing moves until you click **Move to Trash**.

- **Files go to the Trash, and you can put them back.** Dasypus never deletes a file, empties the Trash, or falls back to a permanent delete. Put Back works until you empty the Trash.

- **Homebrew is the one exception, and the dialog says so.** Removal runs `brew uninstall`, `brew untap` or `brew cleanup`, and you cannot put the item back. The review dialog shows the commands first.

- **Every item is checked again right before it moves.** Its path must still match the place and shape the scan found, and the file must be the same one. Dasypus skips and reports any item that changed.

- **It never runs as root and never quits an app on its own.** It runs no privileged commands. The only processes it stops are the ones you pick with Quit in AI leftovers, after two confirmations. Close an app before removing its caches or uninstalling it.

[docs/safety.md](docs/safety.md) lists every guard behind these promises, for each kind of item.

## Views

A sidebar lists the views. Lists have a details panel on the right that shows where the item lives, its size, when it last changed, what it is, and what happens when it moves to the Trash. The status bar shows the last result, a progress bar for any running scan, and a Stop button.

- **Overview:** free space, the number of files and folders on the startup disk, the storage bar, and each cleanup area's total with a button to review it.
- **Storage:** the same bar. Click a part to see what it holds, or open one of its folders in the disk map.
- **Caches and logs:** user caches, logs, temporary files and developer caches, which can move to the Trash.
- **Applications:** installed apps. Uninstall moves an app with its caches and logs, and its settings and data only if you tick the box.
- **Installer files:** disk images, packages, restore files and macOS installers in Downloads, Desktop, Documents and a few other folders, which can move to the Trash.
- **Large old files:** files of 1 GB or more unchanged for 180 days, which can move to the Trash.
- **Duplicate files:** files of 1 MB or more with the same contents. Every copy except the oldest can move to the Trash.
- **Build folders:** Cargo `target` and npm `node_modules` folders, which can move to the Trash.
- **Leftovers:** startup items whose program is gone, and data named after apps that are not installed, which can move to the Trash.
- **AI leftovers:** caches of AI command-line tools and data of AI apps that are not installed, which can move to the Trash. A cache whose tool is running stays put and shows the PIDs that use it, which you can quit after two confirmations. The uv cache can be pruned with uv's own command.
- **Terminal chats:** saved conversations, one row each. A conversation that is not in use can move to the Trash.
- **Homebrew:** old versions, unused taps, cask records whose app is gone and formulae nothing depends on, which `brew` uninstalls or cleans up.
- **Virtual machines:** virtual machine bundles and simulator devices, which can move to the Trash, and Docker and OrbStack data, which is only shown.
- **Disk map:** any folder drawn to scale. Ticked items that are not protected can move to the Trash.
- **System:** processor, memory, disk use, uptime, and a check for busy processes. It only reads.
- **Activity:** every Trash operation since the app opened, with any failures.

Caches and Applications scan together when the app opens. The other scans wait for a click, because macOS may ask Dasypus for access to Desktop, Documents, and Downloads the first time. Lists can be filtered by name and sorted by name, size, or last change.

[docs/views.md](docs/views.md) gives the full text of each view: every folder it reads, what it leaves out, and what moves with an item.

## Keyboard

| Key | Action |
| --- | --- |
| `Cmd-1` to `Cmd-9`, `Cmd-0` | Switch to one of the first ten views, Overview to AI leftovers |
| `Cmd-R` | Scan the current view again |
| `↑` / `↓` | Move through a list |
| `Space` | Select the highlighted item |
| `Cmd`-click | Select a tile on the disk map |
| `Esc` | Close the open storage part, or stop a running scan |

The review dialog lists every path that will move and its size. `Return` and `Esc` both cancel it; only a click on **Move to Trash** proceeds. A Trash operation cannot be stopped, and the window stays open until it finishes.

## Sizes and speed

Sizes are space used on disk (allocated blocks), and a file with several hard links counts once per measured item, as `du` reports. Sparse files count only the blocks they use. APFS clones that share blocks can still be counted more than once.

Scans measure folders on all processor cores and read each folder's entries in bulk with `getattrlistbulk`. A test checks the measured size against `du -sk` on a folder that holds a hard link and a sparse file. **Stop** ends a scan within a moment, and a stopped view stays unscanned until you scan it again.

Dasypus measures 1.52 million entries under `~/.cargo`, `~/.rustup`, `/opt/homebrew` and one projects folder in a median of 5.3 s on a warm cache. Version 0.5.0 took 7.1 s. [ADR-0001](docs/adr/0001-bulk-directory-reads.md) describes the measurement.

## Build and test

```sh
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
./scripts/build-app.sh
```

The build creates `build/<version>/Dasypus.app` from a fresh staging folder, verifies its plist and ad-hoc signature, and checks that the binary contains only `arm64` code. `build-dmg.sh` packs that app with an Applications shortcut and a short read-me into a compressed disk image, then mounts the image read-only to check the signature, the architecture and the version inside it. Both scripts refuse to overwrite an existing build of the same version.

The interface tests run headless through `egui_kittest` and never open a window. Set `DASYPUS_SHOTS=<folder>` to save a PNG of each tested screen; the screenshots on this page come from those tests.

Ten tests do not run by default, because they read real folders on the Mac or move scratch files to the real Trash. [docs/testing.md](docs/testing.md) says what each one does and how to run it.

## Source layout

- `src/entries.rs`: bulk directory reads with an `lstat` fallback
- `src/scanner.rs`: bounded read-only inventories and searches, parallel on-disk sizing, the disk map tree, the item builder that most list scans share, containment, the path check that the move guards share, and identity checks
- `src/layout.rs`: the fixed locations that several scans share, such as `/Applications` and `~/Applications`
- `src/installed_apps.rs`: the installed apps and the bundle IDs they own, for Leftovers and AI leftovers
- `src/trash.rs`: reviewed operations through `NSFileManager.trashItemAtURL`, including the moves of terminal chats, the Finder fallback, and the shared uninstall preview
- `src/leftovers.rs`: startup items whose program is gone, and settings, data, or privileged helpers named after apps that are not installed
- `src/duplicates.rs`: files with the same contents, found by length, a hash of the first 64 KB, then a full hash
- `src/homebrew.rs`: what Homebrew can remove, the protected list, and the reviewed `brew` runs
- `src/ai_leftovers.rs`: caches of AI command-line tools and data of AI apps that are not installed
- `src/terminal_chats.rs`: saved conversations of command-line AI assistants, one description for each tool with the exact path shapes that may move, and the in-use checks
- `src/virtual_machines.rs`: virtual machine bundles, simulator devices, and Docker and OrbStack data
- `src/system.rs`: macOS system metrics, volume use, the storage breakdown, Trash size, and local snapshots
- `src/model.rs`: the item types that the library and the window share, and size formatting
- `src/lib.rs`: the library's module list
- `src/test_support.rs`: the fixture home folder, scratch folders, and the `du` size check that the tests share, in a file that only test builds include
- `src/gui/state.rs`: views, background jobs, selection, review dialogs, and the activity log, independent of drawing
- `src/gui/mod.rs`: window layout, views, dialogs, and headless interface tests
- `src/gui/theme.rs`: colors, fonts, and widget style, frosted or solid
- `src/gui/vibrancy.rs`: the blurred backdrop behind the window
- `src/gui/treemap.rs`: squarified treemap layout for the disk map
- `src/main.rs`: command-line flags and window setup
- `docs/adr/`: one record for each design decision. [docs/README.md](docs/README.md) lists them and the other documents.

## Design

The use case diagram shows what a Mac user can do in Dasypus, and where Finder and Homebrew come in.

![UML use case diagram: a Mac user sees storage, explores the disk map, watches system status, finds items to clear in nine cleanup views, reads the activity log, and clears selected items (move to Trash, uninstall an app, or remove Homebrew items), each after a review and a check of every item again, with Finder and Homebrew as outside systems.](docs/images/use-cases.png)

The class diagram shows the main types and how a scan result turns into a reviewed move.

![UML class diagram of Dasypus: the window's State starts scans that return a ScanResult of CleanItems, each with a CleanCategory and an optional ItemIdentity, the user confirms a PendingAction, and the trash functions check each item again and return an OperationResult, while terminal chats and Homebrew items have their own types and the window depends on the library, never the reverse.](docs/images/class-model.png)

## Project map

Dasypus has two parts: a library that finds, sizes and guards files, and an egui window that drives it. The window is part of the binary, so the library does not depend on the interface.

### Architecture

`src/main.rs` is the only entry point. It hands everything to the Core layer, which holds both the library and the window. The Vendored node is two one-line stubs in the test fixtures, not borrowed code.

```mermaid
flowchart TD
  L0["Core<br/>19 files"]
  L1["Entry points<br/>1 file"]
  L2["Tooling<br/>2 files"]
  L3["Vendored<br/>2 files"]
  L4["Tests<br/>1 file"]
  L0 -->|10| L4
  L1 -->|2| L0
  L4 -->|1| L0
```

### Dependencies

`src/scanner.rs` is the file that most others depend on. `src/trash.rs` calls the guard and identity functions in `src/scanner.rs` before each move.

11 of 21 files: the most connected ones, test files left out, joined by the 10 strongest of the 49 links between them.

```mermaid
flowchart LR
  subgraph G0["Core"]
    direction TB
    N0["scanner.rs"]
    N1["trash.rs"]
    N2["lib.rs"]
    N3["mod.rs"]
    N4["state.rs"]
    N7["ai_leftovers.rs"]
    N8["terminal_chats.rs"]
    N9["leftovers.rs"]
    N10["duplicates.rs"]
    N11["homebrew.rs"]
    N12["virtual_machines.rs"]
  end
  N1 --> N0
  N2 --> N0
  N3 --> N0
  N4 --> N0
  N7 --> N0
  N8 --> N0
  N9 --> N0
  N10 --> N0
  N11 --> N0
  N12 --> N0
```

[docs/architecture.md](docs/architecture.md) has the rest of the map: what each layer holds, the languages, the history hotspots, and the files that change together.

## Troubleshooting

To carry it on a thumb drive, copy the `.dmg` to the drive and open it on any Apple silicon Mac. A drive formatted as exFAT or FAT32 adds hidden `._` files to an app copied onto it directly; that copy still opens, but the disk image keeps the app exactly as it was signed.

In an iCloud-synced Desktop or Documents folder, macOS can attach `FinderInfo`, `macl`, or provenance attributes after packaging or first launch. A later strict signature check can then report `resource fork, Finder information, or similar detritus not allowed`, while the non-strict check passes.

## Name and prior work

Dasypus was named MacCleanUp before version 0.8.0.

[Mole](https://github.com/tw93/Mole) 1.74.0 (GPL-3.0) supplied the behavior and safety requirements reviewed for this independent implementation. No Mole code is included, and no Mole scripts or binaries are bundled or invoked.

Version 0.9.1 does not implement Mole's Optimize maintenance tasks (it has only the read-only CPU check), Purge, Slim, Touch ID, update, or administrator-only workflows.

## License

MIT
