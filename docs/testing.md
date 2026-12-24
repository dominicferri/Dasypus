# Tests

## Tests that use disk images

The tests for mounted drives create small disk images in `target/test-scratch/drive-images` with `hdiutil`: APFS, HFS+, exFAT and FAT. Each image is mounted hidden, so it does not show in Finder, and it is ejected when its test ends. The next run writes over it. No test reads a real drive. The items that these tests move go to the Trash inside the image.

## Tests that do not run by default

Thirteen tests do not run by default. Five read the Mac's Homebrew, AI tool folders, saved conversations, build folders, or Desktop, Documents and Downloads. They print counts and sizes and move nothing.

Two check the launch permissions on the real Mac and change nothing: `the_real_probe` passes only in a process that has Full Disk Access, and `the_real_prompt` shows the Touch ID or password prompt and needs a person. The comment above each gives the command that runs it.

Of the other six, one needs a root-owned file that only `sudo` can make, and one reads the real Library folders of the Mac it runs on; the comment above each gives the command that runs it.

Three read the folders named in `DASYPUS_BENCH_ROOTS` (separated by `:`) and move nothing: `live_measure` prints the scan time, `live_tree` prints the disk map sizes, and `live_bulk_listing` compares the bulk reads with `lstat`. Run one with `cargo test --release <name> -- --ignored --nocapture`.

The last, `disk_items_move`, moves two scratch files from `target/test-scratch` to the real Trash.
