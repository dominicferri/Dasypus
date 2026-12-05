# Tests that do not run by default

This page lists the tests that `cargo test --locked` skips unless you ask for them.

Ten tests do not run by default. Four read the Mac's Homebrew, AI tool folders, saved conversations, or Desktop, Documents and Downloads. They print counts and sizes and move nothing.

Of the other six, one needs a root-owned file that only `sudo` can make, and one reads the real Library folders of the Mac it runs on; the comment above each gives the command that runs it.

Three read the folders named in `DASYPUS_BENCH_ROOTS` (separated by `:`) and move nothing: `live_measure` prints the scan time, `live_tree` prints the disk map sizes, and `live_bulk_listing` compares the bulk reads with `lstat`. Run one with `cargo test --release <name> -- --ignored --nocapture`.

The last, `disk_items_move`, moves two scratch files from `target/test-scratch` to the real Trash.
