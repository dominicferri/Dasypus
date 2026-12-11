# ADR-0011: Build folders only in projects

Status: accepted, 2026-12-10

## Context

The Build folders view listed every `target` folder that holds a `CACHEDIR.TAG` and every `node_modules` folder next to a `package.json`, anywhere in the home folder except `~/Library` and the Trash. That rule also matches folders that are not spare build output:

- Installed tools keep their program in such a folder. A command-line tool built from source runs from `target/release` inside a hidden folder such as `~/.config` or `~/.local`. A server installed with npm runs from its `node_modules`. The package cache `~/.npm/_npx` and a Node.js install hold `node_modules` folders too.
- A build folder can hold more build folders. Test data inside `target.nosync` contained hundreds of small `target` folders.
- A `target` folder with no `Cargo.toml` next to it has no source to build it again.

On 2026-12-10 one move sent 272 folders to the Trash. 12 of them were build output of a project. The others belonged to installed tools, package caches and test data, and the tools stopped working until the folders were moved back.

## Decision

A build folder is listed, and can move, only when all of these are true:

- It is a `target` folder that holds a `CACHEDIR.TAG` and has a `Cargo.toml` next to it, or a `node_modules` folder that has a `package.json` next to it.
- No folder between the home folder and the build folder has a name that starts with a dot. The search does not enter hidden folders.
- No folder between the home folder and the build folder holds a `CACHEDIR.TAG` or a `.rustc_info.json`. The search does not enter a build folder under any name.
- No running process has a path inside the folder on its command line. The list comes from `/bin/ps`. When it cannot be read, every build folder counts as in use, nothing is listed, and the view shows an error.

The move-time check (`is_safe_build_folder_path` in `src/scanner.rs`) applies the same four rules again right before a move and reads the process list again.

## Consequences

- A project in a hidden folder is not listed. Its build folder must be removed by hand.
- A process that was started with a relative path, or that reads the folder without naming it, is not seen. A program that only runs from time to time, such as a hook, is not seen while it does not run. The hidden-folder rule covers the usual place for such tools.
- A build folder that is checked in to a repository as test data is still listed when it has a manifest next to it.
