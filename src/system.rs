use crate::drives::Drive;
use crate::layout::{DATA_VOLUME, PHOTOS_LIBRARY_EXTENSION};
use crate::scanner::Control;
use crate::scanner::{measure_all, Size};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, ClassType};
use objc2_foundation::{
    NSArray, NSData, NSDictionary, NSNumber, NSProcessInfo, NSPropertyListMutabilityOptions,
    NSPropertyListSerialization, NSString, NSURLVolumeAvailableCapacityForImportantUsageKey,
    NSURLVolumeAvailableCapacityKey, NSURLVolumeUUIDStringKey, NSURL,
};
use std::collections::HashMap;
use std::ffi::CString;
use std::mem::{size_of, MaybeUninit};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// CPU time each running process had used at one moment.
#[derive(Clone, Debug)]
pub struct CpuSample {
    /// Moment the sample was taken, just before `ps` ran.
    pub at: Instant,
    /// Process ID to name and total CPU time, user plus system.
    pub processes: HashMap<i32, (String, Duration)>,
}

/// Reads the CPU time of every process with `ps -A -o pid=,time=,comm=`.
/// `/bin/ps` can read system processes that Dasypus itself cannot. It
/// only reads: nothing is signalled, suspended or quit. Dasypus itself
/// is left out. An empty sample means `ps` could not run.
pub fn sample_processes() -> CpuSample {
    let at = Instant::now();
    let output = std::process::Command::new("/bin/ps")
        .args(["-A", "-o", "pid=,time=,comm="])
        .output();
    let processes = match output {
        Ok(output) if output.status.success() => parse_ps(
            &String::from_utf8_lossy(&output.stdout),
            std::process::id() as i32,
        ),
        _ => HashMap::new(),
    };
    CpuSample { at, processes }
}

/// Parses `pid time command` lines. The command is a path that may contain
/// spaces; the name is its last component.
fn parse_ps(listing: &str, own: i32) -> HashMap<i32, (String, Duration)> {
    listing
        .lines()
        .filter_map(|line| {
            let mut fields = line.trim_start().splitn(2, char::is_whitespace);
            let pid: i32 = fields.next()?.parse().ok()?;
            let rest = fields.next()?.trim_start();
            let (time, command) = rest.split_once(char::is_whitespace)?;
            let command = command.trim();
            let name = command.rsplit('/').next().filter(|name| !name.is_empty())?;
            let time = parse_cpu_time(time)?;
            (pid != own).then(|| (pid, (name.to_string(), time)))
        })
        .collect()
}

/// One running process, as `ps` lists it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProcessInfo {
    pub pid: i32,
    /// Process ID of the process that started it.
    pub ppid: i32,
    /// User ID that owns the process.
    pub uid: u32,
    /// The full command line, with its arguments.
    pub command: String,
}

/// Every running process except Dasypus itself, read with
/// `ps -A -ww -o pid=,ppid=,uid=,args=`. None when `ps` could not run or
/// listed nothing, so a caller can treat an unreadable list as "everything
/// in use".
pub fn running_processes() -> Option<Vec<ProcessInfo>> {
    let output = std::process::Command::new("/bin/ps")
        .args(["-A", "-ww", "-o", "pid=,ppid=,uid=,args="])
        .output()
        .ok()
        .filter(|output| output.status.success())?;
    let processes = parse_ps_processes(
        &String::from_utf8_lossy(&output.stdout),
        std::process::id() as i32,
    );
    (!processes.is_empty()).then_some(processes)
}

fn parse_ps_processes(listing: &str, own: i32) -> Vec<ProcessInfo> {
    listing
        .lines()
        .filter_map(|line| {
            let (pid, rest) = line.trim_start().split_once(char::is_whitespace)?;
            let (ppid, rest) = rest.trim_start().split_once(char::is_whitespace)?;
            let (uid, command) = rest.trim_start().split_once(char::is_whitespace)?;
            let pid: i32 = pid.parse().ok()?;
            let ppid: i32 = ppid.parse().ok()?;
            let uid: u32 = uid.parse().ok()?;
            let command = command.trim();
            (pid != own && !command.is_empty()).then(|| ProcessInfo {
                pid,
                ppid,
                uid,
                command: command.to_string(),
            })
        })
        .collect()
}

/// `ps` prints CPU time as `[[dd-]hh:]mm:ss.cc`, where minutes may run past 59.
fn parse_cpu_time(text: &str) -> Option<Duration> {
    let (days, clock) = match text.split_once('-') {
        Some((days, clock)) => (days.parse::<u64>().ok()?, clock),
        None => (0, text),
    };
    let parts: Vec<&str> = clock.split(':').collect();
    let (hours, minutes, seconds) = match parts.as_slice() {
        [minutes, seconds] => (0, minutes.parse::<u64>().ok()?, *seconds),
        [hours, minutes, seconds] => (
            hours.parse::<u64>().ok()?,
            minutes.parse::<u64>().ok()?,
            *seconds,
        ),
        _ => return None,
    };
    let seconds: f64 = seconds
        .parse()
        .ok()
        .filter(|value: &f64| value.is_finite() && *value >= 0.0)?;
    let whole = days
        .checked_mul(24)?
        .checked_add(hours)?
        .checked_mul(60)?
        .checked_add(minutes)?
        .checked_mul(60)?;
    Duration::from_secs(whole).checked_add(Duration::try_from_secs_f64(seconds).ok()?)
}

/// A process that kept the CPU busy for the whole window.
#[derive(Clone, Debug, PartialEq)]
pub struct HighCpu {
    /// Process ID of the busy process.
    pub pid: i32,
    /// Last path component of the process's command.
    pub name: String,
    /// Average use over the window, in percent of one core.
    pub percent: f64,
}

/// Processes whose average use between two samples is at least
/// `threshold` percent of one core, busiest first. A process that exited
/// or whose ID was reused for another name is left out.
pub fn sustained_high_cpu(first: &CpuSample, last: &CpuSample, threshold: f64) -> Vec<HighCpu> {
    let wall = last.at.saturating_duration_since(first.at).as_secs_f64();
    if wall <= 0.0 {
        return Vec::new();
    }
    let mut busy: Vec<HighCpu> = last
        .processes
        .iter()
        .filter_map(|(pid, (name, after))| {
            let (old_name, before) = first.processes.get(pid)?;
            if old_name != name {
                return None;
            }
            let percent = after.saturating_sub(*before).as_secs_f64() / wall * 100.0;
            (percent >= threshold).then(|| HighCpu {
                pid: *pid,
                name: name.clone(),
                percent,
            })
        })
        .collect();
    busy.sort_by(|a, b| b.percent.total_cmp(&a.percent));
    busy
}

/// Read-only storage figures that take longer than the 2-second metrics.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct StorageExtras {
    /// None when macOS does not let Dasypus read the Trash.
    pub trash: Option<Size>,
    /// Each item in the Trash with its size, largest first.
    pub trash_entries: Vec<StorageEntry>,
    /// Names of the Time Machine local snapshots on the startup disk. None
    /// when `tmutil` cannot list them.
    pub snapshots: Option<Vec<String>>,
}

/// Measures the Trash in `home` and lists the startup disk's local snapshots.
pub fn storage_extras(home: &Path, control: &Control) -> StorageExtras {
    let trash = trash_size(&home.join(".Trash"), control);
    StorageExtras {
        trash: trash.as_ref().map(|(size, _)| *size),
        trash_entries: trash.map(|(_, entries)| entries).unwrap_or_default(),
        snapshots: local_snapshots(),
    }
}

/// Measures what this person has in the Trash of `drive`. None when it cannot
/// be read, and for a network share without a Trash.
pub fn drive_trash_size(drive: &Drive, control: &Control) -> Option<Size> {
    let folder = drive.trash_folder();
    let is_link = |path: &Path| {
        std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink())
    };
    if folder.parent().is_some_and(is_link) || is_link(&folder) {
        return None;
    }
    match std::fs::symlink_metadata(&folder) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !drive.is_network => {
            Some(Size {
                bytes: 0,
                complete: true,
                items: Some(0),
            })
        }
        _ => trash_size(&folder, control).map(|(size, _)| size),
    }
}

fn trash_size(trash: &Path, control: &Control) -> Option<(Size, Vec<StorageEntry>)> {
    let children: Vec<PathBuf> = std::fs::read_dir(trash)
        .ok()?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<_, _>>()
        .ok()?;
    let sizes = measure_all(&children, control);
    let size = Size {
        bytes: sizes.iter().map(|size| size.bytes).sum(),
        complete: sizes.iter().all(|size| size.complete),
        items: sizes.iter().map(|size| size.items).sum(),
    };
    let mut entries: Vec<StorageEntry> = children
        .into_iter()
        .zip(sizes)
        .map(|(path, size)| StorageEntry {
            part: StoragePart::Trash,
            path,
            size,
        })
        .collect();
    largest_first(&mut entries);
    Some((size, entries))
}

fn largest_first(entries: &mut [StorageEntry]) {
    entries.sort_by(|a, b| {
        b.size
            .bytes
            .cmp(&a.size.bytes)
            .then_with(|| a.path.cmp(&b.path))
    });
}

/// Lists snapshots with `tmutil listlocalsnapshots /`, which needs no
/// administrator rights and changes nothing.
fn local_snapshots() -> Option<Vec<String>> {
    let output = std::process::Command::new("/usr/bin/tmutil")
        .args(["listlocalsnapshots", "/"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(snapshot_names(&String::from_utf8_lossy(&output.stdout)))
}

fn snapshot_names(listing: &str) -> Vec<String> {
    listing
        .lines()
        .map(str::trim)
        .filter(|line| line.starts_with("com.apple.TimeMachine."))
        .map(str::to_string)
        .collect()
}

/// How the startup disk's APFS container is used, by volume role.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct VolumeUsage {
    /// The System, Preboot, Recovery, Update and other macOS volumes.
    pub macos: u64,
    /// Each macOS volume's name and size, largest first.
    pub macos_volumes: Vec<(String, u64)>,
    /// The Data volume: apps, your files, and everything else you add.
    pub data: u64,
    /// The VM volume: swap files and the sleep image.
    pub vm: u64,
    /// Space macOS frees by itself when it needs room, such as Time Machine
    /// local snapshots. None when macOS does not report it.
    pub purgeable: Option<u64>,
}

/// Reads per-volume use with `diskutil apfs list -plist`, which needs no
/// administrator rights and changes nothing, and the purgeable estimate from
/// the Data volume's resource values.
pub fn volume_usage() -> Option<VolumeUsage> {
    let container = root_container()?;
    let mut usage = container_usage(&apfs_list()?, &container)?;
    usage.purgeable = purgeable_bytes();
    Some(usage)
}

fn apfs_list() -> Option<Vec<u8>> {
    let output = std::process::Command::new("/usr/sbin/diskutil")
        .args(["apfs", "list", "-plist"])
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

/// The devices of the APFS volumes that hold Time Machine backups. None when
/// `diskutil` gives no list.
pub(crate) fn backup_volumes() -> Option<Vec<String>> {
    volumes_with_role(&apfs_list()?, "Backup")
}

fn volumes_with_role(plist: &[u8], role: &str) -> Option<Vec<String>> {
    objc2::rc::autoreleasepool(|_| {
        let mut devices = Vec::new();
        for_each_apfs_volume(plist, |_, volume| {
            if volume_roles(volume).iter().any(|own| own == role) {
                let device = plist_value(volume, "DeviceIdentifier");
                devices.extend(
                    device
                        .as_deref()
                        .and_then(instance_of::<NSString>)
                        .map(|device| format!("/dev/{device}")),
                );
            }
        })?;
        Some(devices)
    })
}

fn root_container() -> Option<String> {
    let stats = root_statfs()?;
    let device = unsafe { std::ffi::CStr::from_ptr(stats.f_mntfromname.as_ptr()) };
    container_of(device.to_str().ok()?)
}

fn container_of(device: &str) -> Option<String> {
    let name = device.strip_prefix("/dev/")?;
    let digits = name
        .strip_prefix("disk")?
        .chars()
        .take_while(char::is_ascii_digit)
        .count();
    (digits > 0).then(|| name[..4 + digits].to_string())
}

/// Returns `object` as a `T` when the runtime says it is one. objc2 cannot
/// downcast to generic collection types, so the class is checked here.
fn instance_of<T: ClassType>(object: &AnyObject) -> Option<&T> {
    let is_kind: bool = unsafe { msg_send![object, isKindOfClass: T::class()] };
    // SAFETY: the runtime confirmed that the object is a T or a subclass.
    is_kind.then(|| unsafe { &*(object as *const AnyObject).cast::<T>() })
}

type PlistDictionary = NSDictionary<NSString, AnyObject>;
type PlistArray = NSArray<AnyObject>;

fn plist_value(dictionary: &PlistDictionary, key: &str) -> Option<Retained<AnyObject>> {
    dictionary.objectForKey(&NSString::from_str(key))
}

fn volume_roles(volume: &PlistDictionary) -> Vec<String> {
    plist_value(volume, "Roles")
        .as_deref()
        .and_then(instance_of::<PlistArray>)
        .map(|roles| {
            roles
                .iter()
                .filter_map(|role| instance_of::<NSString>(&role).map(|r| r.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

fn for_each_apfs_volume(
    plist: &[u8],
    mut visit: impl FnMut(Option<&str>, &PlistDictionary),
) -> Option<()> {
    let data = NSData::with_bytes(plist);
    let root = unsafe {
        NSPropertyListSerialization::propertyListWithData_options_format_error(
            &data,
            NSPropertyListMutabilityOptions::Immutable,
            std::ptr::null_mut(),
        )
    }
    .ok()?;
    let containers = plist_value(instance_of::<PlistDictionary>(&root)?, "Containers")?;
    for entry in instance_of::<PlistArray>(&containers)?.iter() {
        let Some(entry) = instance_of::<PlistDictionary>(&entry) else {
            continue;
        };
        let reference = plist_value(entry, "ContainerReference")
            .as_deref()
            .and_then(instance_of::<NSString>)
            .map(|reference| reference.to_string());
        let volumes = plist_value(entry, "Volumes");
        for volume in volumes
            .as_deref()
            .and_then(instance_of::<PlistArray>)
            .into_iter()
            .flat_map(|volumes| volumes.iter())
        {
            if let Some(volume) = instance_of::<PlistDictionary>(&volume) {
                visit(reference.as_deref(), volume);
            }
        }
    }
    Some(())
}

fn container_usage(plist: &[u8], container: &str) -> Option<VolumeUsage> {
    objc2::rc::autoreleasepool(|_| {
        let mut usage = VolumeUsage::default();
        let mut found = false;
        for_each_apfs_volume(plist, |reference, volume| {
            if reference != Some(container) {
                return;
            }
            found = true;
            let used = plist_value(volume, "CapacityInUse")
                .as_deref()
                .and_then(instance_of::<NSNumber>)
                .map_or(0, |number| number.unsignedLongLongValue());
            let roles = volume_roles(volume);
            if roles.iter().any(|role| role == "Data") {
                usage.data = usage.data.saturating_add(used);
            } else if roles.iter().any(|role| role == "VM") {
                usage.vm = usage.vm.saturating_add(used);
            } else {
                usage.macos = usage.macos.saturating_add(used);
                let name = plist_value(volume, "Name")
                    .as_deref()
                    .and_then(instance_of::<NSString>)
                    .map_or_else(|| roles.join(", "), |name| name.to_string());
                usage.macos_volumes.push((name, used));
            }
        })?;
        usage
            .macos_volumes
            .sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        found.then_some(usage)
    })
}

/// "Available for important use" counts space macOS can purge; plain
/// "available" does not. The difference is the purgeable space.
fn purgeable_bytes() -> Option<u64> {
    let facts = volume_facts(Path::new(DATA_VOLUME))?;
    Some(facts.important?.saturating_sub(facts.plain?))
}

/// What macOS reports about the volume mounted on a folder.
pub(crate) struct VolumeFacts {
    pub(crate) uuid: Option<String>,
    important: Option<u64>,
    plain: Option<u64>,
}

impl VolumeFacts {
    pub(crate) fn available(&self) -> Option<u64> {
        self.important.max(self.plain)
    }
}

pub(crate) fn volume_facts(root: &Path) -> Option<VolumeFacts> {
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(root.to_str()?));
        let (important, plain, uuid) = unsafe {
            (
                NSURLVolumeAvailableCapacityForImportantUsageKey,
                NSURLVolumeAvailableCapacityKey,
                NSURLVolumeUUIDStringKey,
            )
        };
        let values = url
            .resourceValuesForKeys_error(&NSArray::from_slice(&[important, plain, uuid]))
            .ok()?;
        let bytes = |key: &NSString| {
            values
                .objectForKey(key)
                .as_deref()
                .and_then(instance_of::<NSNumber>)
                .map(|number| number.longLongValue().max(0) as u64)
        };
        Some(VolumeFacts {
            uuid: values
                .objectForKey(uuid)
                .as_deref()
                .and_then(instance_of::<NSString>)
                .map(|uuid| uuid.to_string()),
            important: bytes(important),
            plain: bytes(plain),
        })
    })
}

/// Sizes of the parts of the Data volume that a list does not already
/// cover. Folders macOS does not let Dasypus read are None, never zero.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Breakdown {
    /// Desktop, Documents, Downloads, Movies, Music, Public, and Pictures
    /// without the Photos library (reading it raises a privacy prompt).
    pub files: Size,
    /// Xcode and simulator data, Rust and npm toolchains, and Homebrew.
    pub developer: Size,
    /// The folders measured for `developer`, so the caches list inside them
    /// can be taken out and not counted twice.
    pub developer_roots: Vec<PathBuf>,
    /// iPhone and iPad backups in MobileSync. None when the folder cannot be read.
    pub backups: Option<Size>,
    /// Mail and Messages data. None when neither folder can be read.
    pub mail: Option<Size>,
    /// Every folder or file measured, with its part, so the Storage view can
    /// show what each part holds. Backups list one folder per device.
    pub entries: Vec<StorageEntry>,
}

/// Part of the Data volume that a measured path counts toward.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoragePart {
    /// Personal folders such as Desktop, Documents, and Pictures.
    Files,
    /// Developer tool and toolchain folders.
    Developer,
    /// iPhone and iPad backups.
    Backups,
    /// Mail and Messages data.
    Mail,
    /// Items in the Trash.
    Trash,
}

/// One folder or file measured for the storage breakdown.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct StorageEntry {
    /// Part of the breakdown this path counts toward.
    pub part: StoragePart,
    pub path: PathBuf,
    /// Space the path takes on disk.
    pub size: Size,
}

fn children(folder: &Path) -> Option<Vec<PathBuf>> {
    let listing = std::fs::read_dir(folder).ok()?;
    Some(listing.flatten().map(|entry| entry.path()).collect())
}

/// Measures the breakdown in one parallel walk.
pub fn storage_breakdown(home: &Path, control: &Control) -> Breakdown {
    use StoragePart as Part;
    let exists = |path: &PathBuf| std::fs::symlink_metadata(path).is_ok();
    let readable = |path: &PathBuf| std::fs::read_dir(path).is_ok();
    let mut parts: Vec<(Part, PathBuf)> = Vec::new();
    for name in [
        "Desktop",
        "Documents",
        "Downloads",
        "Movies",
        "Music",
        "Public",
    ] {
        parts.push((Part::Files, home.join(name)));
    }
    if let Ok(pictures) = std::fs::read_dir(home.join("Pictures")) {
        for entry in pictures.flatten() {
            let path = entry.path();
            let photos = path
                .extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case(PHOTOS_LIBRARY_EXTENSION));
            if !photos {
                parts.push((Part::Files, path));
            }
        }
    }
    let developer_roots: Vec<PathBuf> = [
        home.join("Library/Developer"),
        home.join(".cargo"),
        home.join(".rustup"),
        home.join(".npm"),
        PathBuf::from("/opt/homebrew"),
    ]
    .into_iter()
    .filter(exists)
    .collect();
    parts.extend(
        developer_roots
            .iter()
            .map(|root| (Part::Developer, root.clone())),
    );
    let backups = children(&home.join("Library/Application Support/MobileSync/Backup"));
    let has_backups = backups.is_some();
    parts.extend(
        backups
            .into_iter()
            .flatten()
            .map(|path| (Part::Backups, path)),
    );
    let mail: Vec<PathBuf> = [home.join("Library/Mail"), home.join("Library/Messages")]
        .into_iter()
        .filter(readable)
        .collect();
    let has_mail = !mail.is_empty();
    parts.extend(mail.into_iter().map(|path| (Part::Mail, path)));
    parts.retain(|(_, path)| exists(path));

    let paths: Vec<PathBuf> = parts.iter().map(|(_, path)| path.clone()).collect();
    let sizes = measure_all(&paths, control);
    let mut entries: Vec<StorageEntry> = parts
        .into_iter()
        .zip(sizes)
        .map(|((part, path), size)| StorageEntry { part, path, size })
        .collect();
    largest_first(&mut entries);
    let total = |wanted: Part| {
        entries.iter().filter(|entry| entry.part == wanted).fold(
            Size {
                bytes: 0,
                complete: true,
                items: Some(0),
            },
            |sum, entry| Size {
                bytes: sum.bytes.saturating_add(entry.size.bytes),
                complete: sum.complete && entry.size.complete,
                items: sum.items.zip(entry.size.items).map(|(a, b)| a + b),
            },
        )
    };
    Breakdown {
        files: total(Part::Files),
        developer: total(Part::Developer),
        developer_roots,
        backups: has_backups.then(|| total(Part::Backups)),
        mail: has_mail.then(|| total(Part::Mail)),
        entries,
    }
}

/// A snapshot of this Mac's version, processor, memory, startup disk, and load.
#[derive(Clone, Debug)]
pub struct SystemStatus {
    /// macOS version as `macOS major.minor.patch`.
    pub os_version: String,
    /// Processor brand string, else the model identifier, else `Unknown processor`.
    pub processor: String,
    /// Number of threads that can run at once, or 0 when unknown.
    pub logical_cpus: usize,
    /// Physical memory use. None when macOS does not report it.
    pub memory: Option<MemoryStatus>,
    /// Startup volume capacity. None when `statfs` fails.
    pub disk: Option<DiskStatus>,
    /// Seconds since the Mac started. None when the boot time cannot be read.
    pub uptime_seconds: Option<u64>,
    /// Load averages over 1, 5, and 15 minutes. None when they cannot be read.
    pub load_average: Option<[f64; 3]>,
    /// Swap use. None when `vm.swapusage` cannot be read.
    pub swap: Option<SwapStatus>,
}

/// Swap files on the VM volume, from `vm.swapusage`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SwapStatus {
    /// Size of all swap files, in bytes.
    pub total: u64,
    /// Swap space in use, in bytes.
    pub used: u64,
}

fn swap_status() -> Option<SwapStatus> {
    let usage = sysctl_value::<libc::xsw_usage>("vm.swapusage").ok()?;
    Some(SwapStatus {
        total: usage.xsu_total,
        used: usage.xsu_used,
    })
}

/// Physical memory of this Mac.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryStatus {
    /// Installed memory, in bytes.
    pub total: u64,
    /// Active, wired, and compressed memory, in bytes, at most `total`.
    pub used: u64,
}

/// Capacity of the startup volume, from `statfs` on `/`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DiskStatus {
    /// Size of the volume, in bytes.
    pub total: u64,
    /// Free space available to a normal user, in bytes.
    pub available: u64,
    /// Files, folders and links on the System and Data volumes together, from `statfs`. None when either cannot be read.
    pub items: Option<u64>,
}

impl DiskStatus {
    /// Bytes in use: the volume size minus the space available.
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available)
    }
}

/// Reads the current system status. Values macOS does not report are None.
pub fn collect() -> SystemStatus {
    let version = NSProcessInfo::processInfo().operatingSystemVersion();
    SystemStatus {
        os_version: format!(
            "macOS {}.{}.{}",
            version.majorVersion, version.minorVersion, version.patchVersion
        ),
        processor: sysctl_string("machdep.cpu.brand_string")
            .or_else(|| sysctl_string("hw.model"))
            .unwrap_or_else(|| "Unknown processor".to_string()),
        logical_cpus: std::thread::available_parallelism()
            .map(|count| count.get())
            .unwrap_or(0),
        memory: memory_status(),
        disk: disk_status(),
        uptime_seconds: uptime(),
        load_average: load_average(),
        swap: swap_status(),
    }
}

fn memory_status() -> Option<MemoryStatus> {
    let total = sysctl_value::<u64>("hw.memsize").ok()?;
    let page_size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if page_size <= 0 {
        return None;
    }
    let mut stats = MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    #[allow(deprecated)]
    let result = unsafe {
        libc::host_statistics64(
            libc::mach_host_self(),
            libc::HOST_VM_INFO64,
            stats.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if result != libc::KERN_SUCCESS {
        return None;
    }
    let stats = unsafe { stats.assume_init() };
    let used_pages = u64::from(stats.active_count)
        .saturating_add(u64::from(stats.wire_count))
        .saturating_add(u64::from(stats.compressor_page_count));
    Some(MemoryStatus {
        total,
        used: used_pages.saturating_mul(page_size as u64).min(total),
    })
}

fn root_statfs() -> Option<libc::statfs> {
    statfs_at(Path::new("/"))
}

pub(crate) fn statfs_at(path: &Path) -> Option<libc::statfs> {
    let path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stats = MaybeUninit::<libc::statfs>::zeroed();
    if unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    Some(unsafe { stats.assume_init() })
}

fn used_items(system: Option<(u64, u64)>, data: Option<(u64, u64)>) -> Option<u64> {
    let used = |(files, free): (u64, u64)| files.saturating_sub(free);
    Some(used(system?).saturating_add(used(data?)))
}

fn disk_status() -> Option<DiskStatus> {
    let stats = root_statfs()?;
    let block_size = u64::from(stats.f_bsize);
    let data = statfs_at(Path::new(DATA_VOLUME))
        .filter(|data| data.f_mntonname != stats.f_mntonname)
        .map(|data| (data.f_files, data.f_ffree));
    Some(DiskStatus {
        total: stats.f_blocks.saturating_mul(block_size),
        available: stats.f_bavail.saturating_mul(block_size),
        items: used_items(Some((stats.f_files, stats.f_ffree)), data),
    })
}

fn uptime() -> Option<u64> {
    let boot = sysctl_value::<libc::timeval>("kern.boottime").ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
    Some(now.saturating_sub(boot.tv_sec).max(0) as u64)
}

fn load_average() -> Option<[f64; 3]> {
    let mut load = [0.0; 3];
    if unsafe { libc::getloadavg(load.as_mut_ptr(), 3) } == 3 {
        Some(load)
    } else {
        None
    }
}

fn sysctl_value<T: Copy>(name: &str) -> std::io::Result<T> {
    let name = CString::new(name).unwrap();
    let mut value = MaybeUninit::<T>::zeroed();
    let mut size = size_of::<T>();
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 || size != size_of::<T>() {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { value.assume_init() })
}

fn sysctl_string(name: &str) -> Option<String> {
    let name = CString::new(name).ok()?;
    let mut size = 0;
    let result = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 || size == 0 || size > 4096 {
        return None;
    }
    let mut buffer = vec![0_u8; size];
    if unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return None;
    }
    let end = buffer.iter().position(|byte| *byte == 0).unwrap_or(size);
    let value = String::from_utf8_lossy(&buffer[..end]).trim().to_string();
    (!value.is_empty()).then_some(value)
}

/// Whether macOS gives Dasypus Full Disk Access.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FullDiskAccess {
    Granted,
    Missing,
    /// The probe file is gone or could not be opened for another reason.
    Unknown,
}

/// The privacy database of the Mac. macOS lets only apps with Full Disk
/// Access open it, although its file mode lets everyone read it.
pub const PRIVACY_DATABASE: &str = "/Library/Application Support/com.apple.TCC/TCC.db";

/// Opens and closes `probe`, normally `PRIVACY_DATABASE`. Nothing is read.
pub fn full_disk_access(probe: &Path) -> FullDiskAccess {
    match std::fs::File::open(probe) {
        Ok(_) => FullDiskAccess::Granted,
        Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => {
            FullDiskAccess::Missing
        }
        Err(_) => FullDiskAccess::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::fresh_scratch;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_probe_that_opens_means_access_is_granted() {
        let file = fresh_scratch("fda-granted").join("TCC.db");
        std::fs::write(&file, b"").unwrap();
        assert_eq!(full_disk_access(&file), FullDiskAccess::Granted);
    }

    #[test]
    fn a_probe_that_is_refused_means_access_is_missing() {
        let file = fresh_scratch("fda-missing").join("TCC.db");
        std::fs::write(&file, b"").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
        let access = full_disk_access(&file);
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(access, FullDiskAccess::Missing);
    }

    #[test]
    fn a_probe_that_is_gone_says_nothing_about_access() {
        let folder = fresh_scratch("fda-unknown");
        assert_eq!(
            full_disk_access(&folder.join("TCC.db")),
            FullDiskAccess::Unknown
        );
    }

    #[test]
    #[ignore]
    /// Reads the real Mac. Passes only for a process that has Full Disk
    /// Access: `cargo test -- --ignored the_real_probe`.
    fn the_real_probe_opens_for_a_process_with_full_disk_access() {
        assert_eq!(
            full_disk_access(Path::new(PRIVACY_DATABASE)),
            FullDiskAccess::Granted
        );
    }

    #[test]
    fn cpu_time_rejects_values_that_overflow() {
        assert_eq!(parse_cpu_time("0:1e30"), None);
        assert_eq!(parse_cpu_time("0:00:1e30"), None);
        assert_eq!(parse_cpu_time("18446744073709551615-00:00:00"), None);
        assert_eq!(parse_cpu_time("18446744073709551615:00"), None);
        assert_eq!(
            parse_cpu_time("1-02:03:04.50"),
            Some(Duration::from_millis(93_784_500))
        );
        assert!(parse_ps("1 0:1e30 /bin/x\n2 0:01.00 /bin/y\n", 0).contains_key(&2));
    }

    #[test]
    fn running_processes_keep_ids_owner_and_arguments_and_skip_this_process_and_junk() {
        let listing = "  1     0     0 /sbin/launchd\n42 1 501 /Applications/Dasypus.app/Contents/MacOS/dasypus\n\
            70842 70800   501 /Users/me/.local/bin/uv tool uvx mcp-for-blender==2.1.9\n\
            x 1 0 /bin/odd\n8 x 0 /bin/odd\n9 1 x /bin/odd\n7\n7 1\n7 1 0\n\n 9    \n50892 1 501 claude\n";
        let process = |pid, ppid, uid, command: &str| ProcessInfo {
            pid,
            ppid,
            uid,
            command: command.to_string(),
        };
        assert_eq!(
            parse_ps_processes(listing, 42),
            [
                process(1, 0, 0, "/sbin/launchd"),
                process(
                    70842,
                    70800,
                    501,
                    "/Users/me/.local/bin/uv tool uvx mcp-for-blender==2.1.9"
                ),
                process(50892, 1, 501, "claude"),
            ]
        );
        assert!(parse_ps_processes("", 1).is_empty());
    }

    #[test]
    fn live_running_processes_list_launchd_and_the_parent_but_not_this_process() {
        let processes = running_processes().expect("ps runs");
        assert!(processes.iter().any(|process| process.pid == 1
            && process.uid == 0
            && process.command == "/sbin/launchd"));
        let own = std::env::current_exe().unwrap();
        assert!(!processes
            .iter()
            .any(|process| process.command.starts_with(&*own.to_string_lossy())));
        // SAFETY: getppid and getuid have no preconditions and cannot fail.
        let (parent, uid) = unsafe { (libc::getppid(), libc::getuid()) };
        assert!(processes
            .iter()
            .any(|process| process.pid == parent && process.uid == uid));
    }

    #[test]
    fn live_status_has_real_metrics() {
        let status = collect();
        assert!(status.os_version.starts_with("macOS "));
        assert!(status.logical_cpus > 0);
        let memory = status.memory.expect("memory metrics");
        assert!(memory.total > 0);
        assert!(memory.used <= memory.total);
        let disk = status.disk.expect("disk metrics");
        assert!(disk.total > 0);
        assert!(disk.available <= disk.total);
        assert!(disk.items.is_some_and(|items| items > 0));
        assert!(status.uptime_seconds.is_some());
        assert!(status.load_average.is_some());
        let swap = status.swap.expect("swap metrics");
        assert!(swap.used <= swap.total);
    }

    #[test]
    fn disk_used_is_total_minus_available() {
        let disk = DiskStatus {
            total: 1_000,
            available: 300,
            items: None,
        };
        assert_eq!(disk.used(), 700);
    }

    #[test]
    fn used_items_add_the_system_and_data_volumes() {
        assert_eq!(
            used_items(Some((1_000, 400)), Some((5_000, 1_500))),
            Some(4_100)
        );
        assert_eq!(used_items(Some((10, 20)), Some((5, 0))), Some(5));
        assert_eq!(
            used_items(Some((u64::MAX, 0)), Some((1, 0))),
            Some(u64::MAX)
        );
        assert_eq!(used_items(Some((1_000, 400)), None), None);
        assert_eq!(used_items(None, Some((5_000, 1_500))), None);
    }

    #[test]
    fn sustained_cpu_is_the_average_over_the_window() {
        let start = Instant::now();
        let sample = |offset: u64, processes: &[(i32, &str, u64)]| CpuSample {
            at: start + Duration::from_secs(offset),
            processes: processes
                .iter()
                .map(|(pid, name, ms)| (*pid, (name.to_string(), Duration::from_millis(*ms))))
                .collect(),
        };
        let first = sample(
            0,
            &[
                (10, "busy", 0),
                (11, "idle", 0),
                (12, "old", 0),
                (13, "two", 0),
            ],
        );
        let last = sample(
            30,
            &[
                (10, "busy", 45_000),
                (11, "idle", 3_000),
                (12, "reused", 60_000),
                (13, "two", 27_000),
                (14, "new", 90_000),
            ],
        );
        let busy = sustained_high_cpu(&first, &last, 80.0);
        let names: Vec<_> = busy.iter().map(|high| high.name.as_str()).collect();
        assert_eq!(names, ["busy", "two"]);
        assert!((busy[0].percent - 150.0).abs() < 0.01);
        assert!((busy[1].percent - 90.0).abs() < 0.01);
        assert!(sustained_high_cpu(&first, &first, 80.0).is_empty());
    }

    #[test]
    fn live_process_samples_include_system_processes_but_not_this_one() {
        let sample = sample_processes();
        assert!(sample.processes.len() > 5, "{}", sample.processes.len());
        assert!(!sample.processes.contains_key(&(std::process::id() as i32)));
        let (name, _) = sample.processes.get(&1).expect("pid 1 is root's launchd");
        assert_eq!(name, "launchd");
        let parent = std::os::unix::process::parent_id() as i32;
        assert!(sample.processes.contains_key(&parent));
    }

    #[test]
    fn ps_cpu_times_and_lines_parse() {
        let secs = |text| parse_cpu_time(text).map(|time| time.as_secs_f64());
        assert_eq!(secs("0:01.50"), Some(1.5));
        assert_eq!(secs("7:38.42"), Some(458.42));
        assert_eq!(secs("125:00.00"), Some(7_500.0));
        assert_eq!(secs("1:02:03.04"), Some(3_723.04));
        assert_eq!(secs("2-01:00:00.00"), Some(176_400.0));
        for bad in ["", "abc", "1:2:3:4", "x:01.00", "1-", "0:-1.00"] {
            assert_eq!(parse_cpu_time(bad), None, "{bad:?}");
        }
        let listing = "    1   7:38.42 /sbin/launchd\n  300   0:01.00 /Applications/Google Chrome.app/Contents/MacOS/Google Chrome Helper (Renderer)\n  42   0:00.10 /usr/bin/self\nnot a line\n";
        let parsed = parse_ps(listing, 42);
        assert_eq!(parsed.len(), 2, "own pid and the bad line are left out");
        assert_eq!(parsed[&1].0, "launchd");
        assert_eq!(parsed[&300].0, "Google Chrome Helper (Renderer)");
        assert_eq!(parsed[&300].1, Duration::from_secs(1));
    }

    #[test]
    fn container_name_comes_from_the_startup_device() {
        assert_eq!(container_of("/dev/disk3s1s1").as_deref(), Some("disk3"));
        assert_eq!(container_of("/dev/disk12s5").as_deref(), Some("disk12"));
        assert_eq!(container_of("map auto_home"), None);
        assert_eq!(container_of("/dev/diskX"), None);
    }

    #[test]
    fn volume_roles_are_summed_for_the_startup_container_only() {
        let plist = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Containers</key><array>
<dict><key>ContainerReference</key><string>disk1</string><key>Volumes</key><array>
<dict><key>Roles</key><array><string>Preboot</string></array><key>CapacityInUse</key><integer>999</integer></dict>
</array></dict>
<dict><key>ContainerReference</key><string>disk3</string><key>Volumes</key><array>
<dict><key>Roles</key><array><string>System</string></array><key>CapacityInUse</key><integer>100</integer></dict>
<dict><key>Roles</key><array><string>Preboot</string></array><key>CapacityInUse</key><integer>20</integer></dict>
<dict><key>Roles</key><array><string>Data</string></array><key>CapacityInUse</key><integer>5000</integer></dict>
<dict><key>Roles</key><array><string>VM</string></array><key>CapacityInUse</key><integer>300</integer></dict>
</array></dict>
</array></dict></plist>"#;
        let usage = container_usage(plist, "disk3").unwrap();
        assert_eq!((usage.macos, usage.data, usage.vm), (120, 5000, 300));
        assert_eq!(
            usage.macos_volumes,
            [("System".to_string(), 100), ("Preboot".to_string(), 20)]
        );
        assert_eq!(container_usage(plist, "disk9"), None);
        assert_eq!(container_usage(b"not a plist", "disk3"), None);
    }

    #[test]
    fn backup_volumes_are_found_by_their_role() {
        let plist = br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict><key>Containers</key><array>
<dict><key>Volumes</key><array>
<dict><key>DeviceIdentifier</key><string>disk6s1</string><key>Roles</key><array/></dict>
<dict><key>DeviceIdentifier</key><string>disk6s2</string><key>Roles</key><array><string>Backup</string></array></dict>
</array></dict>
</array></dict></plist>"#;
        assert_eq!(
            volumes_with_role(plist, "Backup"),
            Some(vec!["/dev/disk6s2".to_string()])
        );
        assert_eq!(volumes_with_role(plist, "Data"), Some(Vec::new()));
        assert_eq!(volumes_with_role(b"not a plist", "Backup"), None);
    }

    #[test]
    fn live_volume_usage_fits_inside_the_startup_disk() {
        let usage = volume_usage().expect("diskutil reports the startup container");
        let disk = collect().disk.unwrap();
        assert!(usage.macos > 0 && usage.data > 0);
        assert!(usage.macos + usage.data + usage.vm <= disk.total);
        assert!(usage
            .purgeable
            .is_some_and(|purgeable| purgeable < disk.total));
    }

    #[test]
    fn breakdown_measures_your_files_and_leaves_unreadable_parts_unavailable() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home");
        let breakdown = storage_breakdown(&home, &Control::default());
        let du = |path: &str| crate::test_support::du_bytes(&home.join(path));
        assert_eq!(
            breakdown.files.bytes,
            du("Desktop") + du("Documents") + du("Downloads")
        );
        assert!(breakdown.files.complete);
        assert!(breakdown.developer_roots.contains(&home.join(".npm")));
        assert!(breakdown.developer.bytes >= du(".npm"));
        let desktop = breakdown
            .entries
            .iter()
            .find(|entry| entry.path == home.join("Desktop"))
            .expect("one entry per measured folder");
        assert_eq!(desktop.part, StoragePart::Files);
        assert_eq!(desktop.size.bytes, du("Desktop"));
        assert!(breakdown
            .entries
            .windows(2)
            .all(|pair| pair[0].size.bytes >= pair[1].size.bytes));
        assert_eq!(breakdown.backups, None, "no backup folder in the fixture");
        assert_eq!(breakdown.mail, None);
        assert_eq!(trash_size(&home.join(".Trash"), &Control::default()), None);
    }

    #[test]
    fn snapshot_listing_counts_only_snapshot_lines() {
        let listing = "Snapshots for disk /:\ncom.apple.TimeMachine.2026-11-23-092637.local (dataless)\ncom.apple.TimeMachine.2026-11-23-102637.local\n";
        assert_eq!(
            snapshot_names(listing),
            [
                "com.apple.TimeMachine.2026-11-23-092637.local (dataless)",
                "com.apple.TimeMachine.2026-11-23-102637.local"
            ]
        );
        assert!(snapshot_names("Snapshots for disk /:\n").is_empty());
    }

    #[test]
    fn unreadable_or_missing_trash_is_unavailable_not_empty() {
        let missing = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home/.Trash");
        assert_eq!(trash_size(&missing, &Control::default()), None);
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home/Library/Logs");
        let (size, _) = trash_size(&folder, &Control::default()).unwrap();
        assert!(size.complete && size.bytes > 0);
    }
}
