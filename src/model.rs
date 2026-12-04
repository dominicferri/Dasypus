use std::path::PathBuf;
use std::time::SystemTime;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ItemIdentity {
    pub device: u64,
    pub inode: u64,
    pub parent_device: u64,
    pub parent_inode: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CleanItem {
    pub id: String,
    pub category: CleanCategory,
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub selected: bool,
    pub complete: bool,
    pub identity: Option<ItemIdentity>,
    pub modified: Option<SystemTime>,
    /// Why this one item was listed, when the category alone does not say.
    pub note: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CleanCategory {
    Cache,
    Log,
    Temporary,
    Developer,
    Installer,
    LargeFile,
    BuildFolder,
    LaunchItem,
    Leftover,
    AiCache,
    AiAppData,
    TerminalChat,
    ContainerData,
    VirtualMachine,
    Simulator,
    Duplicate,
    KeptCopy,
}

impl CleanCategory {
    pub fn label(self) -> &'static str {
        match self {
            Self::Cache => "App cache",
            Self::Log => "Activity log",
            Self::Temporary => "Tool downloads",
            Self::Developer => "Developer files",
            Self::Installer => "Installer",
            Self::LargeFile => "Large file",
            Self::BuildFolder => "Build folder",
            Self::LaunchItem => "Startup item, program gone",
            Self::Leftover => "Possible leftover",
            Self::AiCache => "AI tool cache",
            Self::AiAppData => "AI app data, app not installed",
            Self::TerminalChat => "Terminal chat",
            Self::ContainerData => "Container data, kept",
            Self::VirtualMachine => "Virtual machine",
            Self::Simulator => "Simulator device",
            Self::Duplicate => "Duplicate copy",
            Self::KeptCopy => "Kept copy",
        }
    }

    /// False for items MacCleanUp shows but never moves.
    pub fn can_move(self) -> bool {
        !matches!(self, Self::ContainerData | Self::KeptCopy)
    }

    /// What the item is and what happens after it moves to Trash, in words
    /// for people who do not know the technical terms.
    pub fn explanation(self) -> &'static str {
        match self {
            Self::Cache => "A cache is a set of copies an app keeps so it can open things faster, such as pictures from websites it has already shown you. It is safe to remove. The app makes a new one when it needs it, so it may be a little slower the first time.",
            Self::Log => "A log is a record an app or macOS keeps of what it did, mostly to help fix problems. Old logs are not needed. Removing one does not change your files, settings, or apps.",
            Self::Temporary => "Leftover downloads from tools you have installed. A tool downloads them again if it needs them.",
            Self::Developer => "Files that programming tools, such as Xcode, make while building apps or copy from a connected iPhone. They are safe to remove; the next build, or the next time you connect the device, takes longer. If you do not write software, you can ignore these.",
            Self::Installer => "A disk image or package you downloaded to install an app, an Install macOS app, or an IPSW restore file for a Mac, iPhone, or iPad. The installed app or system keeps working without it.",
            Self::LargeFile => "A file of 1 GB or more that has not changed in at least 6 months. Check what it is before you remove it: it can be a video, a backup, or a virtual machine disk that you still need.",
            Self::BuildFolder => "Files a build tool made from a project's source code: a Cargo target folder or an npm node_modules folder. The project's source stays. The next build or npm install makes the folder again, and takes longer.",
            Self::LaunchItem => "A small file that tells macOS to start a program at login or at startup. The program it names is no longer on this Mac, usually because its app was removed, so macOS tries to start it and fails. Removing the file stops those tries; it stops fully after the next restart.",
            Self::Leftover => "Settings, data, or a background helper named after an app that is not installed. It is often left behind when an app is removed by dragging it to the Trash. MacCleanUp guesses this from the name, so check it first: a command-line tool, or an app outside the Applications folders, may still use it.",
            Self::AiCache => "Files an AI tool or its package manager keeps so it can start faster or work offline. The tool downloads or makes them again when it needs them, so its next start can be slower.",
            Self::AiAppData => "Settings and data of an AI app that is not installed on this Mac. They are often left behind when an app is removed by dragging it to the Trash. If you install the app again, it starts fresh, as on first use.",
            Self::TerminalChat => "A saved conversation of a command-line AI assistant, with the files that belong to it. Nothing makes it again: once it moves, the conversation cannot be resumed until you put it back from the Trash.",
            Self::ContainerData => "The disk image or data folder where Docker Desktop or OrbStack keeps its containers, images, and volumes. MacCleanUp never moves it, because moving it breaks the app. To free space, remove images and volumes inside the app, or uninstall the app.",
            Self::VirtualMachine => "A virtual machine from UTM, Parallels Desktop, or VMware Fusion. The bundle holds the machine's disks, settings, and snapshots. Quit the app that runs it before you move it. Put Back in the Trash restores it.",
            Self::Simulator => "An iPhone, iPad, Apple Watch, or Apple TV simulator that Xcode made, with the apps and data installed on it. Xcode makes a new one when you add a simulator again in Devices and Simulators.",
            Self::Duplicate => "A file with exactly the same contents as another file in Desktop, Documents, or Downloads. The oldest copy of each group stays, so moving this one to the Trash keeps the contents on this Mac.",
            Self::KeptCopy => "The oldest copy in a group of identical files. MacCleanUp never moves it, so one copy of the contents always stays. Moving a copy is refused if this file has gone or changed.",
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AppItem {
    pub name: String,
    pub bundle_id: Option<String>,
    pub version: Option<String>,
    pub path: PathBuf,
    pub bytes: u64,
    pub complete: bool,
    pub selected: bool,
    pub identity: Option<ItemIdentity>,
    pub modified: Option<SystemTime>,
    /// The app's exact bundle-ID cache and log folders, measured during the
    /// scan. Uninstall moves these with the app.
    pub related: Vec<RelatedPath>,
    /// Settings and app data named after the exact bundle ID. Uninstall moves
    /// these only when `include_data` is ticked.
    pub data: Vec<RelatedPath>,
    pub include_data: bool,
}

/// A folder or file that belongs to an app, with the size and identity the
/// scan recorded. The operation moves it only if the identity still matches.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RelatedPath {
    pub path: PathBuf,
    pub bytes: u64,
    pub identity: Option<ItemIdentity>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiskItem {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub is_directory: bool,
    pub complete: bool,
    pub identity: Option<ItemIdentity>,
    pub modified: Option<SystemTime>,
    pub selected: bool,
    /// MacCleanUp never moves this item to the Trash.
    pub protected: bool,
    /// The largest items inside a folder, for the map to draw inside it.
    pub nested: Vec<DiskNested>,
}

/// One item drawn inside a folder on the disk map.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DiskNested {
    pub name: String,
    pub path: PathBuf,
    pub bytes: u64,
    pub is_directory: bool,
    pub nested: Vec<DiskNested>,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct OperationResult {
    pub moved: usize,
    pub moved_paths: Vec<PathBuf>,
    pub bytes: u64,
    pub failures: Vec<String>,
    pub notes: Vec<String>,
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value >= 100.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else if value >= 10.0 {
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
}
