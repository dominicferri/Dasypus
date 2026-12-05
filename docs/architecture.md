# Architecture

This page is the full project map. It has the two diagrams from the main README, and the tables of languages, history hotspots and files that change together. The numbers are for the commit the page was last made from.

<!-- diagrams:start -->
## Project map

Dasypus has two parts: a library that finds, sizes and guards files, and an egui window that drives it. The window is part of the binary, so the library does not depend on the interface.

- src/scanner.rs has the most incoming links, 13, and src/model.rs has 10. src/scanner.rs holds the shared path check, the identity checks and the guards for the older views, and src/trash.rs runs them before every move.
- Only src/trash.rs moves anything to the Trash. The window reaches it through accept_confirmation in src/gui/state.rs.
- Version 0.7.0 added one file for each new view. src/trash.rs calls the guard in four of them before a move. The fifth, src/homebrew.rs, moves nothing to the Trash: it runs brew, and it checks each item again before the run.
- src/gui/mod.rs is the largest file and the most changed, at 5,135 lines and 17 commits.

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
  L1 -->|2| L0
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

### Composition

The table lists the eight languages with the most lines, so its rows add up to fewer files than the total. The other five files are three property lists and two JavaScript stubs, all in the test fixtures.

82 files, 27949 lines.

| Language | Files | Lines |
|---|---:|---:|
| Rust | 21 | 20724 |
| Lockfile | 1 | 4697 |
| JSON | 3 | 982 |
| Docs | 15 | 715 |
| Other | 33 | 601 |
| Shell | 2 | 155 |
| TOML | 1 | 40 |
| YAML | 1 | 21 |

### History

The history is short, and its dates are in UTC, so the last commit shows as 2026-12-05. scripts/build-app.sh changes with the source files because each release raises its version number, not because the code depends on it.

35 commits, 2026-11-23 to 2026-12-05.

| Hotspot | Commits | Lines |
|---|---:|---:|
| `src/gui/mod.rs` | 17 | 5135 |
| `src/gui/state.rs` | 15 | 2520 |
| `src/scanner.rs` | 10 | 2119 |
| `src/terminal_chats.rs` | 7 | 2920 |
| `src/homebrew.rs` | 6 | 2628 |
| `src/system.rs` | 12 | 885 |
| `src/trash.rs` | 11 | 533 |
| `src/ai_leftovers.rs` | 7 | 804 |

| Changed together | Commits | Linked in code |
|---|---:|---|
| `src/gui/mod.rs` + `src/gui/state.rs` | 13 | yes |
| `src/scanner.rs` + `src/trash.rs` | 10 | yes |
| `src/gui/mod.rs` + `src/system.rs` | 9 | yes |
| `src/gui/state.rs` + `src/system.rs` | 8 | yes |
| `src/scanner.rs` + `src/system.rs` | 8 | yes |
| `src/system.rs` + `src/trash.rs` | 8 | no |
| `scripts/build-app.sh` + `src/gui/mod.rs` | 7 | no |
| `scripts/build-app.sh` + `src/gui/state.rs` | 7 | no |

<!-- diagrams:end -->
