# ADR-0014: Mounted drives

Status: accepted, 2026-12-24

## Context

The cleanup views looked in the home folder only. On any other drive only the disk map worked, and only after its path was typed. A drive differs from the home folder in ways that matter for a move:

- It can disappear at any moment, and another drive can appear at the same path.
- It has its own Trash, `.Trashes/<user ID>`, or none at all. Finder deletes an item at once on a volume without a Trash.
- It can hold another macOS, somebody's home folder, or Time Machine backups.
- A network share that lost its server can block every call that reads it.
- On exFAT and FAT, macOS keeps the metadata of `file` in a second file named `._file`.

## Decision

- **What counts as a drive.** A volume that `getfsstat` reports directly inside `/Volumes`, without the flag that hides it from Finder. The list reads no folder on the drive. Free space is the value Finder shows, `NSURLVolumeAvailableCapacityForImportantUsageKey`. Other formats than APFS report 0 there, so Dasypus takes the larger of that value and the plain free space. The window reads the list on another thread every 2 seconds, while a view that shows drives is open or a job runs. The guards go further than the list. For them every volume that is not a startup volume is a drive. That includes a hidden one, and one that is mounted in another folder.
- **One place at a time.** Five views offer the choice: Installer files, Large old files, Duplicate files, Build folders and Virtual machines. Each one looks in the home folder or in one drive. A drive is read only after the person asks for its scan. Duplicate files never compares a drive with the Mac, because the second copy there is often a backup.
- **One search.** The home folder and a drive share the walk in `src/scanner.rs`. They differ in the folders it enters. A drive search never enters another volume, an app, a media library, a virtual machine or a disk image bundle. Build folders and Virtual machines also leave out hidden folders. Installer files and Duplicate files leave out hidden folders, Git repositories, build output and Python environments. A `._` file is never listed.
- **What always stays.** The volume's own folders, such as `.Trashes`, `.Spotlight-V100` and `Backups.backupdb`. Each `Library` folder that holds `Preferences`. `.ssh`, `.gnupg` and `.vault`. Disk image bundles that Time Machine writes. On a drive with macOS, also the system folders and the top of `Applications`, `Users` and `opt`. Each home folder there stays, with the same standard items that stay in yours. The disk map uses the same rule. A folder that holds one of these, or the mount point of another volume, does not move as a whole. The same goes for a folder that cannot be read in full. An app, a media library and a virtual machine still move as one item, because they have a `Library` folder of their own.
- **Locks.** On a read-only drive and on a Time Machine disk everything can be seen and nothing can be ticked. A Time Machine disk is an APFS volume with the role Backup in `diskutil apfs list -plist`. A volume that holds `Backups.backupdb` or `backup_manifest.plist` counts as one too. When `diskutil` gives no answer, or a marker cannot be read, the drive is locked as well, because a refused move costs nothing. `diskutil` runs once for each volume. The answer is kept by volume UUID, not by path, and a failed run is asked again.
- **The same drive.** Before each item moves, Dasypus checks the drive again: the same path, the same source and the same volume UUID. The guard for its kind of item and the device and inode check run as they do at home.
- **The Trash.** `NSFileManager` moves the item to the drive's own Trash. The Finder fallback of ADR-0009 is refused when macOS names no Trash for the volume. The item then stays, and the result says why. When the drive goes away while Finder works, no item counts as moved, because a missing path is no proof.

## Consequences

- Moving items frees no space on the drive until its Trash is emptied in Finder. The review dialog says so, and the view shows the size of that Trash.
- A network share without a Trash can be searched and measured, but its items stay in place.
- A project in a hidden folder on a drive is not listed, as at home.
- A drive that disappears closes its list and its open review. The view stays on that drive, so one scan is enough after it is connected again.
- A Time Machine disk is recognized by its role or its markers. A backup made by another program looks like an ordinary folder, and its files can be ticked.
- A share that never answers keeps the threads that wait for it until macOS gives up. That is one thread for the drive list, and up to 17 for a scan. The window keeps working, and the drive list stays as it was. Stop drops the scan, but it cannot end a read that macOS holds.
