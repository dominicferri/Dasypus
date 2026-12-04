# ADR-0002: What a disk map walk enters

Status: accepted, 2026-12-03

## Context

The disk map can start at `/`. macOS shows the read-only system volume and the Data volume as one folder tree, and mounts the Data volume a second time under `/System/Volumes`. Other disks, disk images and the device file system are mounted inside the same tree.

## Decision

The comments this record replaces, on `scanner::startup_volumes` and `scanner::is_volumes_folder`:

> The startup disk's system and Data volumes. A walk that starts on one may enter the other, because macOS shows them as one folder tree.

> `/System/Volumes` holds the Data volume, whose folders already appear under `/`, so a walk that enters it counts them twice.

`measure_tree` enters a folder only when it is on the disk of the folder that was opened, or on the other startup volume when the opened folder is on one of them. It never enters `/System/Volumes`. A folder it does not enter is listed with its own size and marked incomplete.

## Consequences

- A walk of `/` on the development Mac read 5.84 million entries in 28 s and totalled 450.8 GB. `df` reported 443.8 GB used on the system and Data volumes. The cause of the 1.6% difference is not established.
- Swap files, Preboot, Recovery and Update are separate volumes and are not part of the total.
- An external disk is measured when its own folder under `/Volumes` is opened.
