# Dasypus documents

This folder holds the design records and the README pictures. It is for a person who reads or changes the code.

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

## Pictures

`images/` holds the project banner and the pictures on the main README. The headless interface tests draw those pictures. The two UML diagrams, `use-cases.png` and `class-model.png`, are drawings of the design, not screens from the tests.
