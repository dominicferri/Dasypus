# ADR-0003: What the disk map may move outside the home folder

Status: accepted, 2026-12-03. Home folder rules extended 2026-12-22.

## Context

Until 0.5.0 the disk map refused to move anything outside the home folder. With the whole disk in view, a person also needs to move items in shared places such as `/Applications`, `/Library` and `/opt`. A wrong move there can stop macOS, sign-in or another person's account from working.

## Decision

Outside the home folder the guard is an allow-list: an item is movable only when the rule below says so, and everything else is protected.

The comments this record replaces, on `scanner::MOVABLE_SHARED_AREAS`, `scanner::PROTECTED_SHARED_TREES` and `scanner::is_movable_shared_path`:

> Shared areas outside the home folder where the disk map may move items, lowercased, with how many levels below the area an item must be.

> Parts of the shared areas that macOS, sign-in or startup depend on.

> True for an item outside the home folder that the disk map may move: one deep enough inside a shared area, outside the protected trees, and not the running Dasypus. Anything else outside home stays where it is.

| Area | Movable | Protected |
|---|---|---|
| `/Applications` | items inside it | the folder, `Utilities` |
| `/Library` | items two or more levels down | the folder, its direct children, and `Keychains`, `Security`, `Apple`, `Preferences`, `LaunchDaemons`, `LaunchAgents` with everything in them |
| `/opt`, `/usr/local` | items two or more levels down | the folders and their direct children |
| `/Users/Shared` | items inside it | the folder |
| `/Volumes` | items inside a disk | each disk's top folder |

The item's parent folder is resolved first, so a link cannot carry an item into an area. A folder that holds the running Dasypus is protected.

## Consequences

- `/System`, `/bin`, `/sbin`, `/usr` outside `/usr/local`, `/private`, other people's home folders and volume top folders cannot be moved from the disk map.
- Inside the home folder, the standard top-level folders, the shell startup files and the credential stores are protected. Since 0.9.7 so is everything directly in `~/Library` and directly in `~/Library/Mobile Documents`, because macOS keeps Mail, Messages, app data and iCloud Drive there. Items below that level can move.
- Items move to the Trash only. macOS may ask for an administrator password, and it refuses items that System Integrity Protection covers.
- The other checks still run before each move: the item is a direct child of the opened folder, its device and inode match the listing, and its path has no control characters.
