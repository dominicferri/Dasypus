# Architecture

This page is the full project map. It has the two diagrams from the main README, and the tables of languages, history hotspots and files that change together. The numbers are for the commit the page was last made from.

<!-- diagrams:start -->
## Project map

Dasypus has two parts: a library that finds, sizes and guards files, and an egui window that drives it. The window is part of the binary, so the library does not depend on the interface.

- src/scanner.rs has the most incoming links, 13, and src/model.rs has 10. src/scanner.rs holds the shared path check, the identity checks and the guards for the older views, and src/trash.rs runs them before every move.
- Only src/trash.rs moves anything to the Trash. The window reaches it through accept_confirmation in src/gui/state.rs.
- Version 0.7.0 added one file for each new view. src/trash.rs calls the guard in four of them before a move. The fifth, src/homebrew.rs, moves nothing to the Trash: it runs brew, and it checks each item again before the run.
- src/gui/mod.rs is the largest file and the most changed, at 7,743 lines and 43 commits.

### Architecture

src/main.rs is the only entry point. It hands everything to the Core layer, which holds both the library and the window. Tests is two files. src/test_support.rs has the shared helpers of the test modules inside the Core files, and only test builds include it. tests/macos_app.rs asks macOS for a real quit. Tooling is the two build scripts. The two Vendored files are not borrowed code. They are one-line stubs in the test fixture's node_modules folders, so the build-folder search has something to find.

```mermaid
flowchart TD
  L0["Entry points<br/>1 file"]
  L1["Core<br/>21 files"]
  L2["Tooling<br/>2 files"]
  L3["Vendored<br/>2 files"]
  L4["Tests<br/>2 files"]
  L1 -->|10| L4
  L0 -->|4| L1
  L4 -->|2| L1
```

### Dependencies

src/scanner.rs is the file that most others depend on. src/trash.rs calls the guard and identity functions in src/scanner.rs before each move.

11 of 24 files: the most connected ones, test files left out, joined by the 10 strongest of the 53 links between them.

```mermaid
flowchart LR
  subgraph G1["Core"]
    direction TB
    N0["scanner.rs"]
    N1["trash.rs"]
    N2["lib.rs"]
    N3["ai_leftovers.rs"]
    N4["mod.rs"]
    N5["state.rs"]
    N8["system.rs"]
    N9["terminal_chats.rs"]
    N10["homebrew.rs"]
    N11["leftovers.rs"]
    N12["duplicates.rs"]
  end
  N1 --> N0
  N2 --> N0
  N3 --> N0
  N4 --> N0
  N5 --> N0
  N8 --> N0
  N9 --> N0
  N10 --> N0
  N11 --> N0
  N12 --> N0
```

### Composition

The table lists the eight languages with the most lines, so its rows add up to fewer files than the total. The other five files are three property lists and two JavaScript stubs, all in the test fixtures.

96 files, 37549 lines.

| Language | Files | Lines |
|---|---:|---:|
| Rust | 24 | 29855 |
| Lockfile | 1 | 4711 |
| Docs | 24 | 1154 |
| JSON | 3 | 982 |
| Other | 34 | 609 |
| Shell | 2 | 153 |
| TOML | 2 | 50 |
| YAML | 1 | 21 |

### History

The history is short, and its dates are in UTC, so the last commit shows as 2026-12-23. scripts/build-app.sh changes with the source files because each release raises its version number, not because the code depends on it.

89 commits, 2026-11-23 to 2026-12-23.

| Hotspot | Commits | Lines |
|---|---:|---:|
| `src/gui/mod.rs` | 43 | 7743 |
| `src/gui/state.rs` | 35 | 4156 |
| `src/scanner.rs` | 22 | 2781 |
| `src/homebrew.rs` | 15 | 3211 |
| `src/ai_leftovers.rs` | 18 | 2568 |
| `src/terminal_chats.rs` | 11 | 3097 |
| `src/trash.rs` | 22 | 1312 |
| `src/system.rs` | 19 | 1099 |

| Changed together | Commits | Linked in code |
|---|---:|---|
| `src/gui/mod.rs` + `src/gui/state.rs` | 30 | yes |
| `src/gui/mod.rs` + `src/system.rs` | 16 | yes |
| `src/scanner.rs` + `src/trash.rs` | 15 | yes |
| `src/gui/state.rs` + `src/scanner.rs` | 14 | yes |
| `src/gui/state.rs` + `src/system.rs` | 14 | yes |
| `src/gui/state.rs` + `src/trash.rs` | 14 | yes |
| `src/gui/mod.rs` + `src/trash.rs` | 13 | yes |
| `scripts/build-app.sh` + `src/gui/mod.rs` | 12 | no |

<!-- diagrams:end -->

## Source files

- `src/entries.rs`: bulk directory reads with an `lstat` fallback
- `src/scanner.rs`: bounded read-only inventories and searches, parallel on-disk sizing, the disk map tree, the item builder that most list scans share, containment, the path check that the move guards share, and identity checks
- `src/layout.rs`: the fixed locations that several scans share, such as `/Applications` and `~/Applications`
- `src/installed_apps.rs`: the installed apps and the bundle IDs they own, for Leftovers and AI leftovers
- `src/drives.rs`: the mounted drives, what a search of a drive enters, and what always stays on one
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
- `src/test_drive.rs`: small disk images that stand in for a drive in the tests
- `src/gui/state.rs`: views, background jobs, selection, review dialogs, and the activity log, independent of drawing
- `src/gui/state/drives.rs`: the drive list in the state, the place each view looks in, and what happens when a drive goes away
- `src/gui/mod.rs`: window layout, views, dialogs, and headless interface tests
- `src/gui/drives.rs`: the Look in menu, the list of drives, and the drive buttons of the disk map
- `src/gui/theme.rs`: colors, fonts, and widget style, frosted or solid
- `src/gui/vibrancy.rs`: the blurred backdrop behind the window
- `src/gui/treemap.rs`: squarified treemap layout for the disk map
- `src/app_lock.rs`: the macOS prompt that unlocks Dasypus with Touch ID, an Apple Watch, or the login password
- `src/macos_app.rs`: the answer to macOS when it asks the app to quit, and the File and Window menus
- `src/main.rs`: command-line flags and window setup
- `docs/adr/`: one record for each design decision. [README.md](README.md) lists them and the other documents.
