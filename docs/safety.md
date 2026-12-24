# Safety model

The main README lists what Dasypus promises. This page lists how the code keeps those promises.

## Trash moves

- No automatic deletion, permanent deletion of files, Trash emptying, or permanent-delete fallback.
- Scanning and selection happen before an explicit confirmation.
- File and parent device/inode identities are captured during scanning and rechecked immediately before each Trash operation, including the caches, logs, and data that uninstall moves with an app. Changed or unknown identities are skipped.
- App caches and data stay if the app move fails, or if another unselected installed copy uses the same bundle ID. The uninstall preview and the operation use the same function.
- Trash failures are reported item by item.
- When macOS answers that Dasypus has no permission to move an item, Dasypus holds that item back and goes on with the others. After the last item, it checks each held item again with the same guard and identity check, and asks Finder to move the ones that still pass to the Trash in one request. An app uninstall can make two requests: one for the apps, then one for the caches and data of the apps that moved. This can happen in a Documents or Desktop folder that cloud sync manages. Finder may ask for an administrator password when an item belongs to another user, once per request. Each item counts as moved only when it is gone from its place afterwards. See [ADR-0009](adr/0009-single-finder-request.md). Put Back still works. The paths go to the script as arguments, not as script text. Dasypus does not send a link to Finder, and Finder gets the real path of each item, so a folder swapped for a link cannot send the request somewhere else. The first time, macOS asks whether Dasypus may control Finder. Dasypus never runs itself as root: a move made as root would go to root's Trash, where Put Back does not work.

## Path guards

- Relative paths, `..`, control characters, root directories, and missing paths are rejected.
- Each kind of item has its own boundary, checked again just before it moves:
  - Caches and logs must be inside one of the folders that the Caches and logs view scans in the home folder. They can never be one of those folders itself.
  - Select all skips recognized tool caches, including browser installs, browser profiles, package environments and downloaded models. It also skips cache, download and developer folders with incomplete measurements. AI leftovers requires individual selection for every folder. The review lists flagged paths first and explains what moving each one can break.
  - Caches and logs checks known tool caches for running programs during the scan and again before moving them. If the process list is unavailable, those caches stay locked. The check uses known program names and paths on command lines. It can miss custom locations and tools that open files without naming them. Check the folder before moving it and test your tools before emptying the Trash.
  - Installer files must be in one of the scanned home folders or one folder below, or directly inside `/Applications` or `~/Applications`.
  - Large files and build folders must be inside the home folder, outside `~/Library` and the Trash, and not protected. A `target` folder must still contain `CACHEDIR.TAG` and sit next to a `Cargo.toml`, and a `node_modules` folder must sit next to a `package.json`. A build folder is refused when it is below a hidden folder or below another build folder, or when a running process names a path inside it.
  - An app must be an `.app` bundle inside `/Applications` or `~/Applications`. App settings and data must be exactly one of the listed names inside the real `~/Library` folder.
  - A leftover must sit directly inside one of the scanned folders. Those include `/Library/LaunchAgents`, `/Library/LaunchDaemons`, `/Library/Application Support` and `/Library/PrivilegedHelperTools`, so these moves go outside the home folder. A startup item must still name a program that is gone.
  - Terminal chats, AI leftovers, virtual machines and duplicate files must be inside the real home folder.
  - A folder that Dasypus scans for caches, apps, installer files or leftovers must be a real folder. If it is a link, or sits behind one, Dasypus does not scan it and moves nothing from it.
  - The home folder rules above do not apply to a mounted drive. An item there must be one that the drive's scan could still reach, through real folders on the same volume. It must also still match the shape of its kind.
  - A large old file must still have the change date that the scan saw.
  - A disk map item must sit directly inside the open folder and must not be protected. It can be outside the home folder and on another disk.
- A terminal chat, an AI leftover, a virtual machine and a duplicate file each move only when the path matches an exact known shape. Dasypus checks the shape again at move time. It refuses a conversation in use and the kept copy of a duplicate group. When the record of a running Claude Code session cannot be read, every conversation in that folder counts as in use. It also refuses an AI tool cache while its tool is running. A cache counts as in use when a running program belongs to the tool or names a path inside the cache, and when the process list cannot be read.
- The disk map protects the home folder itself, its standard top-level folders, the shell startup files such as `.zshrc` and `.bash_profile`, and the `.config` folder itself. It protects everything directly in `~/Library`, such as `Mail` and `Messages`, and iCloud Drive with the other folders directly in `~/Library/Mobile Documents`. `.ssh`, `.gnupg`, `.vault` and `~/Library/Keychains` are protected with everything in them. Outside the home folder it protects everything except items in these places: inside `/Applications` and `/Users/Shared`, two or more levels down in `/Library`, `/opt`, and `/usr/local`, and inside a disk under `/Volumes`. `/Applications/Utilities`, the `/Library` folders `Keychains`, `Security`, `Apple`, `Preferences`, `LaunchDaemons`, and `LaunchAgents`, and any folder that holds the running Dasypus stay protected. On a mounted drive it protects the folders listed under Mounted drives. A protected item cannot be ticked. The check ignores letter case and resolves links first.
- A bundle ID read from an app's `Info.plist` is used in a path only if it is one plain name: not empty, no `/`, no leading `.`, and no control characters.

## Mounted drives

See [ADR-0014](adr/0014-mounted-drives.md).

- Before each item moves, Dasypus checks that the same drive is still mounted: the same path, the same source and the same volume ID. If the drive is gone, or another one took its place, the item stays and the result names the drive. If the drive goes away while Finder moves items, the result says that Dasypus cannot tell what moved.
- These rules hold for every volume that is not part of the startup disk, also for one that is mounted outside `/Volumes`.
- Items go to the drive's own Trash. When macOS has no Trash for the volume, the item stays. Dasypus does not ask Finder in that case, because Finder deletes at once on a volume without a Trash.
- Nothing on a read-only drive or a Time Machine disk can be ticked, and the move refuses it again. The same holds for a drive that Dasypus could not check for Time Machine backups. A backup that another program made looks like any other folder, so check what you tick on a backup drive.
- The folders that macOS and Windows keep for themselves on a drive always stay. So do `.ssh`, `.gnupg`, `.vault`, Time Machine disk images, and every `Library` folder that holds `Preferences`. On a drive that holds macOS, the system folders, `Applications`, `Users`, `opt`, each home folder and its standard folders stay too.
- A folder on a drive does not move when it holds one of these, or when another volume is mounted in it. It also stays when Dasypus cannot read all of it. The result names the reason.
- Files inside a virtual machine, an app or a media library are never listed one by one.
- The `._` files that macOS adds on exFAT and FAT drives are never listed.

## Scans and sizes

- Directory sizing does not follow symlinks or cross mounted filesystems. Partial sizes, including app sizes, are shown in amber; unavailable bytes are never shown as an empty folder. One unreadable item in a disk map folder is skipped and listed, and the rest of the folder still shows.

## Homebrew

- Homebrew items and the uv cache prune are the only things that Dasypus removes outside the Trash. `brew` runs with separate arguments and never through a shell. Its environment is cleared first and keeps only the home folder, the user name, the language settings, the temporary folder, a fixed `PATH` and the settings Dasypus sets. Dasypus does not use a `brew` that another user owns. Automatic removal of other formulae is off, and Dasypus never passes `--force` or `--ignore-dependencies`. Before each item, Dasypus reads again what is installed. It skips a cask whose uninstall step is not the one you reviewed. A removal counts only when its folder is gone.
- A cask uninstall runs the cask's own uninstall step inside `brew`. That step can quit the app, unload its launch jobs, and remove its package receipts and login items. The review lists what the step does under the command. A cask cannot be ticked when its step runs a script, sends signals, unloads a kernel extension, or deletes anything outside its own Caskroom folder and its app.
- Prune in AI leftovers runs `uv cache prune` on the uv cache after a review. uv removes the entries it no longer needs itself, so they do not go to the Trash. `uv` runs the same way as `brew`: separate arguments, no shell, a cleared environment, and only a `uv` that you or the system own.

## Other programs it starts

- Dasypus does not quit a running app on its own. Close an app before removing its caches or uninstalling it. There are two exceptions, and both need your review first. A Homebrew cask's uninstall step can quit its app, and the review says so. Quit in AI leftovers stops the processes you pick from the list of what uses a cache.
- Quit asks twice. The first dialog lists the PID and the full command of each process and warns that unsaved work in the tool is lost and that an agent or server using it loses its connection. The second asks again with the PIDs. Cancel is the default in both, and Return cancels. Dasypus then sends `SIGTERM` and waits up to 5 seconds. A process that is still running gets a separate Force quit with its own dialog, which sends `SIGKILL`.
- Right before each signal, Dasypus reads the process list again. It sends nothing unless the process was listed for that cache in the last scan, still has the same PID and the same command line, and belongs to you. It never signals itself, a process that started it, or PID 1. If the process list cannot be read, it sends nothing.
- The only other programs Dasypus starts are `tmutil listlocalsnapshots /` and `diskutil apfs list -plist`, which read the snapshot list, the volume sizes and which drives are Time Machine disks, `ps -A -o pid=,time=,comm=`, which reads CPU time for the performance check, `ps -A -ww -o pid=,ppid=,uid=,args=`, which reads the command lines, parents and owners of running programs for the in-use check and for Quit, `open` and `open -R` for the Finder buttons, `open` with the Full Disk Access page of System Settings for the Overview banner, `osascript` for the Finder fallback above and for the password dialog below, `brew` for the Homebrew view, and `uv` for Prune. It runs no shell cleanup scripts and no privileged commands. The only signals it sends are the ones from Quit above.

## Launch and permissions

See [ADR-0012](adr/0012-launch-lock-and-admin-prompts.md).

- Before the window opens, macOS asks for Touch ID, an Apple Watch or the login password. Cancel quits Dasypus. The lock gives no rights.
- At launch Dasypus opens and closes `/Library/Application Support/com.apple.TCC/TCC.db` to learn whether it has Full Disk Access. It reads nothing from the file. Dasypus cannot turn on Full Disk Access; the banner opens System Settings so that you can.
- Every brew command gets `SUDO_ASKPASS` set to Dasypus's own program. When `sudo` needs a password, it starts Dasypus with the prompt as the only argument. Dasypus shows a password dialog with `osascript`, with its text as an argument, not as script text, and prints the answer to `sudo` only. Dasypus does not store or log it. Touch ID answers first where `pam_tid.so` is on for sudo. Dasypus itself still never runs as root.

## Quitting

See [ADR-0013](adr/0013-quit-waits-for-a-running-job.md).

- While a move, a Homebrew uninstall, a prune or a quit of other processes runs, Dasypus refuses to close. This covers the close button, `Cmd-Q`, Quit in the Dock, log-out, restart and shutdown. The status bar says what still runs.
- Dasypus closes by itself after the job, but it stays open when something failed or when a dialog waits to be read. A refused log-out, restart or shutdown does not continue by itself, so you have to start it again.
- A scan never keeps Dasypus open. Force Quit always ends it, even in the middle of a job, and then nothing reports what already moved.
