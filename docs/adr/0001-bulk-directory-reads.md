# ADR-0001: Bulk directory reads with an lstat fallback

Status: accepted, 2026-12-03

## Context

The walker read each folder with `read_dir` and asked `lstat` for every entry. On a warm cache, 1.52 million entries under `~/.cargo`, `~/.rustup`, `/opt/homebrew` and one projects folder took a median of 7.1 s.

## Decision

`entries::read_directory` reads a folder with `getattrlistbulk(2)`, which returns many entries with their attributes per system call. The same 1.52 million entries take a median of 5.3 s.

The comment this record replaces, on `entries::parse`:

> The entry's name, and its facts when the record alone gives what `lstat` would. Mount points, symlinks, special files and entries with a read error give `None` facts, so the caller asks `lstat`.

When the bulk call fails before it returns any entry, the folder is read with `read_dir` and `lstat` instead.

## Consequences

- A comparison against `lstat` over 777,163 real entries found no difference in the facts the scans use.
- For a firmlinked folder (`/usr/local`, `/usr/share/snmp`, `/usr/libexec/cups`), the bulk call reports the inode and modified time of the system volume's placeholder, not of the Data volume folder. The scans use neither value for folders.
- For a folder that `lstat` may not read, the bulk call still returns facts. The walk then fails to open it and marks it incomplete, as before.
- A change that sends work to other threads only when one waits, in place of one shared queue, measured the same 5.3 s and was not kept.
