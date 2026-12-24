# Dasypus documents

This folder holds the reference pages, the design records and the README pictures. It is for a person who reads or changes the code.

## Reference pages

| Page | What it holds |
| --- | --- |
| [views.md](views.md) | The full text of each view: what it reads, what it leaves out, and what moves with an item |
| [safety.md](safety.md) | Every guard behind the safety promises in the main README |
| [architecture.md](architecture.md) | The project map: layers, dependencies, languages, history hotspots, and files that change together |
| [testing.md](testing.md) | The tests that use disk images, the tests that do not run by default, and how to run them |

## Design records

Each record in `adr/` gives one decision, the reason for it, and what follows from it.

| Record | Decision |
| --- | --- |
| [ADR-0001](adr/0001-bulk-directory-reads.md) | Bulk directory reads with an `lstat` fallback |
| [ADR-0002](adr/0002-whole-disk-walk.md) | What a disk map walk enters |
| [ADR-0003](adr/0003-disk-map-moves-outside-home.md) | What the disk map may move outside the home folder |
| [ADR-0004](adr/0004-window-vibrancy.md) | Window vibrancy |
| [ADR-0005](adr/0005-homebrew-uninstall.md) | Homebrew uninstall |
| [ADR-0006](adr/0006-ai-leftovers-protected-paths.md) | AI leftovers protected paths |
| [ADR-0007](adr/0007-terminal-chats.md) | Terminal chats |
| [ADR-0008](adr/0008-duplicate-files.md) | Duplicate files |
| [ADR-0009](adr/0009-single-finder-request.md) | One Finder request per operation |
| [ADR-0010](adr/0010-ai-cache-prune.md) | AI cache in-use check and prune |
| [ADR-0011](adr/0011-build-folders-only-in-projects.md) | Build folders only in projects |
| [ADR-0012](adr/0012-launch-lock-and-admin-prompts.md) | Touch ID lock, Full Disk Access check and the Homebrew password prompt |
| [ADR-0013](adr/0013-quit-waits-for-a-running-job.md) | Quitting waits for a running job |
| [ADR-0014](adr/0014-mounted-drives.md) | Mounted drives: what is searched, what stays, and which Trash is used |

## Pictures

`images/` holds the project banner and the pictures on the main README. The headless interface tests draw those pictures. The two UML diagrams, `use-cases.png` and `class-model.png`, are drawings of the design, not screens from the tests.
