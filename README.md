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
  <a href="https://github.com/dominicferri/Dasypus/releases/latest"><img src="https://img.shields.io/github/v/release/dominicferri/Dasypus?label=release" alt="Latest release"></a>
  <a href="https://github.com/dominicferri/Dasypus/actions/workflows/ci.yml"><img src="https://github.com/dominicferri/Dasypus/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="MIT license"></a>
</p>

![The Overview with the storage bar: the Your files part is open under the bar and shows its largest folder](docs/images/storage.png)

## What it does

- **Shows where the space goes.** A storage bar splits the startup disk into macOS, apps, your files, developer tools, device backups, Mail and Messages, caches, the Trash, swap, purgeable space, and System Data. Click any part to see what it holds.

- **Finds items for you to review.** Caches and logs, leftover installers, large files you have not touched in six months, and Cargo and npm build folders. It also finds duplicate files, caches of AI command-line tools, virtual machines and simulator devices.

- **Cleans your other drives as well.** The same searches work on any mounted USB drive, memory card, disk image or network share. That means you can find the installer files, large old files, duplicates, build folders and virtual machines sitting on it. What you move goes to that drive's own Trash, so the space doesn't come back until you empty the Trash in Finder.

- **Clears saved terminal chats.** Each saved conversation of 17 command-line AI assistants is one row, and you can move one conversation, one tool's conversations, or all of them. Ten more tools keep their chats in a database, and Dasypus shows those as read-only rows.

- **Removes unused Homebrew items.** Old versions, unused taps, cask records whose app is gone, and formulae nothing depends on.

- **Uninstalls apps cleanly.** An app goes to the Trash with its exact caches and logs. Its settings and data go too, only if you tick the box.

- **Maps any folder.** A treemap draws a folder's contents to scale, and you can open any folder in it.

- **Spots runaway processes.** The System view names any app or system process that kept a processor core busy for the last half minute. It only looks; it never quits anything.

- **Uses the Trash, with two exceptions.** Files go to the Trash after a review dialog that lists every path, so you can restore anything until you empty the Trash. Homebrew items are one exception: `brew` uninstalls them, after their own review dialog. The uv cache is the other, because Prune runs uv's own command.

| Overview | Review before anything moves |
| --- | --- |
| ![Overview with the storage bar and three mounted drives: a Time Machine disk, a network share and a USB drive](docs/images/overview.png) | ![The review dialog listing the one path that will move](docs/images/review.png) |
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

- **Mounted drives have a Trash of their own.** An item you move from a drive lands in that drive's Trash. Some network shares don't have one, so there the item stays where it is and the result tells you why. Before each move Dasypus checks that the same drive is still connected. A read-only drive or a Time Machine disk can be looked through, but nothing on it can be ticked.

- **Homebrew and Prune are the two exceptions, and each dialog says so.** Removal runs `brew uninstall`, `brew untap` or `brew cleanup`, and Prune runs `uv cache prune`. You cannot put those items back. The review dialog shows the command first.

- **Every item is checked again right before it moves.** Its path must still match the place and shape the scan found, and the file must be the same one. Dasypus skips and reports any item that changed.

- **It asks for Touch ID or your password at launch.** This lock only confirms that it is you; it gives Dasypus no extra rights. When macOS has not given Dasypus Full Disk Access, Overview says so and opens the right page in System Settings. Only you can turn it on there.

- **It never runs as root and never quits an app on its own.** It runs no privileged commands. When a Homebrew uninstall needs `sudo`, Dasypus asks for your password or Touch ID for brew and does not keep it. The only processes it stops are the ones you pick with Quit in AI leftovers, after two confirmations. Close an app before removing its caches or uninstalling it.

[docs/safety.md](docs/safety.md) lists every guard behind these promises, for each kind of item.

## Views

A sidebar lists the views. Lists have a details panel on the right that shows where the item lives, its size, when it last changed, what it is, and what happens when it moves to the Trash. The status bar shows the last result, a progress bar for any running scan, and a Stop button.

- **Overview:** free space, the number of files and folders on the startup disk, the storage bar, the mounted drives, and each cleanup area's total with a button to review it.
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
- **Disk map:** any folder or mounted drive drawn to scale. Ticked items that are not protected can move to the Trash.
- **System:** processor, memory, disk use, mounted drives, uptime, and a check for busy processes. It only reads.
- **Activity:** every move, uninstall, prune and quit since the app opened, with any failures.

Installer files, Large old files, Duplicate files, Build folders and Virtual machines have a **Look in** menu. It lists your home folder and every mounted drive. Each view looks in one place at a time, so a slow drive doesn't hold up the rest. A drive isn't read until you scan it. Duplicate files compares a drive only with itself and never with your Mac, because the second copy on a drive is often your backup.

![The Installer files view looking in a drive named Work, with four installers found and one ticked](docs/images/drives.png)

Caches and Applications scan together when the app opens. The other scans wait for a click, because macOS may ask Dasypus for access to Desktop, Documents, and Downloads the first time. Lists can be filtered by name and sorted by name, size, or last change.

[docs/views.md](docs/views.md) gives the full text of each view: every folder it reads, what it leaves out, and what moves with an item.

## Keyboard

| Key | Action |
| --- | --- |
| `Cmd-1` to `Cmd-9`, `Cmd-0` | Switch to one of the first ten views, Overview to AI leftovers |
| `Cmd-R` | Scan the current view again |
| `↑` / `↓` | Move through a list |
| `Space` | Select the highlighted item |
| `Tab`, then `Space` or `Return` | Go to the next view, button or tick box, then press it |
| `Cmd`-click | Select a tile on the disk map |
| `Esc` | Leave a filter or path field, close the open storage part, or stop a running scan |
| `Cmd-W` | Close the window and quit |
| `Cmd-M` | Minimize the window |

The review dialog lists every path that will move and its size. `Return` and `Esc` both cancel it; only a click on **Move to Trash** proceeds. A Trash operation cannot be stopped, so if you close or quit Dasypus while one runs, it finishes the move first and then closes. If something failed, the window stays open so you can read what happened.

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

The interface tests run headless through `egui_kittest` and never open a window. Set `DASYPUS_SHOTS=<folder>` to save a PNG of each tested screen; the screenshots on this page were made the same way.

Thirteen tests do not run by default, because they read real folders on the Mac or move scratch files to the real Trash. [docs/testing.md](docs/testing.md) says what each one does and how to run it.

## Source layout

| Path | Job |
| --- | --- |
| `src/scanner.rs`, `src/entries.rs` | Read-only scans, on-disk sizes, the disk map tree, and the path and identity checks that every move uses |
| `src/drives.rs` | The mounted drives, what a search of one enters, and what always stays on it |
| `src/trash.rs` | The only code that moves anything to the Trash, with the Finder fallback |
| `src/leftovers.rs`, `src/duplicates.rs`, `src/ai_leftovers.rs`, `src/terminal_chats.rs`, `src/virtual_machines.rs`, `src/homebrew.rs` | One file for each of the newer views: what it lists and the exact shapes that may move |
| `src/system.rs` | System status, the storage breakdown, and the list of running processes |
| `src/gui/` | The window: state and background jobs, layout, theme, and the disk map drawing |
| `scripts/` | The app and disk image builds |
| `docs/adr/` | One record for each design decision |

[docs/architecture.md](docs/architecture.md#source-files) lists every source file and its job.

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
  L0["Entry points<br/>1 file"]
  L1["Core<br/>25 files"]
  L2["Tooling<br/>2 files"]
  L3["Vendored<br/>2 files"]
  L4["Tests<br/>3 files"]
  L1 -->|14| L4
  L0 -->|4| L1
  L4 -->|3| L1
  L0 -->|1| L4
```

The number on an arrow is the number of links that go from one layer to the other.

### Dependencies

`src/scanner.rs` is the file that most others depend on. `src/trash.rs` calls the guard and identity functions in `src/scanner.rs` before each move.

11 of 29 files: the most connected ones, test files left out, joined by the 10 strongest of the 62 links between them.

```mermaid
flowchart LR
  subgraph G0["Core"]
    direction TB
    N0["scanner.rs"]
    N1["drives.rs"]
    N2["trash.rs"]
    N3["lib.rs"]
    N4["mod.rs"]
    N5["state.rs"]
    N7["ai_leftovers.rs"]
    N9["system.rs"]
    N10["duplicates.rs"]
    N11["terminal_chats.rs"]
    N12["virtual_machines.rs"]
  end
  N1 --> N0
  N2 --> N0
  N3 --> N0
  N4 --> N0
  N5 --> N0
  N7 --> N0
  N9 --> N0
  N10 --> N0
  N11 --> N0
  N12 --> N0
```

[docs/architecture.md](docs/architecture.md) has the rest of the map: what each layer holds, the languages, the history hotspots, and the files that change together.

## Troubleshooting

- **macOS says it cannot verify the developer.** Open System Settings, then Privacy & Security, and click Open Anyway. Dasypus is ad-hoc signed, not notarized.
- **Carrying it on a thumb drive.** Copy the `.dmg` to the drive and open it on any Apple silicon Mac. A drive formatted as exFAT or FAT32 adds hidden `._` files to an app copied onto it directly; that copy still opens, but the disk image keeps the app exactly as it was signed.
- **A strict signature check fails.** In an iCloud-synced Desktop or Documents folder, macOS can attach `FinderInfo`, `macl`, or provenance attributes after packaging or first launch. A later strict signature check can then report `resource fork, Finder information, or similar detritus not allowed`, while the non-strict check passes.

## Name and prior work

Dasypus was named MacCleanUp before version 0.8.0.

[Mole](https://github.com/tw93/Mole) 1.74.0 (GPL-3.0) supplied the behavior and safety requirements reviewed for this independent implementation. No Mole code is included, and no Mole scripts or binaries are bundled or invoked.

Dasypus does not implement Mole's Optimize maintenance tasks (it has only the read-only CPU check), Purge, Slim, update, or administrator-only workflows. Touch ID guards only the launch, and the password prompt serves only `sudo` for brew.

## License

MIT
