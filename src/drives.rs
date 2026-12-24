//! The mounted drives other than the startup disk: which ones there are,
//! what always stays in place on them, and what a search enters.
//! See ADR-0014.

use crate::duplicates::is_tool_folder;
use crate::entries::EntryFacts;
use crate::layout::PHOTOS_LIBRARY_EXTENSION;
use crate::scanner::{
    is_startup_device, lock, walk, Control, Entry, Visit, PROTECTED_HOME_CHILDREN,
};
use crate::system::{backup_volumes, statfs_at, volume_facts, VolumeFacts};
use crate::virtual_machines::VM_EXTENSIONS;
use objc2_foundation::{
    NSFileManager, NSSearchPathDirectory, NSSearchPathDomainMask, NSString, NSURL,
};
use std::cell::OnceCell;
use std::collections::HashMap;
use std::ffi::{CStr, OsStr};
use std::fs;
use std::io::ErrorKind;
use std::mem::size_of;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};

const DRIVES_FOLDER: &str = "/Volumes";
const STARTUP_VOLUMES: &str = "/System/Volumes";
const LOCAL_SNAPSHOTS: &str = "com.apple.timemachine.localsnapshots";

/// Why nothing on a drive can move to the Trash.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DriveLock {
    ReadOnly,
    TimeMachine,
    /// macOS did not say whether the drive holds Time Machine backups.
    Unchecked,
}

impl DriveLock {
    /// What the lock means, to follow the drive's name.
    pub fn reason(self) -> &'static str {
        match self {
            Self::ReadOnly => "is read-only, so nothing on it can move to the Trash.",
            Self::TimeMachine => {
                "holds Time Machine backups, so Dasypus shows it and moves nothing on it."
            }
            Self::Unchecked => {
                "could not be checked for Time Machine backups, so Dasypus moves nothing on it."
            }
        }
    }
}

/// One mounted drive: a USB drive, memory card, disk image or network share.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Drive {
    pub name: String,
    /// The folder the drive is mounted on.
    pub root: PathBuf,
    /// The device or share that is mounted there.
    pub source: String,
    /// The volume's own ID. None for a network share, and when macOS reports none.
    pub uuid: Option<String>,
    pub is_network: bool,
    pub lock: Option<DriveLock>,
    /// Size of the drive, in bytes.
    pub total: u64,
    /// Free space as Finder shows it, in bytes.
    pub available: u64,
}

impl Drive {
    /// Bytes in use: the size minus the space available.
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }

    /// The drive that holds `path`, wherever it is mounted. None for a path on
    /// the startup disk, and when the drive is gone.
    pub fn holding(path: &Path) -> Option<Self> {
        let mount = Mount::from(&statfs_at(path)?);
        if mount.is_startup_volume() {
            return None;
        }
        let markers = holds_backup_markers(&mount.root);
        Some(mount.into_drive(|mount, uuid| {
            either_if_known(
                markers,
                BACKUP_ROLES.holds_backups(mount, uuid, backup_volumes),
            )
        }))
    }

    /// True when `other` is the same volume, also after it was connected again.
    pub fn is_same_volume(&self, other: &Self) -> bool {
        match (&self.uuid, &other.uuid) {
            (Some(own), Some(other)) => own == other,
            (None, None) => self.root == other.root && self.source == other.source,
            _ => false,
        }
    }

    /// True while this volume is still mounted where it was found.
    pub fn is_connected(&self) -> bool {
        statfs_at(&self.root).is_some_and(|stats| {
            let mount = Mount::from(&stats);
            mount.root == self.root
                && mount.source == self.source
                && mount.volume_uuid() == self.uuid
        })
    }

    /// Why nothing can move from this drive right now.
    pub fn refusal(&self) -> Option<String> {
        if !self.is_connected() {
            return Some(self.gone());
        }
        let lock = self.lock.or_else(|| Self::holding(&self.root)?.lock)?;
        Some(format!("{} {}", self.name, lock.reason()))
    }

    /// What to say when the drive was disconnected.
    pub fn gone(&self) -> String {
        format!(
            "{} is no longer connected. Connect it and scan again.",
            self.name
        )
    }

    /// Where this drive keeps the items that this person moved to the Trash.
    pub fn trash_folder(&self) -> PathBuf {
        let user = unsafe { libc::getuid() };
        self.root.join(".Trashes").join(user.to_string())
    }
}

#[derive(Clone, Debug)]
struct Mount {
    source: String,
    root: PathBuf,
    file_system: String,
    flags: u32,
    total: u64,
    available: u64,
}

impl From<&libc::statfs> for Mount {
    fn from(stats: &libc::statfs) -> Self {
        let text = |field: &[libc::c_char]| {
            unsafe { CStr::from_ptr(field.as_ptr()) }
                .to_string_lossy()
                .into_owned()
        };
        let block = u64::from(stats.f_bsize);
        Self {
            source: text(&stats.f_mntfromname),
            root: PathBuf::from(text(&stats.f_mntonname)),
            file_system: text(&stats.f_fstypename),
            flags: stats.f_flags,
            total: stats.f_blocks.saturating_mul(block),
            available: stats.f_bavail.saturating_mul(block),
        }
    }
}

impl Mount {
    fn has(&self, flag: libc::c_int) -> bool {
        self.flags & flag as u32 != 0
    }

    fn is_listed(&self) -> bool {
        self.root.parent() == Some(Path::new(DRIVES_FOLDER)) && !self.has(libc::MNT_DONTBROWSE)
    }

    fn is_startup_volume(&self) -> bool {
        self.root == Path::new("/") || self.root.parent() == Some(Path::new(STARTUP_VOLUMES))
    }

    fn volume_uuid(&self) -> Option<String> {
        self.has(libc::MNT_LOCAL)
            .then(|| volume_facts(&self.root)?.uuid)
            .flatten()
    }

    fn into_drive(self, holds_backups: impl Fn(&Self, Option<&str>) -> Option<bool>) -> Drive {
        let is_network = !self.has(libc::MNT_LOCAL);
        let facts = (!is_network).then(|| volume_facts(&self.root)).flatten();
        let uuid = facts.as_ref().and_then(|facts| facts.uuid.as_deref());
        let lock = match holds_backups(&self, uuid) {
            Some(true) => Some(DriveLock::TimeMachine),
            _ if self.has(libc::MNT_RDONLY) => Some(DriveLock::ReadOnly),
            Some(false) => None,
            None => Some(DriveLock::Unchecked),
        };
        Drive {
            name: self
                .root
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            is_network,
            lock,
            total: self.total,
            available: facts
                .as_ref()
                .and_then(VolumeFacts::available)
                .unwrap_or(self.available),
            uuid: facts.and_then(|facts| facts.uuid),
            source: self.source,
            root: self.root,
        }
    }
}

fn mounts() -> Vec<Mount> {
    const ROOM_FOR_NEW_MOUNTS: usize = 8;
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT) };
    let Ok(count) = usize::try_from(count) else {
        return Vec::new();
    };
    let mut list: Vec<libc::statfs> = Vec::with_capacity(count + ROOM_FOR_NEW_MOUNTS);
    let bytes = (count + ROOM_FOR_NEW_MOUNTS) * size_of::<libc::statfs>();
    let read = unsafe {
        libc::getfsstat(
            list.as_mut_ptr(),
            libc::c_int::try_from(bytes).unwrap_or(0),
            libc::MNT_NOWAIT,
        )
    };
    // SAFETY: getfsstat filled `read` entries, never more than fit in `bytes`.
    unsafe { list.set_len(usize::try_from(read).unwrap_or(0)) };
    list.iter().map(Mount::from).collect()
}

/// Lists the drives that Finder shows, by name. Reads no folder on them.
pub fn mounted_drives() -> Vec<Drive> {
    drives_among(mounts(), &BACKUP_ROLES, backup_volumes)
}

fn drives_among(
    mounts: Vec<Mount>,
    roles: &BackupRoles,
    read: impl Fn() -> Option<Vec<String>>,
) -> Vec<Drive> {
    let answer = OnceCell::new();
    let read_once = || answer.get_or_init(&read).clone();
    let mut drives: Vec<Drive> = mounts
        .into_iter()
        .filter(Mount::is_listed)
        .map(|mount| mount.into_drive(|mount, uuid| roles.holds_backups(mount, uuid, read_once)))
        .collect();
    drives.sort_by_cached_key(|drive| (drive.name.to_lowercase(), drive.root.clone()));
    drives
}

static BACKUP_ROLES: LazyLock<BackupRoles> = LazyLock::new(BackupRoles::default);

#[derive(Default)]
struct BackupRoles(Mutex<HashMap<String, bool>>);

impl BackupRoles {
    fn holds_backups(
        &self,
        mount: &Mount,
        uuid: Option<&str>,
        read: impl FnOnce() -> Option<Vec<String>>,
    ) -> Option<bool> {
        if mount.file_system != "apfs" {
            return Some(false);
        }
        let Some(uuid) = uuid else {
            return Some(read()?.contains(&mount.source));
        };
        let known = lock(&self.0).get(uuid).copied();
        if known.is_some() {
            return known;
        }
        let is_backup = read()?.contains(&mount.source);
        lock(&self.0).insert(uuid.to_string(), is_backup);
        Some(is_backup)
    }
}

fn either_if_known(one: Option<bool>, other: Option<bool>) -> Option<bool> {
    match (one, other) {
        (Some(true), _) | (_, Some(true)) => Some(true),
        (Some(false), Some(false)) => Some(false),
        _ => None,
    }
}

fn exists_if_known(path: &Path) -> Option<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Some(true),
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            Some(false)
        }
        Err(_) => None,
    }
}

fn can_exist(path: &Path) -> bool {
    exists_if_known(path) != Some(false)
}

fn holds_backup_markers(root: &Path) -> Option<bool> {
    either_if_known(
        exists_if_known(&root.join("Backups.backupdb")),
        exists_if_known(&root.join("backup_manifest.plist")),
    )
}

/// True when macOS keeps a Trash for the volume that holds `path`. Finder
/// deletes an item at once on a volume without one.
pub(crate) fn has_trash(path: &Path) -> bool {
    let Some(stats) = statfs_at(path) else {
        return false;
    };
    let mount = Mount::from(&stats);
    if mount.is_startup_volume() {
        return true;
    }
    mount.has(libc::MNT_LOCAL)
        && objc2::rc::autoreleasepool(|_| {
            let url = NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()));
            NSFileManager::defaultManager()
                .URLForDirectory_inDomain_appropriateForURL_create_error(
                    NSSearchPathDirectory::TrashDirectory,
                    NSSearchPathDomainMask::UserDomainMask,
                    Some(&url),
                    false,
                )
                .is_ok()
        })
}

const HOUSEKEEPING: [&str; 12] = [
    ".trashes",
    ".spotlight-v100",
    ".documentrevisions-v100",
    ".fseventsd",
    ".temporaryitems",
    ".mobilebackups",
    ".timemachine",
    ".vol",
    "backups.backupdb",
    "network trash folder",
    "system volume information",
    "$recycle.bin",
];

const MACOS_FOLDERS: [&str; 13] = [
    "system", "library", "usr", "bin", "sbin", "private", "etc", "var", "tmp", "cores", "dev",
    "volumes", "network",
];

const MACOS_SHARED_FOLDERS: [&str; 3] = ["applications", "users", "opt"];

const PRIVATE_FOLDERS: [&str; 4] = [".ssh", ".gnupg", ".vault", ".trash"];

const TIME_MACHINE_BUNDLE_FILE: &str = "com.apple.TimeMachine.MachineID.plist";

const DISK_IMAGE_BUNDLES: [&str; 2] = ["sparsebundle", "backupbundle"];

const LIBRARY_BUNDLES: [&str; 10] = [
    "app",
    PHOTOS_LIBRARY_EXTENSION,
    "photolibrary",
    "aplibrary",
    "musiclibrary",
    "tvlibrary",
    "imovielibrary",
    "fcpbundle",
    "logicx",
    "band",
];

fn has_extension(name: &str, known: &[&str]) -> bool {
    name.rsplit_once('.')
        .is_some_and(|(_, extension)| known.contains(&extension))
}

fn is_bundle_name(name: &str) -> bool {
    has_extension(name, &LIBRARY_BUNDLES)
        || has_extension(name, &VM_EXTENSIONS)
        || has_extension(name, &DISK_IMAGE_BUNDLES)
}

/// True for an app, a media library, a virtual machine or a disk image
/// folder. It moves as a whole, and nothing inside it moves alone.
pub(crate) fn is_bundle(path: &Path) -> bool {
    is_bundle_name(&lowercase_name(path))
}

fn device_of(path: &Path) -> Option<u64> {
    fs::symlink_metadata(path)
        .ok()
        .map(|metadata| metadata.dev())
}

fn drive_root_of(folder: &Path) -> Option<&Path> {
    let device = device_of(folder)?;
    if is_startup_device(device) {
        return None;
    }
    folder
        .ancestors()
        .take_while(|folder| device_of(folder) == Some(device))
        .last()
}

pub(crate) struct Keeper {
    root: PathBuf,
    holds_macos: bool,
}

impl Keeper {
    fn of(root: &Path) -> Self {
        Self {
            holds_macos: can_exist(&root.join("System/Library")),
            root: root.to_path_buf(),
        }
    }

    /// The keeper of the drive that holds `folder`. None on the startup disk.
    pub(crate) fn of_drive_holding(folder: &Path) -> Option<Self> {
        let folder = fs::canonicalize(folder).ok()?;
        drive_root_of(&folder).map(Self::of)
    }

    pub(crate) fn seals(&self, folder: &Path) -> bool {
        let name = lowercase_name(folder);
        let name = name.as_str();
        let is_top_level = folder.parent() == Some(&self.root);
        (is_top_level
            && (HOUSEKEEPING.contains(&name)
                || (self.holds_macos && MACOS_FOLDERS.contains(&name))))
            || PRIVATE_FOLDERS.contains(&name)
            || (name == "library" && can_exist(&folder.join("Preferences")))
            || (has_extension(name, &DISK_IMAGE_BUNDLES)
                && can_exist(&folder.join(TIME_MACHINE_BUNDLE_FILE)))
    }

    fn keeps(&self, rest: &[String]) -> bool {
        if !self.holds_macos {
            return false;
        }
        match rest {
            [top] => MACOS_SHARED_FOLDERS.contains(&top.as_str()),
            [apps, utilities, ..] if apps == "applications" && utilities == "utilities" => true,
            [users, _] => users == "users",
            [users, _, child] => {
                users == "users"
                    && PROTECTED_HOME_CHILDREN
                        .iter()
                        .any(|name| name.eq_ignore_ascii_case(child))
            }
            _ => false,
        }
    }
}

fn lowercase_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

/// True for an item on a drive that Dasypus never moves: the drive itself,
/// macOS's own folders, every Library folder, credentials, Time Machine
/// backups, the standard folders of another macOS, and the inside of apps,
/// libraries and virtual machines. The parent of `path` must be resolved.
pub(crate) fn stays_on_drive(path: &Path) -> bool {
    if is_hidden_volume(path) {
        return true;
    }
    let Some(parent) = path.parent() else {
        return true;
    };
    let Some(device) = device_of(parent) else {
        return true;
    };
    if device_of(path).is_some_and(|own| own != device && !is_startup_device(own)) {
        return true;
    }
    let Some(root) = drive_root_of(parent) else {
        return false;
    };
    let keeper = Keeper::of(root);
    let below: Vec<&Path> = path
        .ancestors()
        .take_while(|folder| *folder != root)
        .collect();
    let rest: Vec<String> = below
        .iter()
        .rev()
        .map(|folder| lowercase_name(folder))
        .collect();
    below.iter().any(|folder| keeper.seals(folder))
        || below[1..].iter().any(|folder| is_bundle(folder))
        || path.file_name().is_some_and(is_metadata_file)
        || keeper.keeps(&rest)
}

fn is_hidden_volume(path: &Path) -> bool {
    let mut names = path
        .components()
        .skip(1)
        .map(|part| part.as_os_str().to_string_lossy().to_lowercase());
    names.next().as_deref() == Some("volumes")
        && names
            .next()
            .is_some_and(|volume| volume.starts_with('.') || volume == LOCAL_SNAPSHOTS)
}

/// Why `folder` on a drive cannot move as a whole: something in it always
/// stays, or not all of it can be read. Reads every folder in it.
pub(crate) fn kept_inside(folder: &Path) -> Option<String> {
    let keeper = Keeper::of_drive_holding(folder)?;
    let device = device_of(folder)?;
    if is_bundle(folder) {
        return None;
    }
    let kept = Mutex::new(None);
    let control = Control::default();
    let visit = |_: usize, _: usize, entry: &Entry| {
        let path = entry.path();
        let stays = entry.facts.is_dir && (entry.facts.device != device || keeper.seals(&path));
        let descend = entry.facts.is_dir && !stays && !is_bundle(&path);
        if stays {
            lock(&kept).get_or_insert(path);
            control.stop();
        }
        Visit {
            bytes: 0,
            items: 0,
            descend,
            complete: true,
        }
    };
    let nodes = walk(vec![(0, folder.to_path_buf())], &control, None, &visit);
    if let Some(path) = lock(&kept).take() {
        return Some(format!("it holds {}, which always stays", path.display()));
    }
    nodes
        .iter()
        .any(|node| !node.complete)
        .then(|| "Dasypus cannot read everything in it to check it".to_string())
}

/// Which folders a search of a drive leaves out, besides the ones that
/// always stay in place and the inside of apps, libraries and virtual machines.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Reach {
    Everything,
    /// Not the folders whose name starts with a dot.
    Visible,
    /// Not hidden folders, Git repositories, build output or environments.
    OutsideTools,
}

/// True for the `._` files in which macOS keeps the metadata of the file with
/// the same name, on a drive whose format has no room for it.
pub(crate) fn is_metadata_file(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b"._")
}

pub(crate) struct DriveSearch<'a> {
    pub(crate) root: &'a Path,
    keeper: Keeper,
    reach: Reach,
}

impl<'a> DriveSearch<'a> {
    pub(crate) fn new(root: &'a Path, reach: Reach) -> Self {
        Self {
            root,
            keeper: Keeper::of(root),
            reach,
        }
    }

    /// False when the drive as a whole belongs to a tool that this search
    /// leaves out.
    pub(crate) fn enters_root(&self) -> bool {
        self.reach != Reach::OutsideTools || !is_tool_folder(self.root)
    }

    /// False for the names that this search never lists.
    pub(crate) fn may_list(&self, name: &OsStr) -> bool {
        !is_metadata_file(name)
            && (self.reach == Reach::Everything || !name.as_encoded_bytes().starts_with(b"."))
    }

    pub(crate) fn enters(&self, entry: &Entry, device: u64) -> bool {
        if !entry.facts.is_dir || entry.facts.device != device {
            return false;
        }
        let path = entry.path();
        let name = lowercase_name(&path);
        !is_bundle_name(&name)
            && (self.reach == Reach::Everything || !name.starts_with('.'))
            && !self.keeper.seals(&path)
            && (self.reach != Reach::OutsideTools || !is_tool_folder(&path))
    }

    /// True when the search would come to `path`, so every folder above it
    /// is still a real folder on this drive that the search enters.
    pub(crate) fn reaches(&self, path: &Path) -> bool {
        if !path.file_name().is_some_and(|name| self.may_list(name)) || !self.enters_root() {
            return false;
        }
        let Some(device) = device_of(self.root).filter(|&device| device_of(path) == Some(device))
        else {
            return false;
        };
        let Some(parents) = path
            .parent()
            .and_then(|parent| parent.strip_prefix(self.root).ok())
        else {
            return false;
        };
        let mut directory = self.root.to_path_buf();
        parents.components().all(|part| {
            let folder = directory.join(part);
            let entered = matches!(part, Component::Normal(_))
                && fs::symlink_metadata(&folder).is_ok_and(|metadata| {
                    let entry = Entry {
                        directory: &directory,
                        name: part.as_os_str(),
                        facts: EntryFacts::from(&metadata),
                    };
                    self.enters(&entry, device)
                });
            directory = folder;
            entered
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duplicates::scan_duplicates_on;
    use crate::model::{CleanCategory, CleanItem, OperationResult};
    use crate::scanner::{
        is_protected_disk_path, measure_tree, scan_build_folders_on, scan_installers_on,
        scan_large_files_on, ScanResult,
    };
    use crate::system::drive_trash_size;
    use crate::test_support::{fixture_home, go, TestDrive};
    use crate::trash::{trash_disk_items, trash_drive_items, trash_items};
    use crate::virtual_machines::scan_virtual_machines_on;
    use std::time::Duration;

    const FILE: usize = 1_200_000;

    fn mount(root: &str, source: &str, file_system: &str, flags: libc::c_int) -> Mount {
        Mount {
            source: source.to_string(),
            root: PathBuf::from(root),
            file_system: file_system.to_string(),
            flags: flags as u32,
            total: 1_000,
            available: 400,
        }
    }

    fn found(result: &ScanResult<CleanItem>, root: &Path) -> Vec<String> {
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let mut names: Vec<String> = result
            .items
            .iter()
            .map(|item| {
                assert!(!item.selected);
                item.path.strip_prefix(root).unwrap().display().to_string()
            })
            .collect();
        names.sort();
        names
    }

    fn tick(mut items: Vec<CleanItem>, name: &str) -> Vec<CleanItem> {
        for item in &mut items {
            item.selected = item.name == name;
        }
        assert!(items.iter().any(|item| item.selected), "{name}");
        items
    }

    fn assert_moved_to_its_own_trash(result: &OperationResult, drive: &Drive, path: &Path) {
        assert_eq!(result.failures, Vec::<String>::new());
        assert_eq!(result.moved_paths, [path.to_path_buf()]);
        assert!(fs::symlink_metadata(path).is_err());
        let thrown = drive.trash_folder().join(path.file_name().unwrap());
        assert!(
            fs::symlink_metadata(&thrown).is_ok(),
            "{}",
            thrown.display()
        );
    }

    #[test]
    fn the_list_holds_what_finder_shows_and_nothing_else() {
        let mounts = vec![
            mount("/", "/dev/disk3s1s1", "apfs", libc::MNT_LOCAL),
            mount(
                "/Volumes/Recovery",
                "/dev/disk3s3",
                "apfs",
                libc::MNT_LOCAL | libc::MNT_DONTBROWSE,
            ),
            mount("/System/Volumes/Data", "/dev/disk3s5", "apfs", 0),
            mount("/Users/me/mount", "/dev/disk7s1", "apfs", libc::MNT_LOCAL),
            mount("/Volumes/Share", "//me@server/Share", "smbfs", 0),
            mount("/Volumes/card", "/dev/disk8s1", "exfat", libc::MNT_LOCAL),
            mount(
                "/Volumes/Installer",
                "/dev/disk9s1",
                "hfs",
                libc::MNT_LOCAL | libc::MNT_RDONLY,
            ),
            mount("/Volumes/Backup", "/dev/disk10s2", "apfs", libc::MNT_LOCAL),
        ];
        let drives = drives_among(mounts, &BackupRoles::default(), || {
            Some(vec!["/dev/disk10s2".to_string()])
        });
        let facts: Vec<_> = drives
            .iter()
            .map(|drive| (drive.name.as_str(), drive.is_network, drive.lock))
            .collect();
        assert_eq!(
            facts,
            [
                ("Backup", false, Some(DriveLock::TimeMachine)),
                ("card", false, None),
                ("Installer", false, Some(DriveLock::ReadOnly)),
                ("Share", true, None),
            ]
        );
        assert_eq!((drives[1].total, drives[1].used()), (1_000, 600));
    }

    #[test]
    fn only_an_answer_about_a_volume_is_kept() {
        let roles = BackupRoles::default();
        let backup = mount("/Volumes/Backup", "/dev/disk10s2", "apfs", 0);
        let work = mount("/Volumes/Work", "/dev/disk6s1", "apfs", 0);
        let devices = || Some(vec!["/dev/disk10s2".to_string()]);
        let runs_again = || panic!("diskutil runs again");
        assert_eq!(roles.holds_backups(&backup, Some("B"), || None), None);
        assert_eq!(roles.holds_backups(&backup, Some("B"), devices), Some(true));
        assert_eq!(
            roles.holds_backups(&backup, Some("B"), runs_again),
            Some(true)
        );
        assert_eq!(roles.holds_backups(&work, Some("W"), devices), Some(false));
        assert_eq!(
            roles.holds_backups(&work, Some("W"), runs_again),
            Some(false)
        );
        let swapped = mount("/Volumes/Work", "/dev/disk10s2", "apfs", 0);
        assert_eq!(
            roles.holds_backups(&swapped, Some("S"), devices),
            Some(true),
            "a new volume at a known path is looked up"
        );
        let card = mount("/Volumes/card", "/dev/disk8s1", "exfat", 0);
        assert_eq!(
            roles.holds_backups(&card, Some("C"), runs_again),
            Some(false)
        );
    }

    #[test]
    fn a_drive_that_cannot_be_checked_for_backups_is_locked() {
        let lock_of = |flags, answer: Option<bool>| {
            mount("/Volumes/Work", "/dev/disk6s1", "apfs", flags)
                .into_drive(|_, _| answer)
                .lock
        };
        assert_eq!(lock_of(0, Some(false)), None);
        assert_eq!(lock_of(0, None), Some(DriveLock::Unchecked));
        assert_eq!(lock_of(libc::MNT_RDONLY, None), Some(DriveLock::ReadOnly));
        assert_eq!(
            lock_of(libc::MNT_RDONLY, Some(true)),
            Some(DriveLock::TimeMachine)
        );
        assert_eq!(either_if_known(Some(false), None), None);
        assert_eq!(either_if_known(None, Some(true)), Some(true));
        let failed = drives_among(
            vec![mount("/Volumes/Work", "/dev/disk6s1", "apfs", 0)],
            &BackupRoles::default(),
            || None,
        );
        assert_eq!(failed[0].lock, Some(DriveLock::Unchecked));
    }

    #[test]
    fn a_backup_volume_without_markers_is_locked_in_every_view() {
        let test = TestDrive::new("APFS");
        test.plant("folder/Tool.dmg", 5_000);
        let (before, home) = (test.drive(), fixture_home());
        assert_eq!(before.lock, None);
        let uuid = before.uuid.clone().unwrap();
        lock(&BACKUP_ROLES.0).insert(uuid, true);
        assert_eq!(test.drive().lock, Some(DriveLock::TimeMachine));
        let tree = measure_tree(&test.root, &go()).unwrap();
        let mut listed = tree.list(&test.root, &home).unwrap().items;
        assert!(listed.iter().all(|item| item.protected));
        listed.retain(|item| item.name == "folder");
        let items = tick(scan_installers_on(&before, &go()).items, "Tool.dmg");
        for result in [
            trash_drive_items(&items, &before, &home),
            trash_disk_items(&listed, &test.root, Some(&before), &home),
        ] {
            assert_eq!(result.moved, 0);
            assert!(result.failures[0].contains("holds Time Machine backups"));
        }
    }

    #[test]
    fn a_volume_outside_the_volumes_folder_is_a_drive_with_its_own_rules() {
        let home = crate::test_support::fresh_scratch("drive-in-home");
        let point = home.join("mounts/work");
        let test = TestDrive::mounted_on(
            &point,
            &[("folder/a.txt", 10), ("old/.ssh/key", 10), (".ssh/key", 10)],
            true,
        );
        let point = fs::canonicalize(&point).unwrap();
        let drive = Drive::holding(&point.join("folder")).expect("a drive");
        assert_eq!(fs::canonicalize(&drive.root).unwrap(), point);
        assert_eq!(drive.lock, Some(DriveLock::ReadOnly));
        assert!(
            !has_trash(&point.join("folder/a.txt")),
            "a read-only volume has no Trash, wherever it is mounted"
        );
        for kept in ["", ".ssh", ".ssh/key", "old/.ssh"] {
            assert!(is_protected_disk_path(&point.join(kept), &home), "{kept}");
        }
        assert!(!is_protected_disk_path(&point.join("folder"), &home));
        let listed = measure_tree(&point, &go())
            .unwrap()
            .list(&point, &home)
            .unwrap();
        assert!(listed.items.iter().all(|item| item.protected));
        drop(test);
        assert_eq!(Drive::holding(&point), None);
    }

    #[test]
    fn a_volume_mounted_inside_a_searched_folder_is_no_item_of_it() {
        let outer = crate::test_support::fresh_scratch("drive-with-a-volume");
        fs::create_dir_all(outer.join("sub")).unwrap();
        fs::write(outer.join("sub/Real.pkg"), "x").unwrap();
        let drive = Drive {
            root: outer.clone(),
            ..mount("/Volumes/Work", "/dev/disk6s1", "apfs", 0).into_drive(|_, _| Some(false))
        };
        for name in ["Archive.pkg", "sub/Guest.utm"] {
            let point = outer.join(name);
            let inner = TestDrive::mounted_on(&point, &[("a.txt", 10)], false);
            let is_listed = || {
                let mut names = found(&scan_installers_on(&drive, &go()), &outer);
                names.extend(found(&scan_virtual_machines_on(&drive, &go()), &outer));
                names.iter().any(|listed| listed == name)
            };
            assert!(!is_listed(), "{name} is another volume");
            assert!(!DriveSearch::new(&outer, Reach::Everything).reaches(&point));
            assert!(is_protected_disk_path(&point, &outer));
            drop(inner);
            assert!(is_listed(), "{name} is an ordinary folder again");
            assert!(DriveSearch::new(&outer, Reach::Everything).reaches(&point));
        }
    }

    #[test]
    fn a_volume_is_recognized_by_its_id_after_it_was_connected_again() {
        let drive = |source: &str, uuid: Option<&str>| Drive {
            uuid: uuid.map(str::to_string),
            ..mount("/Volumes/Work", source, "apfs", 0).into_drive(|_, _| Some(false))
        };
        let known = drive("/dev/disk6s1", Some("A"));
        assert!(known.is_same_volume(&drive("/dev/disk9s1", Some("A"))));
        assert!(!known.is_same_volume(&drive("/dev/disk6s1", Some("B"))));
        assert!(!known.is_same_volume(&drive("/dev/disk6s1", None)));
        let share = drive("//me@server/Work", None);
        assert!(share.is_same_volume(&share.clone()));
        assert!(!share.is_same_volume(&drive("//me@other/Work", None)));
    }

    #[test]
    fn the_startup_disk_is_not_a_drive() {
        assert_eq!(Drive::holding(Path::new("/")), None);
        assert_eq!(Drive::holding(&fixture_home()), None);
        assert_eq!(Drive::holding(Path::new("/Volumes")), None);
        assert_eq!(
            Drive::holding(Path::new("/Volumes/NoSuchDisk-DasypusTest")),
            None
        );
        assert!(has_trash(&fixture_home()));
    }

    #[test]
    fn hidden_test_drives_never_show_in_the_list() {
        let test = TestDrive::new("APFS");
        assert!(mounts().iter().any(|mount| mount.root == test.root));
        assert!(!mounted_drives().iter().any(|drive| drive.root == test.root));
    }

    fn plant_a_working_drive(test: &TestDrive) {
        for (path, bytes) in [
            ("Movies/old.mov", FILE),
            ("Movies/copy of old.mov", FILE),
            ("Install/Tool.dmg", 5_000),
            ("Install/deep/er/Other.pkg", 5_000),
            ("Install/Bundle.mpkg/Contents/Info.plist", 100),
            ("Install macOS Test.app/Contents/Info.plist", 100),
            ("App.app/Contents/Resources/Inside.pkg", FILE),
            ("project/Cargo.toml", 10),
            ("project/target/CACHEDIR.TAG", 10),
            ("project/target/debug/out.bin", FILE),
            (".tools/other/Cargo.toml", 10),
            (".tools/other/target/CACHEDIR.TAG", 10),
            (".tools/hidden.iso", 5_000),
            ("repo/.git/config", 10),
            ("repo/asset.pkg", FILE),
            ("Machines/a/b/c/d/Linux.utm/Data/disk.qcow2", FILE),
            ("Backup.sparsebundle/bands/0", FILE),
            ("old-home/Library/Preferences/x.plist", 10),
            ("old-home/Library/Caches/big.bin", FILE),
            ("old-home/.ssh/id_ed25519.pkg", 100),
        ] {
            test.plant(path, bytes);
        }
    }

    fn a_drive_is_searched_and_cleaned(file_system: &str) {
        let test = TestDrive::new(file_system);
        plant_a_working_drive(&test);
        let (drive, home, root) = (test.drive(), fixture_home(), test.root.as_path());
        assert_eq!(drive.lock, None);

        let installers = scan_installers_on(&drive, &go());
        assert_eq!(
            found(&installers, root),
            [
                "Install macOS Test.app",
                "Install/Bundle.mpkg",
                "Install/Tool.dmg",
                "Install/deep/er/Other.pkg",
            ]
        );
        let large = scan_large_files_on(&drive, &home, 1_000_000, Duration::ZERO, &go());
        assert_eq!(
            found(&large, root),
            [
                "Movies/copy of old.mov",
                "Movies/old.mov",
                "project/target/debug/out.bin",
                "repo/asset.pkg",
            ]
        );
        let builds = scan_build_folders_on(&drive, &go());
        assert_eq!(found(&builds, root), ["project/target"]);
        let machines = scan_virtual_machines_on(&drive, &go());
        assert_eq!(found(&machines, root), ["Machines/a/b/c/d/Linux.utm"]);
        let copies = scan_duplicates_on(&drive, &go());
        assert_eq!(
            found(&copies, root),
            ["Movies/copy of old.mov", "Movies/old.mov"]
        );
        assert_eq!(drive_trash_size(&drive, &go()).unwrap().bytes, 0);

        let copy = copies
            .items
            .iter()
            .find(|item| item.category == CleanCategory::Duplicate)
            .unwrap()
            .clone();
        for (items, name) in [
            (installers.items, "Tool.dmg".to_string()),
            (large.items, "asset.pkg".to_string()),
            (builds.items, "target".to_string()),
            (machines.items, "Linux.utm".to_string()),
            (copies.items, copy.name.clone()),
        ] {
            let items = tick(items, &name);
            let path = items
                .iter()
                .find(|item| item.selected)
                .unwrap()
                .path
                .clone();
            let as_home_items = trash_items(&items, &home);
            assert_eq!(as_home_items.moved, 0, "the home guard refuses {name}");
            let result = trash_drive_items(&items, &drive, &home);
            assert_moved_to_its_own_trash(&result, &drive, &path);
        }
        assert!(drive_trash_size(&drive, &go()).unwrap().bytes > 0);
    }

    #[test]
    fn an_apfs_drive_is_searched_and_cleaned() {
        a_drive_is_searched_and_cleaned("APFS");
    }

    #[test]
    fn an_exfat_drive_is_searched_and_cleaned() {
        a_drive_is_searched_and_cleaned("ExFAT");
    }

    #[test]
    fn a_fat_drive_is_searched_and_cleaned() {
        a_drive_is_searched_and_cleaned("MS-DOS");
    }

    #[test]
    fn a_mac_os_extended_drive_is_searched_and_cleaned() {
        a_drive_is_searched_and_cleaned("HFS+");
    }

    #[test]
    fn the_guard_refuses_what_the_search_of_the_drive_would_not_reach() {
        let test = TestDrive::new("APFS");
        plant_a_working_drive(&test);
        let (drive, home) = (test.drive(), fixture_home());
        let outside = crate::test_support::fresh_scratch("drive-outside");
        fs::write(outside.join("Linked.dmg"), "x").unwrap();
        std::os::unix::fs::symlink(&outside, test.root.join("link")).unwrap();
        test.plant("Install/._Tool.dmg", 100);
        for (path, category) in [
            (
                "App.app/Contents/Resources/Inside.pkg",
                CleanCategory::Installer,
            ),
            (".tools/hidden.iso", CleanCategory::Installer),
            ("repo/asset.pkg", CleanCategory::Installer),
            ("link/Linked.dmg", CleanCategory::Installer),
            ("Install/._Tool.dmg", CleanCategory::Installer),
            ("Movies/old.mov", CleanCategory::Installer),
            ("Movies/old.mov", CleanCategory::BuildFolder),
            ("Movies/old.mov", CleanCategory::VirtualMachine),
            ("Movies/old.mov", CleanCategory::Cache),
            ("Movies/old.mov", CleanCategory::Leftover),
            ("Movies", CleanCategory::LargeFile),
            ("Movies/../Movies/old.mov", CleanCategory::LargeFile),
            (
                "Machines/a/b/c/d/Linux.utm/Data/disk.qcow2",
                CleanCategory::LargeFile,
            ),
            ("Backup.sparsebundle/bands/0", CleanCategory::LargeFile),
            ("old-home/Library/Caches/big.bin", CleanCategory::LargeFile),
            (".tools/other/target", CleanCategory::BuildFolder),
        ] {
            let path = test.root.join(path);
            let mut item = CleanItem::unselected(path.clone(), category, "item".to_string());
            item.identity = crate::scanner::item_identity(&path);
            item.selected = true;
            assert!(item.identity.is_some(), "{} exists", path.display());
            let result = trash_drive_items(&[item], &drive, &home);
            assert_eq!(result.moved, 0, "{} as {category:?}", path.display());
            assert_eq!(result.failures.len(), 1);
            assert!(fs::symlink_metadata(&path).is_ok());
        }
    }

    #[test]
    fn a_read_only_drive_can_be_viewed_and_nothing_on_it_moves() {
        let test = TestDrive::read_only("HFS+", &[("folder/Tool.dmg", 5_000)]);
        let (drive, home) = (test.drive(), fixture_home());
        assert_eq!(drive.lock, Some(DriveLock::ReadOnly));
        let tree = measure_tree(&test.root, &go()).unwrap();
        let mut listed = tree.list(&test.root, &home).unwrap().items;
        assert!(!listed.is_empty() && listed.iter().all(|item| item.protected));
        listed.retain(|item| item.name == "folder");
        let items = tick(scan_installers_on(&drive, &go()).items, "Tool.dmg");
        let reason = format!("{} is read-only", drive.name);
        for result in [
            trash_drive_items(&items, &drive, &home),
            trash_disk_items(&listed, &test.root, Some(&drive), &home),
        ] {
            assert_eq!(result.moved, 0);
            assert!(
                result.failures[0].contains(&reason),
                "{:?}",
                result.failures
            );
        }
    }

    #[test]
    fn a_time_machine_disk_can_be_viewed_and_nothing_on_it_moves() {
        for marker in ["Backups.backupdb/Mac/x", "backup_manifest.plist"] {
            let test = TestDrive::new("HFS+");
            let unmarked = test.drive();
            test.plant(marker, 10);
            test.plant("folder/Tool.dmg", 5_000);
            assert_eq!(test.drive().lock, Some(DriveLock::TimeMachine));
            let tree = measure_tree(&test.root, &go()).unwrap();
            let listed = tree.list(&test.root, &fixture_home()).unwrap().items;
            assert!(listed.iter().all(|item| item.protected));
            let items = tick(scan_installers_on(&unmarked, &go()).items, "Tool.dmg");
            let result = trash_drive_items(&items, &unmarked, &fixture_home());
            assert_eq!(result.moved, 0);
            assert!(result.failures[0].contains("holds Time Machine backups"));
        }
    }

    #[test]
    fn a_drive_that_is_gone_fails_every_item_with_its_name() {
        let test = TestDrive::new("APFS");
        test.plant("one/A.dmg", 5_000);
        test.plant("one/B.dmg", 5_000);
        let (drive, home) = (test.drive(), fixture_home());
        let mut items = scan_installers_on(&drive, &go()).items;
        items.iter_mut().for_each(|item| item.selected = true);
        let tree = measure_tree(&test.root, &go()).unwrap();
        let mut listed = tree.list(&test.root, &home).unwrap().items;
        listed.retain(|item| item.name == "one");
        test.eject();
        assert!(!drive.is_connected());
        let gone = format!("{} is no longer connected", drive.name);
        for (result, count) in [
            (trash_drive_items(&items, &drive, &home), 2),
            (
                trash_disk_items(&listed, &test.root, Some(&drive), &home),
                1,
            ),
        ] {
            assert_eq!(result.moved, 0);
            assert_eq!(result.failures.len(), count);
            assert!(result
                .failures
                .iter()
                .all(|failure| failure.contains(&gone)));
        }
    }

    #[test]
    fn a_drive_with_macos_keeps_its_system_and_home_folders() {
        let test = TestDrive::new("APFS");
        for path in [
            "System/Library/x",
            "Library/Fonts/a.ttf",
            "usr/local/lib/x",
            "private/etc/hosts",
            "Applications/Old.app/x",
            "Applications/Utilities/Tool.app/x",
            "Users/sam/Documents/report.txt",
            "Users/sam/Library/Preferences/x.plist",
            "Users/sam/.ssh/id",
            "Users/sam/.zshrc",
            "Data/System/file",
        ] {
            test.plant(path, 10);
        }
        let is_protected =
            |path: &str| is_protected_disk_path(&test.root.join(path), &fixture_home());
        for kept in [
            "System",
            "System/Library/x",
            "SYSTEM/library/x",
            "Library/Fonts/a.ttf",
            "usr/local/lib/x",
            "private/etc/hosts",
            "Applications",
            "Applications/Utilities",
            "Applications/Utilities/Tool.app",
            "Applications/Old.app/x",
            "Users",
            "Users/sam",
            "Users/sam/Documents",
            "Users/sam/Library",
            "Users/sam/Library/Preferences/x.plist",
            "Users/sam/.ssh/id",
            "Users/sam/.zshrc",
            ".Trashes",
            ".Spotlight-V100",
        ] {
            assert!(is_protected(kept), "{kept}");
        }
        for movable in [
            "Applications/Old.app",
            "Users/sam/Documents/report.txt",
            "Data",
            "Data/System",
        ] {
            assert!(!is_protected(movable), "{movable}");
        }
        assert!(is_protected_disk_path(&test.root, &fixture_home()));
    }

    #[test]
    fn a_plain_drive_keeps_libraries_credentials_and_network_backups_only() {
        let test = TestDrive::new("APFS");
        for path in [
            "Library/books.txt",
            "copy/Library/Preferences/x.plist",
            "copy/.gnupg/key",
            "Mac.sparsebundle/com.apple.TimeMachine.MachineID.plist",
            "Mac.sparsebundle/bands/0",
            "Own.sparsebundle/bands/0",
            "machines/Linux.utm/Data/disk.qcow2",
            "photos/a.jpg",
            "photos/._a.jpg",
        ] {
            test.plant(path, 10);
        }
        let is_protected =
            |path: &str| is_protected_disk_path(&test.root.join(path), &fixture_home());
        for kept in [
            "copy/Library",
            "copy/Library/Preferences/x.plist",
            "copy/.gnupg/key",
            "Mac.sparsebundle",
            "Mac.sparsebundle/bands/0",
            "Own.sparsebundle/bands/0",
            "machines/Linux.utm/Data",
            "photos/._a.jpg",
        ] {
            assert!(is_protected(kept), "{kept}");
        }
        for movable in [
            "Library",
            "Library/books.txt",
            "Own.sparsebundle",
            "machines/Linux.utm",
            "photos/a.jpg",
        ] {
            assert!(!is_protected(movable), "{movable}");
        }
        assert!(is_protected_disk_path(
            Path::new("/Volumes/.timemachine/x/2026-12-24/file"),
            &fixture_home()
        ));
    }

    #[test]
    fn a_folder_that_holds_something_that_stays_does_not_move_either() {
        let test = TestDrive::new("APFS");
        for path in [
            "old-home/Library/Preferences/x.plist",
            "old-home/notes.txt",
            "keys/deep/er/.gnupg/key",
            "apps/Tool.app/Contents/Library/Preferences/x.plist",
            "plain/a/b.txt",
        ] {
            test.plant(path, 10);
        }
        let (drive, home) = (test.drive(), fixture_home());
        let tree = measure_tree(&test.root, &go()).unwrap();
        let listed = |folder: &str| {
            let mut items = tree.list(&test.root.join(folder), &home).unwrap().items;
            items.retain(|item| !item.name.starts_with('.'));
            items.sort_by(|a, b| a.name.cmp(&b.name));
            items
        };
        let protected = |folder: &str| -> Vec<(String, bool)> {
            let facts = |item: crate::model::DiskItem| (item.name, item.protected);
            listed(folder).into_iter().map(facts).collect()
        };
        let row = |name: &str, protected: bool| (name.to_string(), protected);
        assert_eq!(
            protected(""),
            [
                row("apps", false),
                row("keys", true),
                row("old-home", true),
                row("plain", false),
            ]
        );
        assert_eq!(protected("keys/deep"), [row("er", true)]);
        assert_eq!(protected("apps"), [row("Tool.app", false)]);

        let result = trash_disk_items(&listed(""), &test.root, Some(&drive), &home);
        assert_eq!(result.moved, 2, "{:?}", result.failures);
        assert_eq!(result.failures.len(), 2);
        assert!(result.failures[0].contains("keys/deep/er/.gnupg, which always stays"));
        assert!(result.failures[1].contains("old-home/Library, which always stays"));
        assert!(test.root.join("old-home/notes.txt").exists());
    }

    #[test]
    fn what_cannot_be_read_on_a_drive_stays() {
        use std::os::unix::fs::PermissionsExt;
        let test = TestDrive::new("APFS");
        test.plant("sam/Library/Preferences/x.plist", 10);
        test.plant("locked/inside/a.txt", 10);
        let (drive, home) = (test.drive(), fixture_home());
        let close = |path: &str, mode: u32| {
            fs::set_permissions(test.root.join(path), fs::Permissions::from_mode(mode)).unwrap();
        };
        close("sam/Library", 0);
        close("locked/inside", 0);
        assert_eq!(
            exists_if_known(&test.root.join("sam/Library/Preferences")),
            None
        );
        assert!(is_protected_disk_path(
            &test.root.join("sam/Library"),
            &home
        ));
        let tree = measure_tree(&test.root, &go()).unwrap();
        let mut listed = tree.list(&test.root, &home).unwrap().items;
        listed.retain(|item| item.name == "locked");
        assert_eq!(listed.len(), 1);
        let result = trash_disk_items(&listed, &test.root, Some(&drive), &home);
        assert_eq!(result.moved, 0);
        assert!(result.failures[0].contains("cannot read everything in it"));
        close("sam/Library", 0o700);
        close("locked/inside", 0o700);
    }

    #[test]
    fn a_drive_that_is_a_project_as_a_whole_lists_no_installer_or_copy() {
        let test = TestDrive::new("APFS");
        test.plant(".git/config", 10);
        test.plant("release/Tool.dmg", FILE);
        test.plant("release/copy of Tool.dmg", FILE);
        let drive = test.drive();
        assert!(scan_installers_on(&drive, &go()).items.is_empty());
        assert!(scan_duplicates_on(&drive, &go()).items.is_empty());
        let item = test.root.join("release/Tool.dmg");
        assert!(!DriveSearch::new(&test.root, Reach::OutsideTools).reaches(&item));
        assert!(DriveSearch::new(&test.root, Reach::Everything).reaches(&item));
    }

    #[test]
    fn a_hidden_bundle_on_a_drive_is_not_listed() {
        let test = TestDrive::new("APFS");
        for path in [
            "vm/.hidden.utm/Data/disk.qcow2",
            "vm/Shown.utm/Data/disk.qcow2",
            "set/.hidden.pkg",
            "set/Shown.pkg",
        ] {
            test.plant(path, 5_000);
        }
        let drive = test.drive();
        assert_eq!(
            found(&scan_installers_on(&drive, &go()), &test.root),
            ["set/Shown.pkg"]
        );
        assert_eq!(
            found(&scan_virtual_machines_on(&drive, &go()), &test.root),
            ["vm/Shown.utm"]
        );
        for hidden in ["vm/.hidden.utm", "set/.hidden.pkg"] {
            let search = DriveSearch::new(&test.root, Reach::Visible);
            assert!(!search.reaches(&test.root.join(hidden)), "{hidden}");
        }
    }

    #[test]
    fn a_linked_trash_folder_is_not_measured() {
        let test = TestDrive::new("APFS");
        test.plant("elsewhere/big.bin", FILE);
        let drive = test.drive();
        let trash = drive.trash_folder();
        fs::create_dir_all(trash.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(test.root.join("elsewhere"), &trash).unwrap();
        assert_eq!(drive_trash_size(&drive, &go()), None);
    }

    #[test]
    fn a_folder_on_a_drive_that_holds_the_home_folder_stays() {
        let test = TestDrive::new("APFS");
        test.plant("people/sam/notes.txt", 10);
        test.plant("people/kim/notes.txt", 10);
        let home = test.root.join("people/sam");
        assert!(is_protected_disk_path(&test.root.join("people"), &home));
        assert!(is_protected_disk_path(&home, &home));
        assert!(!is_protected_disk_path(&home.join("notes.txt"), &home));
        assert!(!is_protected_disk_path(
            &test.root.join("people/kim"),
            &home
        ));
    }
}
