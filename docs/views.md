# Views

A sidebar lists the views. Lists have a details panel on the right that shows where the item lives, its size, when it last changed, what it is, and what happens when it moves to the Trash. The status bar shows the last result, a progress bar for any running scan, and a Stop button.

## Mounted drives

A mounted drive is whatever Finder shows as one: a USB drive, a memory card, a disk image or a network share. macOS also mounts hidden volumes for its own use, and those are left off the list. Overview and System show how much space is used and free on each drive. If you connect or eject one while Dasypus is open, the list catches up within a few seconds.

Installer files, Large old files, Duplicate files, Build folders and Virtual machines have a **Look in** menu with your home folder and every drive. Each view looks in one place at a time, and nothing on a drive is read until you scan it. At that point macOS may ask once for access to removable drives, and once for network drives.

A scan of a drive covers the whole drive, with these exceptions. No scan enters apps, Photos and other media libraries, virtual machines or disk image bundles. Installer files and Duplicate files also leave out hidden folders, Git repositories, build output and Python environments. Build folders and Virtual machines leave out hidden folders. Duplicate files compares the files on the drive only with each other, never with your Mac.

What you move goes to the drive's own Trash, so the space on that drive only comes back after you empty the Trash in Finder. After a scan, the line beside the menu shows how much is sitting in that Trash. Some network shares don't have one, so an item there stays in place and the result says why.

You can scan and measure a read-only drive or a Time Machine disk, but you can't tick anything on it. The same goes for a drive that Dasypus couldn't check for Time Machine backups, because a refused move costs you nothing. When a drive goes away, its list closes and the status bar names it. Connect it and scan again.

Disk map has a button for each drive. The views that this section doesn't name work on the startup disk only.

## Each view

### Overview

Free space, a storage bar, and a list of the mounted drives. At launch the bar shows macOS (the System, Preboot, Recovery and Update volumes), Applications, Caches and logs, Swap and sleep image (the VM volume), and Purgeable space (Time Machine local snapshots and other space macOS frees by itself).

**Measure your files and more** adds Your files (Desktop, Documents, Downloads, Movies, Music, Public, and Pictures without the Photos library), Developer tools (`~/Library/Developer`, `.cargo`, `.rustup`, `.npm`, and Homebrew, without the caches already listed), iPhone and iPad backups, Mail and Messages, and the Trash. The rest is System Data and other files.

A part that macOS does not let Dasypus read is left out and named under the bar; Full Disk Access includes it. When Dasypus has no Full Disk Access at launch, a banner at the top of Overview says so, with Open Full Disk Access settings, Check again, and Not now. Below the bar, each cleanup area has its total and a button to review it.

Beside the used space, Overview shows how many files and folders the startup disk holds: the System and Data volumes' own count of used entries, links included. In the legend and in the cleanup areas, a measured part shows the files and folders inside it, counted by the same walk that measured its size (each hard-linked file once). macOS, Developer tools, Swap and sleep image, Purgeable, and System Data and other files show no count, and neither does an area where any item was not measured.

### Storage

The same bar and its parts, with the same file and folder counts in the legend. Click a part on the bar or in the legend, here or in Overview, and its contents open under the bar. Click again or press `Esc` to close it.

A part holds: the macOS volumes, the largest apps and caches, the largest folders in Your files and Developer tools (click one to open it in the disk map), each device backup, the items in the Trash, swap in use, and the Time Machine local snapshots by date. System Data has a button that opens your Library in the disk map.

### Caches and logs

User caches, logs, temporary files, Xcode DerivedData, Xcode device support files (iOS, watchOS, tvOS, and visionOS), CoreSimulator caches, and the npm download cache. Every item starts unselected.

### Applications

Apps in `/Applications` and `~/Applications`, including one nested level, with version, bundle ID, size, and last change. The details panel lists exactly what uninstall moves: the app plus its exact bundle-ID cache and log folders.

A checkbox, off for every app, also moves the app's settings and data named after its exact bundle ID in `~/Library`: `Application Support/<id>`, `Preferences/<id>.plist`, `Saved Application State/<id>.savedState`, `HTTPStorages/<id>`, and `WebKit/<id>`. The panel lists each of these paths before you tick the box.

Documents, containers, group containers, and folders with any other name always stay. Most browsers keep their profiles under another name, so those stay too; Opera keeps its profile in `Application Support/com.operasoftware.Opera`, so for Opera the option moves it. Containers are left out because macOS asks for permission before another app's container can be read or moved.

### Installer files

`.dmg`, `.pkg`, `.mpkg`, `.iso`, and `.xip` files, plus `.pkg` and `.mpkg` bundle folders, in `~/Downloads`, `~/Desktop`, `~/Documents`, `~/Public`, `~/Library/Downloads`, and iCloud Drive's Downloads folder, directly or one folder below. The scan also lists `.ipsw` restore files in the same places, and `Install macOS` apps directly inside `/Applications` and `~/Applications`. ZIP archives are not inspected.

On a drive, the scan lists the same kinds of files and the `Install macOS` apps in every folder it enters.

### Large old files

Files that use 1 GB or more on disk and have not changed for 180 days, anywhere in the home folder except `~/Library` and the Trash.

### Duplicate files

Files of 1 MB or more with the same contents in Desktop, Documents and Downloads. The scan stays out of app bundles, Photos libraries, `.git` folders and build folders, and skips files kept only in iCloud. Dasypus marks the oldest copy in each group Kept, and you cannot tick it.

### Build folders

Cargo `target` folders that contain `CACHEDIR.TAG` and sit next to a `Cargo.toml`, and npm `node_modules` folders next to a `package.json`, in the home folder except `~/Library` and the Trash. The search stays out of hidden folders, where installed tools keep their programs, and out of other build folders. A folder that a running process names on its command line is not listed.

### Leftovers

Two groups, both unselected.

*Broken startup items* are launch agents and daemons in `~/Library/LaunchAgents`, `/Library/LaunchAgents`, and `/Library/LaunchDaemons` whose program path macOS reports as not found. A program on a disk that is not connected, or in a folder Dasypus cannot open, is not reported.

*Possible leftovers* are entries named after a bundle ID that no installed app uses: in `Application Support`, `Preferences`, `HTTPStorages`, `WebKit`, and `Saved Application State` in `~/Library`, in `/Library/Application Support`, and privileged helpers in `/Library/PrivilegedHelperTools` with their launch daemons.

Installed apps are found in `/Applications`, `~/Applications`, and `/Library/Application Support`, including vendor folders, helpers inside app bundles, and the helpers an app declares. A name counts as used when any installed app shares its vendor prefix. Apple names, app-group names of installed apps, and names that code libraries write under their own vendor are never listed. These are guesses from names, and a command-line tool may still use one.

Items in `/Library` move through Finder, which asks for an administrator password. A moved startup item that is already running stops at the next restart or log-out.

### AI leftovers

Caches and temporary folders of AI command-line tools, and the data of AI apps that are not installed. Each row says what rebuilds it. Dasypus never lists settings, sign-in files, memory folders, models or tool folders.

A cache whose tool is running shows In use and cannot be ticked, because moving it can break the tool while it works. The uv cache also has Prune, which runs `uv cache prune` after a review. uv removes the entries itself, so they do not go to the Trash.

The details panel of an in-use cache lists what uses it, one line for each process with its PID and a short command. Each line has Quit, and Quit all appears when there is more than one. Quit asks twice before it stops anything, because the process may be an agent or a server in the middle of its work. A process that does not stop within 5 seconds gets Force quit. After a quit, the list is scanned again, and a cache that nothing uses anymore can be ticked.

### Terminal chats

One row per saved conversation, grouped by tool. The tools whose conversations can move are Claude Code, Codex, Gemini CLI, Antigravity, Cursor agent, Kimi Code, Kimi, Reasonix and Grok. Conversations of Pi, Qwen Code, Continue CLI, GitHub Copilot CLI, OpenHands CLI, Mistral Vibe, Qoder CLI and Codebuff can move too.

A conversation moves with every path that belongs to it. Tick one conversation, a whole tool, or Select all. Filter the list by text or age. You cannot tick a conversation that is in use. In a narrow window the list leaves out the project, but the details panel still shows it.

OpenCode, Crush, cagent, Claude Science, Cursor editor, Kilo Code, Goose, llm, Zed and ZCode keep chats in a database with their settings. Dasypus shows those as read-only rows. Dasypus does not change shared prompt-history files or a tool's own index, so a tool may still list a moved conversation.

### Homebrew

`brew cleanup`, taps with nothing installed, cask records whose app is gone, and formulae nothing depends on. Removal runs `brew uninstall`, `brew untap` or `brew cleanup` after a review dialog that shows the commands. It is not a move to the Trash, and you cannot put the item back. You cannot tick pinned items, items on a fixed protected list, or anything another formula needs.

### Virtual machines

Virtual machine bundles and simulator devices, which can move to the Trash. Dasypus also shows Docker and OrbStack data, and never moves it.

### Disk map

The items in a folder drawn to scale, in three ways. A bar on top shows the nine largest items, the smaller ones as one segment, and the free space when the startup disk is open. A treemap below it draws every item as a tile, and a folder's tile shows its largest items inside it, two levels deep. The list under the map shows the same items, largest first.

Click a tile or row for details; double-click a folder, or a tile inside one, to open it. Use Up, **Home**, **Startup disk**, the button of a mounted drive, the breadcrumb path, or the path field (`~` is accepted) to move around. Tick items in the list, or Command-click tiles, then choose **Move N items to Trash…** to review them.

A folder is measured once with every folder below it, so opening anything inside it needs no new scan. **Measure again** discards the sizes, and a Trash operation takes the moved items out of them. A scan of the startup disk does not enter other disks or disk images. Each mounted drive has its own button for that.

### System

Processor, macOS version, memory, startup disk use, load average, and uptime, updated every 2 seconds, plus the size of the Trash and the number of Time Machine local snapshots. Below them is the list of the mounted drives. If macOS does not let Dasypus read the Trash, the size shows as unavailable, not as zero.

A performance check lists any app or system process that averaged 80% or more of one processor core over the last 30 seconds (a result appears after 20 seconds on the page). It only reads CPU time; it never quits or pauses anything.

### Activity

Every move to the Trash, Homebrew uninstall, prune and quit since the app opened. An entry shows the paths that moved or the commands that ran, and any failures.

## When scans run

Caches and Applications scan together when the app opens. Installer files, Large old files, Duplicate files, Build folders, Disk map, and the storage measurement wait for a click, because they read Desktop, Documents, and Downloads, and macOS may ask Dasypus for access to those folders the first time. Leftovers also waits for a click; it reads only the Library folders named above. The file searches do not open `~/Library`, the Trash, app bundles, or Photos libraries, and do not cross onto other volumes. A drive is searched only after you choose it in **Look in** and scan.

Only one scan runs at a time. If you ask for another one while it runs, Dasypus waits and starts yours when the first one ends. It keeps only your latest request, and Stop cancels both.

Lists can be filtered by name and sorted by name, size, or last change.
