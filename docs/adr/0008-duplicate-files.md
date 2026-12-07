# ADR-0008: Duplicate files

Status: accepted, 2026-12-04

## Context

Copies of the same download, export or attachment collect in Desktop, Documents and Downloads. Finding them means reading file contents, which is slow on large folders, and moving the wrong copy loses the only one. Some files in these folders are kept only in iCloud. Reading one downloads it. Two names of one hard-linked file are not two copies: moving one frees no space.

## Decision

- The search runs only when the person clicks Scan. It reads `~/Desktop`, `~/Documents` and `~/Downloads`, each only when it is a real folder on the home folder's volume. It enters folders the way the large-file search does: no symlinks, no other volumes, no `.app` bundles and no Photos libraries. It also stays out of folders that belong to a tool: `.git` folders, every folder that holds a `.git` folder or file (a Git working tree, where a tracked copy is part of the repository), `site-packages` folders, `node_modules` folders next to a `package.json`, `.build` folders next to a `Package.swift`, and any folder that holds a `CACHEDIR.TAG`, a `.rustc_info.json` (a Cargo build folder under any name, such as `target.nosync`) or a `pyvenv.cfg` (a Python virtual environment). Identical files there belong to the tool, and moving one breaks a repository, a build or an environment. A live scan on 2026-12-06 listed 3,532 copies, and 3,479 of them were in Cargo build folders named `target.nosync`, which the earlier rule (`target` with `CACHEDIR.TAG`) did not match. The move-time check refuses a path below any such folder.
- Hashing is staged, so most files are never read:
  1. The walk keeps regular files whose allocated size is 1 MB or more.
  2. `lstat` reads each one's length and flags. Files under 1,000,000 bytes, files that are no longer regular files, and files with `SF_DATALESS` (`0x40000000`, contents not on this Mac) are dropped. Paths with the same device and inode count as one file. The shortest path, then the first in byte order, stands for it.
  3. Files are grouped by length. A length with one file is done.
  4. The first 64 KB of each remaining file is hashed with BLAKE3, and files are grouped again.
  5. Only files that still share a group are hashed in full. Files with equal full hashes are one group.
  Files open with `O_NOFOLLOW`. A stopped scan lists nothing.
- Each group keeps one copy: the earliest modified time, then the shortest path, then the first path in byte order. The kept copy has its own category, whose `can_move()` is false, so it cannot be ticked and Select all skips it. The other copies start unticked. Groups are listed with the most reclaimable space (length times copies minus one) first. Every row of a group carries the group's full hash as its id.
- Copies move to the Trash only through the review dialog and `trash_items`, which receives the whole list. At move time each ticked copy must:
  - be inside one of the three folders, with no `..` and no control characters in its path.
  - still be a regular file with the device, inode and parent folder the scan recorded.
  - have the length and modified time the scan read.
  - have a kept-copy row with the same id in the list. That kept copy must still be a regular file inside the three folders, of the same length. It must have a different device and inode than the copy.
  Anything else refuses the move. A kept-copy row never moves.

## Consequences

- A file of 1 MB or more whose allocated size is under 1 MB, for example a compressed or sparse file, is not compared.
- The move-time check does not hash again. A copy or kept copy rewritten with the same length and the same modified time after the scan is not detected.
- Hashing runs on one thread after the walk. Large groups of large files take as long as reading them once.
