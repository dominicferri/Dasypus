use std::path::PathBuf;
use std::time::SystemTime;

/// Device and inode numbers of an item and its parent folder, recorded at scan
/// time so a move can refuse a path that changed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemIdentity {
    /// Device number of the item itself, not of a symlink target.
    pub device: u64,
    /// Inode number of the item itself, not of a symlink target.
    pub inode: u64,
    /// Device number of the item's canonical parent folder.
    pub parent_device: u64,
    /// Inode number of the item's canonical parent folder.
    pub parent_inode: u64,
}

/// One entry in a cleanup list, with what the scan measured and recorded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanItem {
    /// Key for the entry: the path text, or the content hash shared by a duplicate group.
    pub id: String,
    /// Kind of entry, which decides its label, explanation, and move guard.
    pub category: CleanCategory,
    /// Text shown for the entry in the list.
    pub name: String,
    pub path: PathBuf,
    /// Space the item takes on disk, in bytes.
    pub bytes: u64,
    /// True when the item is ticked to move to Trash.
    pub selected: bool,
    /// False when part of the item could not be measured, so `bytes` is a lower bound.
    pub complete: bool,
    /// Files, folders and links in the item, counted by the walk that measured `bytes`.
    pub items: Option<u64>,
    /// Identity recorded by the scan. A move is refused when it is missing or differs.
    pub identity: Option<ItemIdentity>,
    pub modified: Option<SystemTime>,
    /// Why this one item was listed, when the category alone does not say.
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanCategory {
    /// Copies an app keeps to open things faster.
    Cache,
    ToolCache,
    /// Records an app or macOS keeps of what it did.
    Log,
    /// Downloads that installed tools left behind.
    Temporary,
    /// Files that programming tools make while building or from connected devices.
    Developer,
    /// Disk image, package, macOS installer, or IPSW restore file.
    Installer,
    /// File of at least 1 GB that has not changed in at least 6 months.
    LargeFile,
    /// Cargo target folder or npm node_modules folder.
    BuildFolder,
    /// Startup item whose program is no longer on this Mac.
    LaunchItem,
    /// Settings, data, or helper named after an app that is not installed.
    Leftover,
    /// Cache or temporary files of an AI tool.
    AiCache,
    /// Cache of an AI tool that a running program uses, shown but never moved.
    AiCacheInUse,
    /// Settings and data of an AI app that is not installed.
    AiAppData,
    /// Saved conversation of a command-line AI assistant.
    TerminalChat,
    /// Docker Desktop or OrbStack data, shown but never moved.
    ContainerData,
    /// UTM, Parallels Desktop, or VMware Fusion virtual machine bundle.
    VirtualMachine,
    /// Xcode simulator device.
    Simulator,
    /// Copy of a file with the same contents as the kept copy.
    Duplicate,
    /// Oldest copy in a group of identical files, never moved.
    KeptCopy,
}

impl CleanItem {
    pub fn removal_warning(&self) -> Option<&str> {
        match self.category {
            CleanCategory::ToolCache | CleanCategory::AiCache | CleanCategory::AiAppData => {
                Some(self.note.as_deref().unwrap_or(self.category.explanation()))
            }
            CleanCategory::Cache | CleanCategory::Temporary | CleanCategory::Developer
                if !self.complete =>
            {
                Some("Dasypus couldn't measure everything here. Moving this folder also moves any tools and files it couldn't read. Check the contents in Finder first.")
            }
            _ => None,
        }
    }

    /// An unselected, unmeasured entry keyed by its path text, with no identity, time or note.
    pub fn unselected(path: PathBuf, category: CleanCategory, name: String) -> Self {
        Self {
            id: path.to_string_lossy().into_owned(),
            category,
            name,
            path,
            bytes: 0,
            selected: false,
            complete: false,
            items: None,
            identity: None,
            modified: None,
            note: None,
        }
    }
}

impl CleanCategory {
    /// Returns the short name of the category shown in the list.
    pub fn label(self) -> &'static str {
        match self {
            Self::Cache => "App cache",
            Self::ToolCache => "Tool cache",
            Self::Log => "Activity log",
            Self::Temporary => "Tool downloads",
            Self::Developer => "Developer files",
            Self::Installer => "Installer",
            Self::LargeFile => "Large file",
            Self::BuildFolder => "Build folder",
            Self::LaunchItem => "Startup item, program gone",
            Self::Leftover => "Possible leftover",
            Self::AiCache => "AI tool cache",
            Self::AiCacheInUse => "AI tool cache, in use",
            Self::AiAppData => "AI app data",
            Self::TerminalChat => "Terminal chat",
            Self::ContainerData => "Container data, kept",
            Self::VirtualMachine => "Virtual machine",
            Self::Simulator => "Simulator device",
            Self::Duplicate => "Duplicate copy",
            Self::KeptCopy => "Kept copy",
        }
    }

    /// False for items Dasypus shows but never moves.
    pub fn can_move(self) -> bool {
        !matches!(
            self,
            Self::ContainerData | Self::KeptCopy | Self::AiCacheInUse
        )
    }

    /// What the item is and what happens after it moves to Trash, in words
    /// for people who do not know the technical terms.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Cache => "A cache is a set of files an app keeps for later use. Some apps install tools here. Check the folder before removing it.",
            Self::Log => "A log is a record an app or macOS keeps of what it did, mostly to help fix problems. Old logs are not needed. Removing one does not change your files, settings, or apps.",
            Self::Temporary => "Tools keep downloads and working files here. Check that you can replace them before clearing this folder.",
            Self::Developer => "Development tools keep build files, packages and device support files here. Removing them may require another build or download.",
            Self::Installer => "A disk image or package you downloaded to install an app, an Install macOS app, or an IPSW restore file for a Mac, iPhone, or iPad. The installed app or system keeps working without it.",
            Self::LargeFile => "A file of 1 GB or more that has not changed in at least 6 months. Check what it is before you remove it: it can be a video, a backup, or a virtual machine disk that you still need.",
            Self::BuildFolder => "Files a build tool made from a project's source code: a Cargo target folder or an npm node_modules folder. The project's source stays. The next build or npm install makes the folder again, and takes longer.",
            Self::LaunchItem => "A small file that tells macOS to start a program at login or at startup. The program it names is no longer on this Mac, usually because its app was removed, so macOS tries to start it and fails. Removing the file stops those tries; it stops fully after the next restart.",
            Self::Leftover => "Settings, data, or a background helper named after an app that is not installed. It is often left behind when an app is removed by dragging it to the Trash. Dasypus guesses this from the name, so check it first: a command-line tool, or an app outside the Applications folders, may still use it.",
            Self::ToolCache | Self::AiCache => "Removing these files can stop AI tools from working. Keep them unless you can restore or reinstall them.",
            Self::AiCacheInUse => "A tool may be using this folder. Removing it can interrupt work or stop a tool from starting again.",
            Self::AiAppData => "Other tools may still use these settings and saved files. Reinstalling the app may not restore your work.",
            Self::TerminalChat => "A saved conversation of a command-line AI assistant, with the files that belong to it. Nothing makes it again: once it moves, the conversation cannot be resumed until you put it back from the Trash.",
            Self::ContainerData => "The disk image or data folder where Docker Desktop or OrbStack keeps its containers, images, and volumes. Dasypus never moves it, because moving it breaks the app. To free space, remove images and volumes inside the app, or uninstall the app.",
            Self::VirtualMachine => "A virtual machine from UTM, Parallels Desktop, or VMware Fusion. The bundle holds the machine's disks, settings, and snapshots. Quit the app that runs it before you move it. Put Back in the Trash restores it.",
            Self::Simulator => "An iPhone, iPad, Apple Watch, or Apple TV simulator that Xcode made, with the apps and data installed on it. Xcode makes a new one when you add a simulator again in Devices and Simulators.",
            Self::Duplicate => "A file with exactly the same contents as another file in Desktop, Documents, or Downloads. The oldest copy of each group stays, so moving this one to the Trash keeps the contents on this Mac.",
            Self::KeptCopy => "The oldest copy in a group of identical files. Dasypus never moves it, so one copy of the contents always stays. Moving a copy is refused if this file has gone or changed.",
        }
    }
}

/// An installed app found by the scan, with the caches and data that belong to it.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AppItem {
    /// App bundle file name without the `.app` extension.
    pub name: String,
    /// `CFBundleIdentifier` from the app's Info.plist, when present.
    pub bundle_id: Option<String>,
    /// `CFBundleShortVersionString` from the app's Info.plist, when present.
    pub version: Option<String>,
    pub path: PathBuf,
    /// Space the app bundle takes on disk, in bytes.
    pub bytes: u64,
    /// False when part of the bundle could not be measured, so `bytes` is a lower bound.
    pub complete: bool,
    /// Files, folders and links in the bundle, counted by the walk that measured `bytes`.
    pub items: Option<u64>,
    /// True when the app is ticked to uninstall.
    pub selected: bool,
    /// Identity recorded by the scan. Uninstall is refused when it is missing or differs.
    pub identity: Option<ItemIdentity>,
    pub modified: Option<SystemTime>,
    /// The app's exact bundle-ID cache and log folders, measured during the
    /// scan. Uninstall moves these with the app.
    pub related: Vec<RelatedPath>,
    /// Settings and app data named after the exact bundle ID. Uninstall moves
    /// these only when `include_data` is ticked.
    pub data: Vec<RelatedPath>,
    /// True when uninstall also moves the paths in `data`. Starts false.
    pub include_data: bool,
}

/// A folder or file that belongs to an app, with the size and identity the
/// scan recorded. The operation moves it only if the identity still matches.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RelatedPath {
    pub path: PathBuf,
    /// Space it takes on disk, in bytes.
    pub bytes: u64,
    /// Identity recorded by the scan, compared again before the move.
    pub identity: Option<ItemIdentity>,
}

/// One direct child of the folder shown on the disk map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiskItem {
    /// File or folder name of the item.
    pub name: String,
    pub path: PathBuf,
    /// Space the item takes on disk, in bytes.
    pub bytes: u64,
    pub is_directory: bool,
    /// False when part of the item could not be measured, so `bytes` is a lower bound.
    pub complete: bool,
    /// Identity recorded by the scan. A move is refused when it is missing or differs.
    pub identity: Option<ItemIdentity>,
    pub modified: Option<SystemTime>,
    /// True when the item is ticked to move to Trash.
    pub selected: bool,
    /// Dasypus never moves this item to the Trash.
    pub protected: bool,
    /// The largest items inside a folder, for the map to draw inside it.
    pub nested: Vec<DiskNested>,
}

/// One item drawn inside a folder on the disk map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiskNested {
    /// File or folder name of the item.
    pub name: String,
    pub path: PathBuf,
    /// Space the item takes on disk, in bytes.
    pub bytes: u64,
    pub is_directory: bool,
    /// The largest items inside this folder, for the map to draw inside it.
    pub nested: Vec<DiskNested>,
}

/// Outcome of a move to Trash.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OperationResult {
    /// Number of paths moved to Trash.
    pub moved: usize,
    /// Paths moved to Trash, in the order they moved.
    pub moved_paths: Vec<PathBuf>,
    /// Total bytes the scan recorded for the moved paths.
    pub bytes: u64,
    /// One message per path that was refused or failed to move.
    pub failures: Vec<String>,
    /// Messages about paths kept on purpose, such as data another copy of an app uses.
    pub notes: Vec<String>,
}

/// Formats a byte count in decimal units (1 KB = 1000 B), with three significant digits from 1 KB up.
pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 999.5 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value >= 99.95 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 9.995 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.2} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::format_bytes;

    #[test]
    fn formats_decimal_sizes() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(999), "999 B");
        assert_eq!(format_bytes(1_000), "1.00 KB");
        assert_eq!(format_bytes(12_500), "12.5 KB");
        assert_eq!(format_bytes(150_000_000), "150 MB");
        assert_eq!(format_bytes(2_400_000_000), "2.40 GB");
    }

    #[test]
    fn a_size_that_rounds_up_to_the_next_step_keeps_three_digits() {
        assert_eq!(format_bytes(999_499), "999 KB");
        assert_eq!(format_bytes(999_999), "1.00 MB");
        assert_eq!(format_bytes(999_999_999_999), "1.00 TB");
        assert_eq!(format_bytes(9_999), "10.0 KB");
        assert_eq!(format_bytes(99_990), "100 KB");
    }
}
