<p align="center">
  <img src="assets/icon-256.png" width="128" height="128" alt="Dasypus icon: an armadillo">
</p>

<h1 align="center">Dasypus</h1>

<p align="center">
  A native macOS cleanup app written in Rust. It shows where your disk space goes,<br>
  finds what is safe to clear, and moves nothing until you review it.
</p>

<p align="center">
  macOS 12 or later &nbsp;·&nbsp; Apple silicon &nbsp;·&nbsp; MIT license
</p>

Dasypus was named MacCleanUp before version 0.8.0.

![The Overview with the storage bar: the Your files part is open under the bar and shows its largest folder](docs/images/storage.png)

## What it does

- **Shows where the space goes.** A storage bar splits the startup disk into macOS, apps, your files, developer tools, device backups, Mail and Messages, caches, the Trash, swap, purgeable space, and System Data. Click any part to see what it holds.
- **Finds what is safe to clear.** Caches and logs, leftover installers, large files you have not touched in six months, and Cargo and npm build folders. It also finds duplicate files, caches of AI command-line tools, virtual machines and simulator devices.
- **Clears saved terminal chats.** Each saved conversation of 17 command-line AI assistants is one row. Move one conversation, one tool's conversations, or all of them. Ten more tools keep their chats in a database, and Dasypus shows those as read-only rows.
- **Removes unused Homebrew items.** Old versions, unused taps, cask records whose app is gone, and formulae nothing depends on. This is a real `brew uninstall`, and the review dialog says so.
- **Uninstalls apps cleanly.** An app goes to the Trash with its exact caches and logs. Its settings and data go too, only if you tick the box.
- **Maps any folder.** A treemap draws a folder's contents to scale, and you can open any folder in it.
- **Spots runaway processes.** The System view names any app or system process that kept a processor core busy for the last half minute. It only looks; it never quits anything.
- **Never deletes files.** Files go to the Trash after a review dialog that lists every path, so you can restore anything until you empty the Trash. Homebrew items are the one exception: `brew` uninstalls them, after their own review dialog.

| Overview | Review before anything moves |
| --- | --- |
| ![Overview with the storage bar and its legend](docs/images/overview.png) | ![The review dialog listing the one path that will move](docs/images/review.png) |
| **Caches and logs** | **Build folders** |
| ![Caches and logs list with plain-language explanations](docs/images/caches.png) | ![Cargo target and npm node_modules folders found in projects](docs/images/build-folders.png) |
| **Terminal chats** | **Homebrew** |
| ![Saved conversations grouped by tool, one of them in use and one ticked](docs/images/terminal-chats.png) | ![Homebrew items in groups, with the brew command that removes the selected one](docs/images/homebrew.png) |

## Numbers

| Metric | Value | How to check | Date |
| --- | --- | --- | --- |
| Tests that pass | 170 | `cargo test --locked` | 2026-12-04 |
| Tests ignored by default | 10 | `cargo test --locked` | 2026-12-04 |
| Lines of Rust | 20,675 | `git ls-files -z '*.rs' \| xargs -0 awk '1' \| wc -l` | 2026-12-04 |
| Time to measure 1.52 million entries, warm cache | 5.3 s (7.1 s in 0.5.0) | `docs/adr/0001-bulk-directory-reads.md` | 2026-12-03 |

## Install

Dasypus runs on Macs with Apple silicon (M1 or later) and macOS 12 or later. It is one self-contained app: nothing else needs to be installed, and it keeps no settings files.

### Download

1. Download `Dasypus-<version>.dmg` from [Releases](https://github.com/dominicferri/Dasypus/releases) and open it.
2. Drag Dasypus onto Applications, or double-click it right in the disk image to run it without installing.

To carry it on a thumb drive, copy the `.dmg` to the drive and open it on any Apple silicon Mac. A drive formatted as exFAT or FAT32 adds hidden `._` files to an app copied onto it directly; that copy still opens, but the disk image keeps the app exactly as it was signed.

Dasypus is ad-hoc signed, not notarized. The first time you open a copy you downloaded, macOS may say it cannot verify the developer. Open System Settings, then Privacy & Security, and click Open Anyway.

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

The app is built for Apple silicon only. macOS 27 warns that apps carrying Intel code will not open in macOS 28, and every Mac that runs macOS 28 has Apple silicon.

`Dasypus.app/Contents/MacOS/Dasypus --version` prints the version without opening a window.

## Views

A sidebar lists the views. Lists have a details panel on the right that shows where the item lives, its size, when it last changed, what it is, and what happens when it moves to the Trash. The status bar shows the last result, a progress bar for any running scan, and a Stop button.

- **Overview:** free space, and a storage bar. At launch the bar shows macOS (the System, Preboot, Recovery and Update volumes), Applications, Caches and logs, Swap and sleep image (the VM volume), and Purgeable space (Time Machine local snapshots and other space macOS frees by itself). **Measure your files and more** adds Your files (Desktop, Documents, Downloads, Movies, Music, Public, and Pictures without the Photos library), Developer tools (`~/Library/Developer`, `.cargo`, `.rustup`, `.npm`, and Homebrew, without the caches already listed), iPhone and iPad backups, Mail and Messages, and the Trash. The rest is System Data and other files. A part that macOS does not let Dasypus read is left out and named under the bar; Full Disk Access includes it. Below the bar, each cleanup area has its total and a button to review it.
- **Storage:** the same bar and its parts. Click a part on the bar or in the legend, here or in Overview, and its contents open under the bar. Click again or press `Esc` to close it. A part holds: the macOS volumes, the largest apps and caches, the largest folders in Your files and Developer tools (click one to open it in the disk map), each device backup, the items in the Trash, swap in use, and the Time Machine local snapshots by date. System Data has a button that opens your Library in the disk map.
- **Caches and logs:** user caches, logs, temporary files, Xcode DerivedData, Xcode device support files (iOS, watchOS, tvOS, and visionOS), CoreSimulator caches, and the npm download cache. Every item starts unselected.
- **Applications:** apps in `/Applications` and `~/Applications`, including one nested level, with version, bundle ID, size, and last change. The details panel lists exactly what uninstall moves: the app plus its exact bundle-ID cache and log folders. A checkbox, off for every app, also moves the app's settings and data named after its exact bundle ID in `~/Library`: `Application Support/<id>`, `Preferences/<id>.plist`, `Saved Application State/<id>.savedState`, `HTTPStorages/<id>`, and `WebKit/<id>`. The panel lists each of these paths before you tick the box. Documents, containers, group containers, and folders with any other name always stay. Most browsers keep their profiles under another name, so those stay too; Opera keeps its profile in `Application Support/com.operasoftware.Opera`, so for Opera the option moves it. Containers are left out because macOS asks for permission before another app's container can be read or moved.
- **Installer files:** `.dmg`, `.pkg`, `.mpkg`, `.iso`, and `.xip` files, plus `.pkg` and `.mpkg` bundle folders, in `~/Downloads`, `~/Desktop`, `~/Documents`, `~/Public`, `~/Library/Downloads`, and iCloud Drive's Downloads folder, directly or one folder below. The scan also lists `.ipsw` restore files in the same places, and `Install macOS` apps directly inside `/Applications` and `~/Applications`. ZIP archives are not inspected.
- **Large old files:** files that use 1 GB or more on disk and have not changed for 180 days, anywhere in the home folder except `~/Library` and the Trash.
- **Duplicate files:** files of 1 MB or more with the same contents in Desktop, Documents and Downloads. The scan stays out of app bundles, Photos libraries, `.git` folders and build folders, and skips files kept only in iCloud. Dasypus marks the oldest copy in each group Kept, and you cannot tick it.
- **Build folders:** Cargo `target` folders that contain `CACHEDIR.TAG`, and npm `node_modules` folders next to a `package.json`, anywhere in the home folder except `~/Library` and the Trash.
- **Leftovers:** two groups, both unselected. *Startup items, program gone* are launch agents and daemons in `~/Library/LaunchAgents`, `/Library/LaunchAgents`, and `/Library/LaunchDaemons` whose program path macOS reports as not found. A program on a disk that is not connected, or in a folder Dasypus cannot open, is not reported. *Possible leftovers* are entries named after a bundle ID that no installed app uses: in `Application Support`, `Preferences`, `HTTPStorages`, `WebKit`, and `Saved Application State` in `~/Library`, in `/Library/Application Support`, and privileged helpers in `/Library/PrivilegedHelperTools` with their launch daemons. Installed apps are found in `/Applications`, `~/Applications`, and `/Library/Application Support`, including vendor folders, helpers inside app bundles, and the helpers an app declares. A name counts as used when any installed app shares its vendor prefix. Apple names, app-group names of installed apps, and names that code libraries write under their own vendor are never listed. These are guesses from names, and a command-line tool may still use one. Items in `/Library` move through Finder, which asks for an administrator password. A moved startup item that is already running stops at the next restart or log-out.
- **AI leftovers:** caches and temporary folders of AI command-line tools, and the data of AI apps that are not installed. Each row says what rebuilds it. Dasypus never lists settings, sign-in files, memory folders, models or tool folders.
- **Terminal chats:** one row per saved conversation, grouped by tool. The tools whose conversations can move are Claude Code, Codex, Gemini CLI, Antigravity, Cursor agent, Kimi Code, Kimi, Reasonix and Grok. Conversations of Pi, Qwen Code, Continue CLI, GitHub Copilot CLI, OpenHands CLI, Mistral Vibe, Qoder CLI and Codebuff can move too. A conversation moves with every path that belongs to it. Tick one conversation, a whole tool, or Select all. Filter the list by text or age. You cannot tick a conversation that is in use. OpenCode, Crush, cagent, Claude Science, Cursor editor, Kilo Code, Goose, llm, Zed and ZCode keep chats in a database with their settings. Dasypus shows those as read-only rows. Dasypus does not change shared prompt-history files or a tool's own index, so a tool may still list a moved conversation.
- **Homebrew:** `brew cleanup`, taps with nothing installed, cask records whose app is gone, and formulae nothing depends on. Removal runs `brew uninstall`, `brew untap` or `brew cleanup` after a review dialog that shows the commands. It is not a move to the Trash, and you cannot put the item back. You cannot tick pinned items, items on a fixed protected list, or anything another formula needs.
- **Virtual machines:** virtual machine bundles and simulator devices, which can move to the Trash. Dasypus also shows Docker and OrbStack data, and never moves it.
- **Disk map:** the items in a folder drawn to scale, in three ways. A bar on top shows the nine largest items, the smaller ones as one segment, and the free space when the startup disk is open. A treemap below it draws every item as a tile, and a folder's tile shows its largest items inside it, two levels deep. A sortable list is under the map. Click a tile or row for details; double-click a folder, or a tile inside one, to open it. Use Up, **Home**, **Startup disk**, the breadcrumb path, or the path field (`~` is accepted) to move around. Tick items in the list, or Command-click tiles, then choose **Move N items to Trash…** to review them. A folder is measured once with every folder below it, so opening anything inside it needs no new scan. **Measure again** discards the sizes, and a Trash operation takes the moved items out of them. A scan of the startup disk does not enter other disks or disk images; open one under `/Volumes` to measure it.
- **System:** processor, macOS version, memory, startup disk use, load average, and uptime, updated every 2 seconds, plus the size of the Trash and the number of Time Machine local snapshots. If macOS does not let Dasypus read the Trash, the size shows as unavailable, not as zero. A performance check lists any app or system process that averaged 80% or more of one processor core over the last 30 seconds (a result appears after 20 seconds on the page). It only reads CPU time; it never quits or pauses anything.
- **Activity:** every Trash operation since the app opened, with each path that moved and any failures.

Caches and Applications scan together when the app opens. Installer files, Large old files, Duplicate files, Build folders, Disk map, and the storage measurement wait for a click, because they read Desktop, Documents, and Downloads, and macOS may ask Dasypus for access to those folders the first time. Leftovers also waits for a click; it reads only the Library folders named above. The file searches do not open `~/Library`, the Trash, app bundles, or Photos libraries, and do not cross onto other volumes.

Lists can be filtered by name and sorted by name, size, or last change.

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

## Safety model

- No automatic deletion, permanent deletion of files, Trash emptying, or permanent-delete fallback.
- Homebrew items are the only thing that Dasypus removes outside the Trash. `brew` runs with separate arguments and never through a shell. Automatic removal of other formulae is off, and Dasypus never passes `--force` or `--ignore-dependencies`. Before each item, Dasypus reads again what is installed. A removal counts only when its folder is gone.
- A terminal chat, an AI leftover, a virtual machine and a duplicate file each move only when the path matches an exact known shape. Dasypus checks the shape again at move time. It refuses a conversation in use and the kept copy of a duplicate group.
- Scanning and selection happen before an explicit confirmation.
- Cleanup paths must remain inside fixed user-owned roots. Relative paths, `..`, control characters, root directories, and missing paths are rejected.
- Each kind of item has its own guard, checked again just before it moves. Large files and build folders must be inside the home folder, outside `~/Library` and the Trash, and not protected. A build folder must still contain `CACHEDIR.TAG`, or sit next to a `package.json`. App settings and data must be exactly one of the listed names inside the real `~/Library` folder.
- The disk map protects the home folder itself, its standard top-level folders, shell profiles, `.ssh`, `.gnupg`, `.vault`, `~/Library/Keychains`. Outside the home folder it protects everything except items in these places: inside `/Applications` and `/Users/Shared`, two or more levels down in `/Library`, `/opt`, and `/usr/local`, and inside a disk under `/Volumes`. `/Applications/Utilities`, the `/Library` folders `Keychains`, `Security`, `Apple`, `Preferences`, `LaunchDaemons`, and `LaunchAgents`, and any folder that holds the running Dasypus stay protected. A protected item cannot be ticked. The check ignores letter case and resolves links first.
- A bundle ID read from an app's `Info.plist` is used in a path only if it is one plain name: not empty, no `/`, no leading `.`, and no control characters.
- File and parent device/inode identities are captured during scanning and rechecked immediately before each Trash operation, including the caches, logs, and data that uninstall moves with an app. Changed or unknown identities are skipped.
- Directory sizing does not follow symlinks or cross mounted filesystems. Partial sizes, including app sizes, are shown in amber; unavailable bytes are never shown as an empty folder. One unreadable item in a disk map folder is skipped and listed, and the rest of the folder still shows.
- App caches and data stay if the app move fails, or if another unselected installed copy uses the same bundle ID. The uninstall preview and the operation use the same function, so they cannot disagree.
- Trash failures are reported item by item.
- When macOS answers that Dasypus has no permission to move an item, Dasypus asks Finder to move that one item to the Trash. This can happen in a Documents or Desktop folder that cloud sync manages. Finder may ask for an administrator password when the item belongs to another user. Put Back still works. The path goes to the script as an argument, not as script text. The first time, macOS asks whether Dasypus may control Finder. Dasypus never runs itself as root: a move made as root would go to root's Trash, where Put Back does not work.
- Dasypus does not terminate running apps. Close an app before removing its caches or uninstalling it.
- The only other programs Dasypus starts are `tmutil listlocalsnapshots /` and `diskutil apfs list -plist`, which read the snapshot list and the volume sizes, `ps -A -o pid=,time=,comm=`, which reads CPU time for the performance check, `open` and `open -R` for the Finder buttons, `osascript` for the Finder fallback above, and `brew` for the Homebrew view. It runs no shell cleanup scripts and no privileged commands, and it never signals, pauses or quits another process.

## Sizes and speed

Sizes are space used on disk (allocated blocks), and a file with several hard links counts once per measured item, as `du` reports. Sparse files count only the blocks they use. APFS clones that share blocks can still be counted more than once.

Scans measure folders on all processor cores and read each folder's entries in bulk with `getattrlistbulk`. A test checks the measured size against `du -sk` on a folder that holds a hard link and a sparse file. **Stop** ends a scan within a moment, and a stopped view stays unscanned until you scan it again.

## Build and test

```sh
cargo test
cargo clippy --all-targets -- -D warnings
./scripts/build-app.sh
```

The build creates `build/<version>/Dasypus.app` from a fresh staging folder, verifies its plist and ad-hoc signature, and checks that the binary contains only `arm64` code. `build-dmg.sh` packs that app with an Applications shortcut and a short read-me into a compressed disk image, then mounts the image read-only to check the signature, the architecture and the version inside it. Both scripts refuse to overwrite an existing build of the same version.

The interface tests run headless through `egui_kittest` and never open a window. Set `DASYPUS_SHOTS=<folder>` to save a PNG of each tested screen; the screenshots on this page come from those tests.

Ten tests do not run by default. Four read the Mac's Homebrew, AI tool folders, saved conversations, or Desktop, Documents and Downloads. They print counts and sizes and move nothing. Of the other six, one needs a root-owned file that only `sudo` can make, and one reads the real Library folders of the Mac it runs on; the comment above each gives the command that runs it. Three read the folders named in `DASYPUS_BENCH_ROOTS` (separated by `:`) and move nothing: `live_measure` prints the scan time, `live_tree` prints the disk map sizes, and `live_bulk_listing` compares the bulk reads with `lstat`. Run one with `cargo test --release <name> -- --ignored --nocapture`. The last, `disk_items_move`, moves two scratch files from `target/test-scratch` to the real Trash.

In an iCloud-synced Desktop or Documents folder, macOS can attach `FinderInfo`, `macl`, or provenance attributes after packaging or first launch. A later strict signature check can then report `resource fork, Finder information, or similar detritus not allowed`, while the non-strict check passes.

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
- `docs/adr/`: one record for each design decision. [docs/README.md](docs/README.md) lists them.

## Design

The use case diagram shows what a Mac user can do in Dasypus, and where Finder and Homebrew come in.

![UML use case diagram: a Mac user sees storage, explores the disk map, watches system status, finds items to clear in nine cleanup views, reads the activity log, and clears selected items (move to Trash, uninstall an app, or remove Homebrew items), each after a review and a check of every item again, with Finder and Homebrew as outside systems.](docs/images/use-cases.png)

The class diagram shows the main types and how a scan result turns into a reviewed move.

![UML class diagram of Dasypus: the window's State starts scans that return a ScanResult of CleanItems, each with a CleanCategory and an optional ItemIdentity, the user confirms a PendingAction, and the trash functions check each item again and return an OperationResult, while terminal chats and Homebrew items have their own types and the window depends on the library, never the reverse.](docs/images/class-model.png)

<!-- diagrams:start -->
## Project map

Dasypus has two parts: a library that finds, sizes and guards files, and an egui window that drives it. The window is part of the binary, so the library does not depend on the interface.

- src/scanner.rs has the most incoming links, 13, and src/model.rs has 10. src/scanner.rs holds the shared path check, the identity checks and the guards for the older views, and src/trash.rs runs them before every move.
- Only src/trash.rs moves anything to the Trash. The window reaches it through accept_confirmation in src/gui/state.rs.
- Version 0.7.0 added one file for each new view. src/trash.rs calls the guard in four of them before a move. The fifth, src/homebrew.rs, moves nothing to the Trash: it runs brew, and it checks each item again before the run.
- src/gui/mod.rs is the largest file and the most changed, at 5,180 lines and 13 commits.

### Architecture

src/main.rs is the only entry point. It hands everything to the Core layer, which holds both the library and the window. Tests is src/test_support.rs, the shared helpers of the test modules inside the Core files, and only test builds include it. Tooling is the two build scripts. The two Vendored files are not borrowed code. They are one-line stubs in the test fixture's node_modules folders, so the build-folder search has something to find.

```mermaid
flowchart TD
  L0["Core<br/>19 files"]
  L1["Entry points<br/>1 file"]
  L2["Tooling<br/>2 files"]
  L3["Vendored<br/>2 files"]
  L4["Tests<br/>1 file"]
  L0 -->|10| L4
  L1 -->|1| L0
  L4 -->|1| L0
```

### Dependencies

src/scanner.rs is the file that most others depend on. src/trash.rs calls the guard and identity functions in src/scanner.rs before each move.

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
    N11["virtual_machines.rs"]
    N12["homebrew.rs"]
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

### Composition

78 files, 27403 lines.

| Language | Files | Lines |
|---|---:|---:|
| Rust | 21 | 20675 |
| Lockfile | 1 | 4697 |
| JSON | 3 | 982 |
| Docs | 15 | 715 |
| Shell | 2 | 155 |
| Other | 29 | 104 |
| TOML | 1 | 40 |
| YAML | 1 | 21 |

### History

The history is short, and its dates are in UTC, so the last commit shows as 2026-12-05. scripts/build-app.sh changes with the source files because each release raises its version number, not because the code depends on it.

29 commits, 2026-11-23 to 2026-12-05.

| Hotspot | Commits | Lines |
|---|---:|---:|
| `src/gui/mod.rs` | 13 | 5180 |
| `src/gui/state.rs` | 11 | 2445 |
| `src/scanner.rs` | 10 | 2119 |
| `src/terminal_chats.rs` | 7 | 2920 |
| `src/homebrew.rs` | 6 | 2628 |
| `src/system.rs` | 11 | 869 |
| `src/trash.rs` | 11 | 533 |
| `src/ai_leftovers.rs` | 7 | 804 |

| Changed together | Commits | Linked in code |
|---|---:|---|
| `src/gui/mod.rs` + `src/gui/state.rs` | 10 | yes |
| `src/scanner.rs` + `src/trash.rs` | 10 | yes |
| `src/gui/mod.rs` + `src/system.rs` | 8 | yes |
| `src/gui/state.rs` + `src/system.rs` | 8 | yes |
| `src/scanner.rs` + `src/system.rs` | 8 | yes |
| `src/system.rs` + `src/trash.rs` | 8 | no |
| `scripts/build-app.sh` + `src/gui/mod.rs` | 7 | no |
| `scripts/build-app.sh` + `src/gui/state.rs` | 7 | no |

<!-- diagrams:end -->

## Reference

Mole 1.74.0 (GPL-3.0) supplied the behavior and safety requirements reviewed for this independent implementation. No Mole scripts or binaries are bundled or invoked.

Version 0.8.0 does not implement Mole's Optimize maintenance tasks (it has only the read-only CPU check), Purge, Slim, Touch ID, update, or administrator-only workflows.

## License

MIT
