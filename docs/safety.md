# Safety model

The main README lists what Dasypus promises. This page lists how the code keeps those promises.

## Trash moves

- No automatic deletion, permanent deletion of files, Trash emptying, or permanent-delete fallback.
- Scanning and selection happen before an explicit confirmation.
- File and parent device/inode identities are captured during scanning and rechecked immediately before each Trash operation, including the caches, logs, and data that uninstall moves with an app. Changed or unknown identities are skipped.
- App caches and data stay if the app move fails, or if another unselected installed copy uses the same bundle ID. The uninstall preview and the operation use the same function.
- Trash failures are reported item by item.
- When macOS answers that Dasypus has no permission to move an item, Dasypus holds that item back and goes on with the others. After the last item, it checks each held item again with the same guard and identity check, and asks Finder to move the ones that still pass to the Trash in one request. An app uninstall can make two requests: one for the apps, then one for the caches and data of the apps that moved. This can happen in a Documents or Desktop folder that cloud sync manages. Finder may ask for an administrator password when an item belongs to another user, once per request. Each item counts as moved only when it is gone from its place afterwards. See [ADR-0009](adr/0009-single-finder-request.md). Put Back still works. The paths go to the script as arguments, not as script text. The first time, macOS asks whether Dasypus may control Finder. Dasypus never runs itself as root: a move made as root would go to root's Trash, where Put Back does not work.

## Path guards

- Relative paths, `..`, control characters, root directories, and missing paths are rejected.
- Each kind of item has its own boundary, checked again just before it moves:
  - Caches and logs must be inside one of the folders that the Caches and logs view scans in the home folder. They can never be one of those folders itself.
  - Installer files must be in one of the scanned home folders or one folder below, or directly inside `/Applications` or `~/Applications`.
  - Large files and build folders must be inside the home folder, outside `~/Library` and the Trash, and not protected. A build folder must still contain `CACHEDIR.TAG`, or sit next to a `package.json`.
  - An app must be an `.app` bundle inside `/Applications` or `~/Applications`. App settings and data must be exactly one of the listed names inside the real `~/Library` folder.
  - A leftover must sit directly inside one of the scanned folders. Those include `/Library/LaunchAgents`, `/Library/LaunchDaemons`, `/Library/Application Support` and `/Library/PrivilegedHelperTools`, so these moves go outside the home folder. A startup item must still name a program that is gone.
  - Terminal chats, AI leftovers, virtual machines and duplicate files must be inside the real home folder.
  - A disk map item must sit directly inside the open folder and must not be protected. It can be outside the home folder and on another disk.
- A terminal chat, an AI leftover, a virtual machine and a duplicate file each move only when the path matches an exact known shape. Dasypus checks the shape again at move time. It refuses a conversation in use and the kept copy of a duplicate group.
- The disk map protects the home folder itself, its standard top-level folders, shell profiles, the `.config` folder itself, `.ssh`, `.gnupg`, `.vault`, `~/Library/Keychains`. Outside the home folder it protects everything except items in these places: inside `/Applications` and `/Users/Shared`, two or more levels down in `/Library`, `/opt`, and `/usr/local`, and inside a disk under `/Volumes`. `/Applications/Utilities`, the `/Library` folders `Keychains`, `Security`, `Apple`, `Preferences`, `LaunchDaemons`, and `LaunchAgents`, and any folder that holds the running Dasypus stay protected. A protected item cannot be ticked. The check ignores letter case and resolves links first.
- A bundle ID read from an app's `Info.plist` is used in a path only if it is one plain name: not empty, no `/`, no leading `.`, and no control characters.

## Scans and sizes

- Directory sizing does not follow symlinks or cross mounted filesystems. Partial sizes, including app sizes, are shown in amber; unavailable bytes are never shown as an empty folder. One unreadable item in a disk map folder is skipped and listed, and the rest of the folder still shows.

## Homebrew

- Homebrew items are the only thing that Dasypus removes outside the Trash. `brew` runs with separate arguments and never through a shell. Automatic removal of other formulae is off, and Dasypus never passes `--force` or `--ignore-dependencies`. Before each item, Dasypus reads again what is installed. A removal counts only when its folder is gone.

## Other programs it starts

- Dasypus does not terminate running apps. Close an app before removing its caches or uninstalling it.
- The only other programs Dasypus starts are `tmutil listlocalsnapshots /` and `diskutil apfs list -plist`, which read the snapshot list and the volume sizes, `ps -A -o pid=,time=,comm=`, which reads CPU time for the performance check, `open` and `open -R` for the Finder buttons, `osascript` for the Finder fallback above, and `brew` for the Homebrew view. It runs no shell cleanup scripts and no privileged commands, and it never signals, pauses or quits another process.
