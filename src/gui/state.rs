//! Application state and background jobs, independent of drawing.

mod drives;

use dasypus::ai_leftovers::{
    ai_cache_holders, prune_command, quit_processes, run_prune, scan_ai_leftovers,
    scan_ai_leftovers_with, uv_lock_holders, CacheHolder, ProcessControl, ProcessList,
    PruneCommand, PruneReport, PruneRunner, QuitOutcome, QuitRequest, QuitResult, QuitSignal,
    SystemProcesses, SystemPrune, QUIT_WAIT, UV_LOCK_WAIT_SECONDS,
};
use dasypus::drives::Drive;
use dasypus::duplicates::{scan_duplicates, scan_duplicates_on};
use dasypus::homebrew::{
    command_line, run_uninstall, scan_homebrew, uninstall_commands, BrewItem, BrewRunner,
    HomebrewRoots, HomebrewScan, Refusal, UninstallReport,
};
use dasypus::leftovers::scan_leftovers;
use dasypus::model::{format_bytes, AppItem, CleanItem, DiskItem, OperationResult};
use dasypus::scanner::Control;
use dasypus::scanner::{
    is_protected_disk_path, measure_tree, scan_apps, scan_build_folders, scan_build_folders_on,
    scan_cleanup, scan_installers, scan_installers_on, scan_large_files, scan_large_files_on,
    DiskTree, ScanResult, Size, LARGE_FILE_AGE, LARGE_FILE_BYTES,
};
use dasypus::system::{
    self, Breakdown, CpuSample, FullDiskAccess, HighCpu, StorageExtras, SystemStatus, VolumeUsage,
};
use dasypus::terminal_chats::{scan_terminal_chats, Conversation};
use dasypus::trash::{
    related_app_data, trash_apps, trash_conversations, trash_disk_items, trash_drive_items,
    trash_items,
};
use dasypus::virtual_machines::{scan_virtual_machines, scan_virtual_machines_on};
pub use drives::drive_root;
use drives::{DriveReader, DriveSpec, DriveVisit};
use std::any::Any;
use std::collections::{HashMap, HashSet, VecDeque};
use std::panic::{resume_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

pub const STATUS_REFRESH: Duration = Duration::from_secs(2);

/// The performance check averages CPU use over this window, needs at least
/// `CPU_MIN_WINDOW` of it, and flags processes at or above this share of a core.
pub const CPU_WINDOW: Duration = Duration::from_secs(30);
pub const CPU_MIN_WINDOW: Duration = Duration::from_secs(20);
pub const CPU_BUSY_PERCENT: f64 = 80.0;

pub const CHAT_NOTES: [&str; 3] = [
    "Conversations in use are skipped.",
    "Prompt history files and each tool's own index are not changed, so a tool may still list a moved conversation or recall its prompts.",
    "Put Back in the Trash restores a conversation.",
];

pub const QUIT_WARNING: &str = "This stops the tool now. Unsaved work in it is lost, and an agent or server that uses it will lose its connection.";

pub const FORCE_QUIT_WARNING: &str = "Force quit ends the process at once with SIGKILL. It cannot save its work or close its connections first.";

/// How many processes a list of cache holders shows before "and N more".
pub const HOLDER_LINES: usize = 8;

pub const HOMEBREW_WARNING: &str = "This runs brew uninstall. It is not a move to the Trash, and Put Back will not work. To get an item back, install it again with brew install.";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Section {
    Overview,
    Storage,
    Clean,
    Applications,
    Installers,
    LargeFiles,
    Duplicates,
    BuildFolders,
    Leftovers,
    AiLeftovers,
    TerminalChats,
    Homebrew,
    VirtualMachines,
    Disk,
    Status,
    Activity,
}

impl Section {
    pub const COUNT: usize = 16;
    pub const ALL: [Self; Self::COUNT] = [
        Self::Overview,
        Self::Storage,
        Self::Clean,
        Self::Applications,
        Self::Installers,
        Self::LargeFiles,
        Self::Duplicates,
        Self::BuildFolders,
        Self::Leftovers,
        Self::AiLeftovers,
        Self::TerminalChats,
        Self::Homebrew,
        Self::VirtualMachines,
        Self::Disk,
        Self::Status,
        Self::Activity,
    ];

    pub fn index(self) -> usize {
        self as usize
    }

    pub fn spec(self) -> &'static SectionSpec {
        match self {
            Self::Overview => &SectionSpec {
                title: "Overview",
                description: "Where your storage goes and what to review before clearing space.",
                ..SectionSpec::BASE
            },
            Self::Storage => &SectionSpec {
                title: "Storage",
                description: "Everything on your startup disk, part by part. Click a part to see what it holds.",
                automatic: true,
                ..SectionSpec::BASE
            },
            Self::Clean => &SectionSpec {
                title: "Caches and logs",
                description: "Review each folder before moving it to the Trash.",
                automatic: true,
                third: Third::Category,
                trash_note: "Close the apps that use these files. Test your tools before emptying the Trash.",
                scan: Some(("Scanning caches and logs", scan_cleanup)),
                ..SectionSpec::ITEMS
            },
            Self::Applications => &SectionSpec {
                title: "Applications",
                description: "Uninstall moves the app and its exact caches and logs. Settings and app data move only if you tick them.",
                automatic: true,
                list: true,
                inspector: true,
                nothing_found: "No apps were found in /Applications or ~/Applications.",
                third: Third::Version,
                ..SectionSpec::BASE
            },
            Self::Installers => &SectionSpec {
                title: "Installer files",
                description: "Disk images, packages, and IPSW files left in Downloads, Desktop, Documents, Public, and iCloud Downloads, and Install macOS apps in the Applications folders.",
                not_scanned: Some("Scan looks in Downloads, Desktop, Documents, Public, and iCloud Downloads, and for Install macOS apps in /Applications and ~/Applications. macOS may ask Dasypus for access to those folders the first time."),
                nothing_found: "No installer files were found in the usual download folders.",
                trash_note: "Installed apps keep working without their installers.",
                scan: Some(("Looking for installer files", scan_installers)),
                on_drive: Some(DriveSpec {
                    description: "Disk images, packages, IPSW files, and Install macOS apps anywhere on this drive, outside hidden folders, Git repositories, and build folders.",
                    nothing_found: "No installer files were found on this drive.",
                    scan: |drive, _, control| scan_installers_on(drive, control),
                }),
                ..SectionSpec::ITEMS
            },
            Self::LargeFiles => &SectionSpec {
                title: "Large old files",
                description: "Files of 1 GB or more, unchanged for 6 months, anywhere in your home folder outside Library.",
                not_scanned: Some(SectionSpec::HOME_SCAN),
                nothing_found: "No file of 1 GB or more has gone unchanged for 6 months.",
                trash_note: "Check each file before you move it. Dasypus cannot tell whether you still need it.",
                scan: Some(("Looking for large old files", |home, cancel| {
                    scan_large_files(home, LARGE_FILE_BYTES, LARGE_FILE_AGE, cancel)
                })),
                on_drive: Some(DriveSpec {
                    description: "Files of 1 GB or more, unchanged for 6 months, anywhere on this drive outside apps, media libraries, and virtual machines.",
                    nothing_found: "No file of 1 GB or more on this drive has gone unchanged for 6 months.",
                    scan: |drive, home, control| {
                        scan_large_files_on(drive, home, LARGE_FILE_BYTES, LARGE_FILE_AGE, control)
                    },
                }),
                ..SectionSpec::ITEMS
            },
            Self::Duplicates => &SectionSpec {
                title: "Duplicate files",
                description: "Files of 1 MB or more with exactly the same contents in Desktop, Documents, and Downloads. The oldest copy of each group stays; tick the other copies to move them to Trash.",
                trash_note: "The oldest copy of each group stays. Before each move, Dasypus checks again that the copy and the kept copy are unchanged, and skips the copy if not. Put Back in the Trash restores any copy.",
                nothing_found: "No files of 1 MB or more with the same contents were found in Desktop, Documents, or Downloads.",
                scan: Some(("Looking for duplicate files", scan_duplicates)),
                on_drive: Some(DriveSpec {
                    description: "Files of 1 MB or more with exactly the same contents on this drive. Dasypus does not compare the drive with your Mac. The oldest copy of each group stays; tick the other copies to move them to Trash.",
                    nothing_found: "No files of 1 MB or more with the same contents were found on this drive.",
                    scan: |drive, _, control| scan_duplicates_on(drive, control),
                }),
                ..SectionSpec::ITEMS
            },
            Self::BuildFolders => &SectionSpec {
                title: "Build folders",
                description: "Cargo target and npm node_modules folders in your projects. Your build tools make them again.",
                not_scanned: Some(SectionSpec::HOME_SCAN),
                nothing_found: "No Cargo or npm build folders were found.",
                trash_note: "The projects' source code stays. Build again to make these folders again.",
                scan: Some(("Looking for build folders", scan_build_folders)),
                on_drive: Some(DriveSpec {
                    description: "Cargo target and npm node_modules folders in the projects on this drive. Your build tools make them again.",
                    nothing_found: "No Cargo or npm build folders were found on this drive.",
                    scan: |drive, _, control| scan_build_folders_on(drive, control),
                }),
                ..SectionSpec::ITEMS
            },
            Self::Leftovers => &SectionSpec {
                title: "Leftovers",
                description: "Startup items whose program is gone, and settings, data, and helpers that no installed app uses.",
                not_scanned: Some("Scan reads the startup items in LaunchAgents and LaunchDaemons, the helpers in PrivilegedHelperTools, and the folders in Application Support, Preferences, and other parts of Library, and compares them with the apps installed in the Applications folders."),
                nothing_found: "Every startup item's program is in place, and every app data name belongs to an installed app.",
                third: Third::Category,
                trash_note: "Dasypus guessed the possible leftovers from their names. Check each one before you move it. Put Back in the Trash restores any item.",
                scan: Some(("Looking for leftovers", scan_leftovers)),
                ..SectionSpec::ITEMS
            },
            Self::AiLeftovers => &SectionSpec {
                title: "AI leftovers",
                description: "Review each folder separately. It may contain working tools, downloaded models or saved app data.",
                not_scanned: Some("Scan checks a fixed list of AI tool caches and the data folders of AI apps, and compares them with the apps installed in the Applications folders."),
                nothing_found: "No matching AI caches or app data were found.",
                third: Third::Category,
                row_note: true,
                trash_note: "App data may be irreplaceable. Test your tools before emptying the Trash.",
                scan: Some(("Looking for AI leftovers", scan_ai_leftovers)),
                ..SectionSpec::ITEMS
            },
            Self::TerminalChats => &SectionSpec {
                title: "Terminal chats",
                description: "Saved conversations of command-line AI assistants. Tick one, a tool, or all of them to move them to Trash. Conversations in use and stores kept in a database are shown but never moved.",
                inspector: true,
                ..SectionSpec::BASE
            },
            Self::Homebrew => &SectionSpec {
                title: "Homebrew",
                description: "Old versions and downloads, unused taps, cask records whose app is gone, and large formulae nothing depends on. Removing one runs brew uninstall; it does not go to the Trash.",
                inspector: true,
                ..SectionSpec::BASE
            },
            Self::VirtualMachines => &SectionSpec {
                title: "Virtual machines",
                description: "Virtual machines, simulator devices, and Docker and OrbStack data. Docker and OrbStack data is shown but never moved.",
                not_scanned: Some("Scan looks for virtual machines in your home folder, four folders deep at most, outside Library and hidden folders, and reads the Docker, OrbStack, UTM, and Xcode simulator folders."),
                nothing_found: "No virtual machines, simulator devices, or Docker and OrbStack data were found.",
                third: Third::Category,
                row_note: true,
                trash_note: "A virtual machine moves with its disks and snapshots, and a simulator with its apps and data. Quit the app that runs it first. Put Back in the Trash restores any item.",
                scan: Some(("Looking for virtual machines", scan_virtual_machines)),
                on_drive: Some(DriveSpec {
                    description: "UTM, Parallels Desktop, and VMware Fusion virtual machines anywhere on this drive outside hidden folders.",
                    nothing_found: "No virtual machines were found on this drive.",
                    scan: |drive, _, control| scan_virtual_machines_on(drive, control),
                }),
                ..SectionSpec::ITEMS
            },
            Self::Disk => &SectionSpec {
                title: "Disk map",
                description: "A folder drawn to scale, with the largest items inside each folder. Double-click to open one. Tick items, or Command-click them, to move them to Trash.",
                inspector: true,
                ..SectionSpec::BASE
            },
            Self::Status => &SectionSpec {
                title: "System",
                description: "Memory, storage, and load. Updates every 2 seconds.",
                automatic: true,
                ..SectionSpec::BASE
            },
            Self::Activity => &SectionSpec {
                title: "Activity",
                description: "Everything Dasypus moved to Trash, uninstalled, pruned or quit since it opened.",
                ..SectionSpec::BASE
            },
        }
    }
}

const _: () = {
    let mut index = 0;
    while index < Section::COUNT {
        assert!(Section::ALL[index] as usize == index);
        index += 1;
    }
};

/// Text, flags, and labels that stay the same for a section.
pub struct SectionSpec {
    pub title: &'static str,
    pub description: &'static str,
    /// Sections whose scans start without a click. The searches read
    /// Desktop, Documents, and Downloads, and the disk map sizes whole
    /// folders; those can raise macOS privacy prompts, so they wait for an
    /// explicit scan.
    pub automatic: bool,
    /// Sections whose rows are `CleanItem`s with a selection.
    pub clean_items: bool,
    pub list: bool,
    pub inspector: bool,
    pub not_scanned: Option<&'static str>,
    pub nothing_found: &'static str,
    pub third: Third,
    /// Rows show their item's note after the name.
    pub row_note: bool,
    pub trash_note: &'static str,
    /// Progress label and scan function for a section listed as `CleanItem`s.
    pub scan: Option<(&'static str, ItemScan)>,
    /// Set for a section that can look in a drive.
    pub on_drive: Option<DriveSpec>,
}

impl SectionSpec {
    const BASE: Self = Self {
        title: "",
        description: "",
        automatic: false,
        clean_items: false,
        list: false,
        inspector: false,
        not_scanned: None,
        nothing_found: "Nothing to clear here right now.",
        third: Third::Folder,
        row_note: false,
        trash_note: "",
        scan: None,
        on_drive: None,
    };

    const ITEMS: Self = Self {
        clean_items: true,
        list: true,
        inspector: true,
        ..Self::BASE
    };

    const HOME_SCAN: &'static str = "Scan looks through your whole home folder except Library and the Trash, so it takes a while. macOS may ask Dasypus for access to Desktop, Documents, and Downloads the first time.";
}

/// What the third column of a list shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Third {
    Folder,
    Category,
    Version,
}

impl Third {
    /// The column header.
    pub fn header(self) -> &'static str {
        match self {
            Self::Folder => "Folder",
            Self::Category => "Type",
            Self::Version => "Version",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SortKey {
    #[default]
    Size,
    Name,
    Modified,
}

#[derive(Clone, Debug)]
pub struct Busy {
    pub label: String,
    pub mutating: bool,
    /// Sections this scan loads; a stopped scan leaves them unloaded.
    pub sections: Vec<Section>,
}

#[derive(Clone, Debug)]
pub struct Notice {
    pub title: String,
    pub lines: Vec<String>,
}

/// What a status bar message reports; sets its colour and whether it stays.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum MessageKind {
    #[default]
    Info,
    Error,
    Result {
        failed: bool,
    },
}

/// The status bar text with its kind.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StatusMessage {
    text: String,
    kind: MessageKind,
}

impl StatusMessage {
    /// The text the status bar shows.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// True when the status bar shows the message in the error colour.
    pub fn is_error(&self) -> bool {
        matches!(
            self.kind,
            MessageKind::Error | MessageKind::Result { failed: true }
        )
    }

    fn persists(&self) -> bool {
        matches!(self.kind, MessageKind::Result { .. })
    }
}

#[derive(Clone, Debug)]
pub enum PendingAction {
    Items(Section, HashMap<String, String>),
    Applications,
    Disk(Vec<DiskItem>, PathBuf),
    Homebrew(Vec<BrewItem>),
    Chats(Vec<Conversation>),
    Prune(PruneCommand),
    Quit(QuitStep, QuitRequest),
}

/// Which dialog of a quit is open.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuitStep {
    /// The first dialog, with the warning.
    Warning,
    /// The second dialog, which sends SIGTERM.
    Confirm,
    /// The single dialog of Force quit, which sends SIGKILL.
    Force,
}

#[derive(Clone, Debug)]
pub struct Confirmation {
    pub title: String,
    pub button: String,
    pub notes: Vec<String>,
    /// Every path that will move, with its size, so the dialog shows the
    /// exact list the operation receives.
    pub moves: Vec<(String, u64)>,
    pub action: PendingAction,
}

#[derive(Clone, Debug)]
pub struct ActivityEntry {
    pub when: SystemTime,
    pub summary: String,
    pub details: Vec<String>,
    pub failed: bool,
}

type ItemScan = fn(&Path, &Control) -> ScanResult<CleanItem>;

#[derive(Debug)]
enum WorkerMessage {
    Items(Section, ScanResult<CleanItem>, Option<DriveVisit>),
    DriveGone(Section, Drive),
    Chats(ScanResult<Conversation>),
    Applications(ScanResult<AppItem>),
    Overview(
        ScanResult<CleanItem>,
        ScanResult<AppItem>,
        Option<VolumeUsage>,
    ),
    Breakdown(Option<VolumeUsage>, Breakdown, StorageExtras),
    Disk(
        PathBuf,
        std::io::Result<(ScanResult<DiskItem>, Arc<DiskTree>)>,
        Option<DriveVisit>,
    ),
    Storage(StorageExtras, Option<VolumeUsage>),
    /// The drive is the one that went away during a move from the disk map.
    Operation(Section, OperationResult, Option<Drive>),
    Homebrew(HomebrewScan),
    BrewRun(UninstallReport),
    Pruned(PruneReport, Vec<CacheHolder>),
    AiItems(ScanResult<CleanItem>, Vec<(PathBuf, Vec<CacheHolder>)>),
    Quit(Vec<QuitOutcome>),
}

pub type Waker = Arc<dyn Fn() + Send + Sync>;

type JobOutcome = Result<WorkerMessage, String>;

const DETAIL_CHARS: usize = 300;

struct Reply {
    generation: u64,
    sender: Option<Sender<(u64, JobOutcome)>>,
    waker: Option<Waker>,
}

impl Reply {
    fn send(&mut self, outcome: JobOutcome) {
        let Some(sender) = self.sender.take() else {
            return;
        };
        let _ = sender.send((self.generation, outcome));
        if let Some(waker) = &self.waker {
            waker();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        self.send(Err(
            "the background task ended without reporting a result".to_string()
        ));
    }
}

fn panic_text(panic: &(dyn Any + Send)) -> String {
    panic
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| panic.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".to_string())
}

fn detail_text(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .take(DETAIL_CHARS)
        .collect()
}

fn job_phrase(label: &str) -> String {
    let label = label.split(':').next().unwrap_or(label);
    let mut chars = label.chars();
    chars
        .next()
        .map(|first| first.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

pub struct State {
    pub home: PathBuf,
    pub section: Section,
    pub clean_items: Vec<CleanItem>,
    pub app_items: Vec<AppItem>,
    pub installer_items: Vec<CleanItem>,
    pub large_items: Vec<CleanItem>,
    /// Duplicate groups in scan order, each kept copy first.
    pub duplicate_items: Vec<CleanItem>,
    pub build_items: Vec<CleanItem>,
    pub leftover_items: Vec<CleanItem>,
    pub ai_items: Vec<CleanItem>,
    pub chats: Vec<Conversation>,
    /// The Terminal chats "Older than" choice in days; None shows all.
    pub chat_age: Option<u64>,
    pub vm_items: Vec<CleanItem>,
    /// The latest Homebrew scan; its items carry the selection.
    pub homebrew: Vec<BrewItem>,
    /// Runs `brew`; None when Homebrew is not installed.
    pub brew: Option<Arc<dyn BrewRunner>>,
    /// Finds and runs the prune commands of AI tool caches.
    pub prune: Arc<dyn PruneRunner>,
    /// Reads the running processes for the AI leftovers in-use check.
    pub ai_processes: ProcessList,
    /// Reads and signals processes for Quit in AI leftovers.
    pub process_control: Arc<dyn ProcessControl>,
    /// The processes that used each AI cache in the latest scan.
    pub ai_holders: HashMap<PathBuf, Vec<CacheHolder>>,
    /// Processes that still ran after Quit, by PID and command line; they
    /// offer Force quit.
    pub still_running: Vec<(i32, String)>,
    /// Installed app names by lowercased bundle ID, for cache folder names.
    pub app_names: HashMap<String, String>,
    pub disk_items: Vec<DiskItem>,
    pub disk_root: PathBuf,
    disk_drive: Option<Drive>,
    /// The mounted drives besides the startup disk.
    pub drives: Vec<Drive>,
    places: [Option<Drive>; Section::COUNT],
    /// The Trash size of each visited drive, by the drive's folder; None when
    /// it could not be read.
    pub drive_trash: HashMap<PathBuf, Option<Size>>,
    drive_reader: Option<DriveReader>,
    drives_reading: Option<Receiver<Vec<Drive>>>,
    drives_read_at: Option<Instant>,
    /// Index of the item shown in the inspector, per section.
    pub focus: [Option<usize>; Section::COUNT],
    pub sort: [SortKey; Section::COUNT],
    pub filter: [String; Section::COUNT],
    pub status: Option<SystemStatus>,
    /// CPU time samples from the last half minute, for the performance check.
    pub cpu_samples: VecDeque<CpuSample>,
    cpu_reading: Option<Receiver<CpuSample>>,
    pub extras: Option<StorageExtras>,
    /// Per-volume use of the startup disk, read with the Overview scan.
    pub volumes: Option<VolumeUsage>,
    /// The Data volume split into your files, developer tools, backups and
    /// more, after the person asks for it.
    pub breakdown: Option<Breakdown>,
    pub message: StatusMessage,
    pub busy: Option<Busy>,
    pub confirmation: Option<Confirmation>,
    pub notice: Option<Notice>,
    pub full_disk_banner: bool,
    pub privacy_probe: PathBuf,
    pub scan_errors: [Vec<String>; Section::COUNT],
    pub activity: Vec<ActivityEntry>,
    pub path_draft: String,
    /// The folders the disk map already measured, shared with workers.
    pub disk_tree: Option<Arc<DiskTree>>,
    loaded: [bool; Section::COUNT],
    stopped: [bool; Section::COUNT],
    status_read_at: Option<Instant>,
    operation_summary: Option<StatusMessage>,
    sender: Sender<(u64, JobOutcome)>,
    receiver: Receiver<(u64, JobOutcome)>,
    generation: u64,
    control: Arc<Control>,
    /// The running scan's progress, refreshed every frame. It never moves
    /// backward, even when a later phase adds items to measure.
    pub progress: ScanProgress,
    waiting: Option<Section>,
    mutating: Arc<AtomicBool>,
    closes_after_job: bool,
    waker: Option<Waker>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScanProgress {
    /// 0.0 to 1.0, or None before the scan knows how much it has to do.
    pub fraction: Option<f32>,
    /// Files and folders read so far.
    pub checked: u64,
}

impl State {
    pub fn new(home: PathBuf, brew: Option<Arc<dyn BrewRunner>>) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            disk_root: home.clone(),
            path_draft: tilde_path(&home, &home),
            home,
            section: Section::Overview,
            clean_items: Vec::new(),
            app_items: Vec::new(),
            installer_items: Vec::new(),
            large_items: Vec::new(),
            duplicate_items: Vec::new(),
            build_items: Vec::new(),
            leftover_items: Vec::new(),
            ai_items: Vec::new(),
            chats: Vec::new(),
            chat_age: None,
            vm_items: Vec::new(),
            homebrew: Vec::new(),
            brew,
            prune: Arc::new(SystemPrune::default()),
            ai_processes: Arc::new(system::running_processes),
            process_control: Arc::new(SystemProcesses),
            ai_holders: HashMap::new(),
            still_running: Vec::new(),
            app_names: HashMap::new(),
            disk_items: Vec::new(),
            disk_drive: None,
            drives: Vec::new(),
            places: Default::default(),
            drive_trash: HashMap::new(),
            drive_reader: None,
            drives_reading: None,
            drives_read_at: None,
            focus: [None; Section::COUNT],
            sort: [SortKey::Size; Section::COUNT],
            filter: Default::default(),
            status: None,
            cpu_samples: VecDeque::new(),
            cpu_reading: None,
            extras: None,
            volumes: None,
            breakdown: None,
            message: StatusMessage {
                text: "Nothing moves until you review it.".to_string(),
                kind: MessageKind::Info,
            },
            busy: None,
            confirmation: None,
            notice: None,
            full_disk_banner: false,
            privacy_probe: PathBuf::from(system::PRIVACY_DATABASE),
            scan_errors: Default::default(),
            activity: Vec::new(),
            disk_tree: None,
            loaded: [false; Section::COUNT],
            stopped: [false; Section::COUNT],
            status_read_at: None,
            operation_summary: None,
            sender,
            receiver,
            generation: 0,
            control: Arc::default(),
            progress: ScanProgress::default(),
            waiting: None,
            mutating: Arc::default(),
            closes_after_job: false,
            waker: None,
        }
    }

    /// Lets worker threads wake the UI when they finish.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    pub fn is_loaded(&self, section: Section) -> bool {
        self.loaded[section.index()]
    }

    pub fn is_stopped(&self, section: Section) -> bool {
        self.stopped[section.index()]
    }

    pub fn select_section(&mut self, section: Section) {
        if section != self.section && !self.message.persists() {
            self.message = StatusMessage::default();
        }
        self.section = section;
    }

    pub fn show_full_disk_banner_if_refused(&mut self) {
        self.full_disk_banner =
            system::full_disk_access(&self.privacy_probe) == FullDiskAccess::Missing;
    }

    pub fn check_full_disk_access(&mut self) {
        match system::full_disk_access(&self.privacy_probe) {
            FullDiskAccess::Missing => self.set_message(
                MessageKind::Info,
                "Full Disk Access is still off. Turn on Dasypus in the list, then check again.",
            ),
            FullDiskAccess::Granted => {
                self.full_disk_banner = false;
                self.set_message(
                    MessageKind::Info,
                    "Full Disk Access is on. Measure again to include the protected folders.",
                );
            }
            FullDiskAccess::Unknown => {
                self.full_disk_banner = false;
                self.set_message(
                    MessageKind::Info,
                    "Dasypus could not check Full Disk Access. System Settings shows whether it is on.",
                );
            }
        }
    }

    pub fn set_message(&mut self, kind: MessageKind, text: impl Into<String>) {
        self.message = StatusMessage {
            text: text.into(),
            kind,
        };
    }

    /// Says that Finder could not be asked to show `path`.
    pub fn finder_failed(&mut self, path: &Path, error: &std::io::Error) {
        let text = format!(
            "Dasypus could not start /usr/bin/open to show {} in Finder ({error}). Open Finder and go there yourself.",
            tilde_path(path, &self.home)
        );
        self.set_message(MessageKind::Error, text);
    }

    /// The `CleanItem` list behind a section, if it has one.
    pub fn items(&self, section: Section) -> Option<&Vec<CleanItem>> {
        match section {
            Section::Clean => Some(&self.clean_items),
            Section::Installers => Some(&self.installer_items),
            Section::LargeFiles => Some(&self.large_items),
            Section::Duplicates => Some(&self.duplicate_items),
            Section::BuildFolders => Some(&self.build_items),
            Section::Leftovers => Some(&self.leftover_items),
            Section::AiLeftovers => Some(&self.ai_items),
            Section::VirtualMachines => Some(&self.vm_items),
            _ => None,
        }
    }

    fn items_mut(&mut self, section: Section) -> Option<&mut Vec<CleanItem>> {
        match section {
            Section::Clean => Some(&mut self.clean_items),
            Section::Installers => Some(&mut self.installer_items),
            Section::LargeFiles => Some(&mut self.large_items),
            Section::Duplicates => Some(&mut self.duplicate_items),
            Section::BuildFolders => Some(&mut self.build_items),
            Section::Leftovers => Some(&mut self.leftover_items),
            Section::AiLeftovers => Some(&mut self.ai_items),
            Section::VirtualMachines => Some(&mut self.vm_items),
            _ => None,
        }
    }

    fn wants_auto_load(&self, section: Section) -> bool {
        !self.is_loaded(section) && !self.is_stopped(section)
    }

    /// Runs every frame: loads automatic sections once no job is running and
    /// keeps system metrics fresh. Returns how soon it wants another frame.
    pub fn update(&mut self) -> Option<Duration> {
        self.poll_worker();
        self.poll_cpu_reading();
        let wants_drives = self.refresh_drives();
        let now = self.control.progress();
        if self.busy.as_ref().is_some_and(|busy| !busy.mutating) && now != Default::default() {
            self.progress = ScanProgress {
                fraction: now
                    .fraction()
                    .map(|fraction| fraction.max(self.progress.fraction.unwrap_or(0.0))),
                checked: now.checked,
            };
        }
        let wants_status = matches!(
            self.section,
            Section::Status | Section::Overview | Section::Storage
        );
        if wants_status
            && self
                .status_read_at
                .is_none_or(|read_at| read_at.elapsed() >= STATUS_REFRESH)
        {
            self.read_status();
        }
        if self.busy.is_none() {
            if let Some(section) = self.waiting.take() {
                self.scan(section);
            } else if self.section == Section::Overview {
                let clean = self.wants_auto_load(Section::Clean);
                let apps = self.wants_auto_load(Section::Applications);
                match (clean, apps) {
                    (true, true) => self.scan_overview(),
                    (true, false) => self.start_scan(Section::Clean),
                    (false, true) => self.start_scan(Section::Applications),
                    (false, false) => {}
                }
            } else if self.section.spec().automatic && self.wants_auto_load(self.section) {
                self.start_scan(self.section);
            }
        }
        if self.busy.is_some() {
            Some(Duration::from_millis(120))
        } else if wants_status || wants_drives {
            Some(STATUS_REFRESH)
        } else {
            None
        }
    }

    #[cfg(test)]
    pub fn hold_first_scan(&mut self, section: Section) -> impl Sized {
        for section in [Section::Clean, Section::Applications, section] {
            self.discard_scan(section);
            self.loaded[section.index()] = true;
        }
        self.begin_job(
            "Scanning".to_string(),
            false,
            vec![Section::Clean, Section::Applications, section],
        )
    }

    #[cfg(test)]
    pub fn hold_status_refresh(&mut self) {
        self.status_read_at = Some(Instant::now() + Duration::from_secs(3600));
        self.cpu_reading = None;
    }

    pub fn read_status(&mut self) {
        self.status = Some(system::collect());
        self.status_read_at = Some(Instant::now());
        if self.cpu_reading.is_some() {
            return;
        }
        let (sender, reading) = mpsc::channel();
        self.cpu_reading = Some(reading);
        let waker = self.waker.clone();
        std::thread::spawn(move || {
            let delivered = sender.send(system::sample_processes()).is_ok();
            if let Some(waker) = waker.filter(|_| delivered) {
                waker();
            }
        });
    }

    fn poll_cpu_reading(&mut self) {
        let Some(reading) = &self.cpu_reading else {
            return;
        };
        match reading.try_recv() {
            Ok(sample) => self.cpu_samples.push_back(sample),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
        }
        self.cpu_reading = None;
        while self
            .cpu_samples
            .front()
            .is_some_and(|oldest| oldest.at.elapsed() > CPU_WINDOW + STATUS_REFRESH)
        {
            self.cpu_samples.pop_front();
        }
    }

    /// Processes that averaged at least 80% of one core over the samples
    /// kept, busiest first, with the window length. None until the samples
    /// span 20 seconds.
    pub fn cpu_check(&self) -> Option<(Vec<HighCpu>, Duration)> {
        let (oldest, newest) = (self.cpu_samples.front()?, self.cpu_samples.back()?);
        let window = newest.at.saturating_duration_since(oldest.at);
        if window < CPU_MIN_WINDOW || newest.processes.is_empty() {
            return None;
        }
        Some((
            system::sustained_high_cpu(oldest, newest, CPU_BUSY_PERCENT),
            window,
        ))
    }

    pub fn can_start(&self) -> bool {
        self.busy.is_none()
    }

    /// True while a scan that loads `section` runs.
    pub fn is_scanning(&self, section: Section) -> bool {
        self.busy
            .as_ref()
            .is_some_and(|busy| !busy.mutating && busy.sections.contains(&section))
    }

    pub fn is_first_scan(&self, section: Section) -> bool {
        self.is_scanning(section) && self.len(section) == 0
    }

    pub fn is_waiting(&self, section: Section) -> bool {
        self.waiting == Some(section)
    }

    fn has_scan(&self, section: Section) -> bool {
        match section {
            Section::Activity => false,
            Section::Homebrew => self.brew.is_some(),
            _ => true,
        }
    }

    pub fn scan(&mut self, section: Section) {
        if let Some(busy) = &self.busy {
            let running = match section {
                Section::Overview => Section::Clean,
                section => section,
            };
            if self.has_scan(section) && !busy.sections.contains(&running) {
                self.waiting = Some(section);
            }
            return;
        }
        self.stopped[section.index()] = false;
        if section == Section::Overview {
            self.scan_overview();
            return;
        }
        if section == Section::Disk {
            self.disk_tree = None;
        }
        self.start_scan(section);
    }

    fn start_scan(&mut self, section: Section) {
        if !self.can_start() {
            return;
        }
        if !self.has_scan(section) {
            return;
        }
        self.loaded[section.index()] = true;
        let home = self.home.clone();
        if let Some((label, scan)) = section.spec().scan {
            if let Some(drive) = self.place(section).cloned() {
                self.scan_drive(section, label, drive);
                return;
            }
            if section == Section::AiLeftovers {
                let processes = Arc::clone(&self.ai_processes);
                self.spawn(label, vec![section], move |cancel| {
                    let list = processes();
                    let holders = list
                        .as_deref()
                        .map(|list| ai_cache_holders(&home, list))
                        .unwrap_or_default();
                    let snapshot: ProcessList = Arc::new(move || list.clone());
                    WorkerMessage::AiItems(scan_ai_leftovers_with(&home, snapshot, cancel), holders)
                });
                return;
            }
            self.spawn(label, vec![section], move |cancel| {
                WorkerMessage::Items(section, scan(&home, cancel), None)
            });
            return;
        }
        match section {
            Section::TerminalChats => {
                self.spawn("Looking for terminal chats", vec![section], move |cancel| {
                    WorkerMessage::Chats(scan_terminal_chats(&home, cancel))
                })
            }
            Section::Applications => {
                self.spawn("Measuring installed apps", vec![section], move |cancel| {
                    WorkerMessage::Applications(scan_apps(&home, cancel))
                })
            }
            Section::Disk => self.open_folder(self.disk_root.clone()),
            Section::Homebrew => {
                if let Some(brew) = self.brew.clone() {
                    self.spawn("Reading Homebrew", vec![section], move |cancel| {
                        let roots = HomebrewRoots::for_home(&home);
                        WorkerMessage::Homebrew(scan_homebrew(brew.as_ref(), &roots, cancel))
                    });
                }
            }
            Section::Status | Section::Storage => {
                self.read_status();
                self.spawn(
                    "Reading Trash and snapshots",
                    vec![section],
                    move |cancel| {
                        WorkerMessage::Storage(
                            system::storage_extras(&home, cancel),
                            system::volume_usage(),
                        )
                    },
                );
            }
            _ => {}
        }
    }

    fn scan_overview(&mut self) {
        let home = self.home.clone();
        for section in [Section::Clean, Section::Applications] {
            self.loaded[section.index()] = true;
            self.stopped[section.index()] = false;
        }
        self.spawn(
            "Scanning caches and apps",
            vec![Section::Clean, Section::Applications],
            move |cancel| {
                let (clean, apps, volumes) = std::thread::scope(|scope| {
                    let apps = scope.spawn(|| scan_apps(&home, cancel));
                    let volumes = scope.spawn(system::volume_usage);
                    let clean = scan_cleanup(&home, cancel);
                    (
                        clean,
                        apps.join().unwrap_or_else(|panic| resume_unwind(panic)),
                        volumes.join().unwrap_or_else(|panic| resume_unwind(panic)),
                    )
                });
                WorkerMessage::Overview(clean, apps, volumes)
            },
        );
    }

    /// Measures your files, developer tools, backups, Mail and Messages,
    /// and the Trash, so the storage bar can name more of the used space.
    /// Reads Desktop, Documents and Downloads, so it waits for a click.
    pub fn measure_storage(&mut self) {
        if !self.can_start() {
            return;
        }
        let home = self.home.clone();
        self.spawn(
            "Measuring storage",
            vec![Section::Overview],
            move |control| {
                let volumes = system::volume_usage();
                let extras = system::storage_extras(&home, control);
                WorkerMessage::Breakdown(volumes, system::storage_breakdown(&home, control), extras)
            },
        );
    }

    pub fn open_folder(&mut self, root: PathBuf) {
        if !self.can_start() {
            return;
        }
        // Clear the old listing so a cancelled scan never shows one folder's
        // entries under another folder's path.
        self.loaded[Section::Disk.index()] = true;
        self.stopped[Section::Disk.index()] = false;
        self.disk_items.clear();
        self.focus[Section::Disk.index()] = None;
        self.path_draft = tilde_path(&root, &self.home);
        self.disk_root = root.clone();
        let label = format!("Measuring {}", tilde_path(&root, &self.home));
        self.disk_drive = None;
        let measured = self.disk_tree.clone().filter(|tree| tree.covers(&root));
        let home = self.home.clone();
        self.spawn(label, vec![Section::Disk], move |cancel| {
            let drive = Drive::holding(&root);
            let root = match &drive {
                Some(_) => std::fs::canonicalize(&root).unwrap_or(root),
                None => root,
            };
            let is_measured = measured.is_some();
            let tree = match measured {
                Some(tree) => Ok(tree),
                None => measure_tree(&root, cancel).map(Arc::new),
            };
            let result = tree.and_then(|tree| Ok((tree.list(&root, &home)?, tree)));
            let visit = match drive {
                Some(drive) if is_measured || cancel.is_stopped() => {
                    Some(DriveVisit { drive, trash: None })
                }
                Some(drive) => Some(DriveVisit::with_trash(drive, cancel)),
                None => None,
            };
            match visit {
                Some(visit) if !visit.drive.is_connected() => {
                    WorkerMessage::DriveGone(Section::Disk, visit.drive)
                }
                visit => WorkerMessage::Disk(root, result, visit),
            }
        });
    }

    pub fn open_home(&mut self) {
        self.open_folder(self.home.clone());
    }

    pub fn open_startup_disk(&mut self) {
        self.open_folder(PathBuf::from("/"));
    }

    /// Opens the folder typed in the path field. Accepts `~` for home.
    pub fn open_typed_folder(&mut self) {
        let entered = self.path_draft.trim();
        let path = match entered.strip_prefix('~') {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                self.home.join(rest.trim_start_matches('/'))
            }
            _ => PathBuf::from(entered),
        };
        if path.is_absolute() {
            self.open_folder(path);
        } else {
            let text = format!("{entered} is not a folder. Enter a full path or start with ~.");
            self.set_message(MessageKind::Info, text);
        }
    }

    pub fn open_parent(&mut self) {
        if let Some(parent) = self.disk_root.parent() {
            self.open_folder(parent.to_path_buf());
        }
    }

    fn discard_scan(&mut self, section: Section) {
        let index = section.index();
        self.loaded[index] = false;
        self.stopped[index] = true;
        self.focus[index] = None;
        self.scan_errors[index].clear();
        if let Some(items) = self.items_mut(section) {
            items.clear();
        }
        match section {
            Section::Applications => {
                self.app_items.clear();
                self.app_names.clear();
            }
            Section::AiLeftovers => self.ai_holders.clear(),
            Section::Homebrew => self.homebrew.clear(),
            Section::TerminalChats => self.chats.clear(),
            Section::Disk => self.disk_items.clear(),
            _ => {}
        }
    }

    pub fn cancel_scan(&mut self) {
        let Some(busy) = self.busy.as_ref().filter(|busy| !busy.mutating) else {
            return;
        };
        // The walk stops at its next folder; its result carries the old
        // generation and is discarded.
        self.control.stop();
        for section in busy.sections.clone() {
            self.discard_scan(section);
        }
        self.generation += 1;
        self.busy = None;
        self.waiting = None;
        self.message = match self.operation_summary.take() {
            Some(summary) => StatusMessage {
                text: format!(
                    "{} Rescan stopped; scan again to refresh the list.",
                    summary.text
                ),
                kind: summary.kind,
            },
            None => StatusMessage {
                text: "Scan stopped. Scan again when you are ready.".to_string(),
                kind: MessageKind::Info,
            },
        };
    }

    // ADR-0013: Quitting waits for a running job
    pub fn can_quit(&self) -> bool {
        !self.busy.as_ref().is_some_and(|busy| busy.mutating)
    }

    pub fn mutating(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.mutating)
    }

    pub fn close_after_job(&mut self) {
        let Some(busy) = &self.busy else {
            return;
        };
        let doing = job_phrase(&busy.label);
        self.closes_after_job = true;
        self.set_message(
            MessageKind::Info,
            format!("Dasypus is still {doing}. It closes when that is done."),
        );
    }

    pub fn take_close(&mut self) -> bool {
        self.can_quit()
            && std::mem::take(&mut self.closes_after_job)
            && !self.message.is_error()
            && self.notice.is_none()
    }

    fn spawn<F>(&mut self, label: impl Into<String>, sections: Vec<Section>, work: F)
    where
        F: FnOnce(&Control) -> WorkerMessage + Send + 'static,
    {
        self.start_job(label.into(), false, sections, work);
    }

    fn start_job<F>(&mut self, label: String, mutating: bool, sections: Vec<Section>, work: F)
    where
        F: FnOnce(&Control) -> WorkerMessage + Send + 'static,
    {
        let mut reply = self.begin_job(label, mutating, sections);
        let control = Arc::clone(&self.control);
        std::thread::spawn(move || {
            let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| work(&control)))
                .map_err(|panic| panic_text(panic.as_ref()));
            reply.send(outcome);
        });
    }

    fn begin_job(&mut self, label: String, mutating: bool, sections: Vec<Section>) -> Reply {
        self.generation += 1;
        self.control = Arc::default();
        self.progress = ScanProgress::default();
        self.mutating.store(mutating, Ordering::SeqCst);
        self.busy = Some(Busy {
            label,
            mutating,
            sections,
        });
        Reply {
            generation: self.generation,
            sender: Some(self.sender.clone()),
            waker: self.waker.clone(),
        }
    }

    fn fail_job(&mut self, details: &str) {
        let Some(busy) = self.busy.take() else {
            return;
        };
        let doing = job_phrase(&busy.label);
        let mut text = format!("Dasypus hit an internal error while {doing}.");
        if busy.mutating {
            text.push_str(" Some items may already have moved or been removed.");
        }
        text.push_str(" Nothing else was changed after that point. You can try again.");
        if let Some(summary) = self.operation_summary.take() {
            text = format!("{} {text}", summary.text);
        }
        self.activity.insert(
            0,
            ActivityEntry {
                when: SystemTime::now(),
                summary: text.clone(),
                details: vec![format!("Internal error: {}", detail_text(details))],
                failed: true,
            },
        );
        self.set_message(MessageKind::Error, text);
        if !busy.mutating {
            for section in busy.sections {
                self.discard_scan(section);
            }
            return;
        }
        self.breakdown = None;
        self.extras = None;
        self.loaded[Section::Status.index()] = false;
        self.loaded[Section::Storage.index()] = false;
        self.operation_summary = Some(self.message.clone());
        for section in busy.sections {
            self.scan(section);
        }
    }

    pub fn poll_worker(&mut self) {
        while let Ok((generation, outcome)) = self.receiver.try_recv() {
            if generation != self.generation {
                continue;
            }
            self.control = Arc::default();
            self.mutating.store(false, Ordering::SeqCst);
            let message = match outcome {
                Ok(message) => message,
                Err(details) => {
                    self.fail_job(&details);
                    continue;
                }
            };
            self.busy = None;
            let mut refresh_failed = false;
            let mut kind = MessageKind::Info;
            let message = match message {
                WorkerMessage::DriveGone(section, drive) => {
                    self.forget_place(section);
                    kind = MessageKind::Error;
                    refresh_failed = true;
                    drive.gone()
                }
                WorkerMessage::Items(section, result, visit) => {
                    if let Some(visit) = visit {
                        self.keep_visit(section, visit);
                    }
                    let count = result.items.len();
                    if let Some(items) = self.items_mut(section) {
                        *items = result.items;
                    }
                    self.finish_scan(section, count, result.errors)
                }
                WorkerMessage::Chats(result) => {
                    let count = result.items.len();
                    self.chats = result.items;
                    self.finish_scan(Section::TerminalChats, count, result.errors)
                }
                WorkerMessage::Applications(result) => self.finish_apps(result),
                WorkerMessage::Overview(clean, apps, volumes) => {
                    let count = clean.items.len();
                    self.clean_items = clean.items;
                    let clean = self.finish_scan(Section::Clean, count, clean.errors);
                    let apps = self.finish_apps(apps);
                    self.keep_volumes(volumes);
                    format!("Caches: {clean} Apps: {apps}")
                }
                WorkerMessage::Breakdown(volumes, breakdown, extras) => {
                    self.keep_volumes(volumes);
                    self.breakdown = Some(breakdown);
                    self.extras = Some(extras);
                    "Storage measured.".to_string()
                }
                WorkerMessage::Disk(root, result, visit) => {
                    self.path_draft = tilde_path(&root, &self.home);
                    self.disk_root = root.clone();
                    if let Some(visit) = visit {
                        self.keep_visit(Section::Disk, visit);
                    }
                    if result.is_err() {
                        kind = MessageKind::Error;
                    }
                    self.finish_disk(&root, result)
                }
                WorkerMessage::Storage(extras, volumes) => {
                    self.extras = Some(extras);
                    self.keep_volumes(volumes);
                    "Storage and system metrics refreshed.".to_string()
                }
                WorkerMessage::Operation(section, result, lost) => {
                    self.finish_operation(section, result);
                    if let Some(drive) = lost {
                        self.forget_place(section);
                        let text = format!("{} {}", self.message.text(), drive.gone());
                        self.set_message(MessageKind::Error, text);
                    }
                    continue;
                }
                WorkerMessage::Homebrew(scan) => {
                    let count = scan.items.len();
                    refresh_failed = !scan.errors.is_empty();
                    if count == 0 && refresh_failed {
                        kind = MessageKind::Error;
                    }
                    self.homebrew = scan.items;
                    self.finish_scan(Section::Homebrew, count, scan.errors)
                }
                WorkerMessage::BrewRun(report) => {
                    self.finish_brew_run(report);
                    continue;
                }
                WorkerMessage::Pruned(report, holders) => {
                    self.finish_prune(report, holders);
                    continue;
                }
                WorkerMessage::AiItems(result, holders) => {
                    let count = result.items.len();
                    self.ai_items = result.items;
                    self.ai_holders = holders.into_iter().collect();
                    let listed: Vec<&CacheHolder> = self.ai_holders.values().flatten().collect();
                    self.still_running.retain(|(pid, command)| {
                        listed
                            .iter()
                            .any(|holder| holder.pid == *pid && holder.command == *command)
                    });
                    self.finish_scan(Section::AiLeftovers, count, result.errors)
                }
                WorkerMessage::Quit(outcomes) => {
                    self.finish_quit(outcomes);
                    continue;
                }
            };
            self.message = match self.operation_summary.take() {
                Some(summary) if refresh_failed => StatusMessage {
                    text: format!("{} {message}", summary.text),
                    kind: summary.kind,
                },
                Some(summary) => StatusMessage {
                    text: format!("{} List refreshed.", summary.text),
                    kind: summary.kind,
                },
                None => StatusMessage {
                    text: message,
                    kind,
                },
            };
        }
    }

    fn keep_volumes(&mut self, volumes: Option<VolumeUsage>) {
        if volumes.is_some() {
            self.volumes = volumes;
        }
    }

    fn finish_apps(&mut self, result: ScanResult<AppItem>) -> String {
        self.app_items = result.items;
        self.app_names = app_names(&self.app_items);
        self.finish_scan(Section::Applications, self.app_items.len(), result.errors)
    }

    fn finish_disk(
        &mut self,
        root: &Path,
        result: std::io::Result<(ScanResult<DiskItem>, Arc<DiskTree>)>,
    ) -> String {
        let index = Section::Disk.index();
        match result {
            Ok((scan, tree)) => {
                self.disk_items = scan.items;
                self.disk_tree = Some(tree);
                self.focus[index] = (!self.disk_items.is_empty()).then_some(0);
                let mut text = format!(
                    "{} in {}",
                    plural(self.disk_items.len(), "item", "items"),
                    tilde_path(root, &self.home)
                );
                if !scan.errors.is_empty() {
                    text.push_str(&format!(
                        "; {} could not be read",
                        plural(scan.errors.len(), "item", "items")
                    ));
                }
                self.scan_errors[index] = scan.errors;
                text + "."
            }
            Err(error) => {
                self.disk_items.clear();
                self.focus[index] = None;
                self.scan_errors[index].clear();
                format!("Cannot open {}: {error}", tilde_path(root, &self.home))
            }
        }
    }

    fn finish_scan(&mut self, section: Section, count: usize, errors: Vec<String>) -> String {
        let index = section.index();
        let len = self.len(section);
        self.focus[index] = (len > 0).then(|| self.focus[index].unwrap_or(0).min(len - 1));
        let text = if errors.is_empty() {
            format!("Found {}.", plural(count, "item", "items"))
        } else {
            format!(
                "Found {}; {} could not be read.",
                plural(count, "item", "items"),
                plural(errors.len(), "location", "locations")
            )
        };
        self.scan_errors[index] = errors;
        text
    }

    fn invalidate(&mut self, moved: &[PathBuf]) {
        if moved.is_empty() {
            return;
        }
        let size = |path: &PathBuf| {
            self.disk_items
                .iter()
                .find(|item| &item.path == path)
                .map(|item| item.bytes)
        };
        let sizes: Option<Vec<u64>> = moved.iter().map(size).collect();
        let mut disk_stale = false;
        match (self.disk_tree.as_mut().and_then(Arc::get_mut), sizes) {
            (Some(tree), Some(sizes)) => {
                for (path, bytes) in moved.iter().zip(sizes) {
                    tree.remove(path, bytes);
                }
            }
            _ => {
                self.disk_tree = None;
                disk_stale = moved.iter().any(|path| path.starts_with(&self.disk_root));
            }
        }
        let gone = |path: &Path| moved.iter().any(|moved| path.starts_with(moved));
        for section in Section::ALL {
            let changed = match section {
                Section::Applications => drop_rows(&mut self.app_items, |app| gone(&app.path)),
                Section::TerminalChats => drop_rows(&mut self.chats, |chat| {
                    chat.paths.iter().any(|item| gone(&item.path))
                }),
                Section::Disk => {
                    if disk_stale {
                        self.loaded[Section::Disk.index()] = false;
                        let had_items = !self.disk_items.is_empty();
                        self.disk_items.clear();
                        had_items
                    } else {
                        drop_rows(&mut self.disk_items, |item| gone(&item.path))
                    }
                }
                Section::Duplicates => {
                    let dropped = drop_rows(&mut self.duplicate_items, |item| gone(&item.path));
                    let pruned = prune_orphan_duplicate_groups(&mut self.duplicate_items);
                    dropped || pruned
                }
                _ => self
                    .items_mut(section)
                    .is_some_and(|items| drop_rows(items, |item| gone(&item.path))),
            };
            if changed {
                self.focus[section.index()] = None;
            }
        }
        for app in &mut self.app_items {
            app.related.retain(|related| !gone(&related.path));
            app.data.retain(|data| !gone(&data.path));
        }
    }

    fn finish_operation(&mut self, section: Section, result: OperationResult) {
        let moved = plural(result.moved, "item", "items");
        let summary = if !result.failures.is_empty() {
            format!("Moved {moved} to Trash; {} failed.", result.failures.len())
        } else {
            format!("Moved {moved} ({}) to Trash.", format_bytes(result.bytes))
        };
        let mut details: Vec<String> = result
            .moved_paths
            .iter()
            .map(|path| tilde_path(path, &self.home))
            .collect();
        details.extend(result.notes.iter().cloned());
        details.extend(
            result
                .failures
                .iter()
                .map(|failure| format!("Failed: {failure}")),
        );
        if !result.failures.is_empty() || !result.notes.is_empty() {
            let mut lines = result.failures.clone();
            lines.extend(result.notes.clone());
            self.notice = Some(Notice {
                title: "Some items need your attention".to_string(),
                lines,
            });
        }
        self.activity.insert(
            0,
            ActivityEntry {
                when: SystemTime::now(),
                summary: summary.clone(),
                details,
                failed: !result.failures.is_empty(),
            },
        );
        self.invalidate(&result.moved_paths);
        if result.moved > 0 {
            self.breakdown = None;
            self.extras = None;
            self.loaded[Section::Status.index()] = false;
            self.loaded[Section::Storage.index()] = false;
        }
        self.set_message(
            MessageKind::Result {
                failed: !result.failures.is_empty(),
            },
            summary,
        );
        if section == Section::Disk {
            self.add_to_drive_trash(result.bytes);
            return;
        }
        self.operation_summary = Some(self.message.clone());
        self.scan(section);
    }

    fn finish_brew_run(&mut self, report: UninstallReport) {
        let failed = report.ran.iter().filter(|record| !record.success).count();
        let incomplete = failed > 0 || !report.refused.is_empty();
        let ran = plural(report.ran.len(), "brew command", "brew commands");
        let summary = if !incomplete {
            format!("Ran {ran} ({} removed).", format_bytes(report.bytes))
        } else {
            format!(
                "Ran {ran}; {failed} failed, {} refused.",
                report.refused.len()
            )
        };
        let mut details = Vec::new();
        for record in &report.ran {
            details.push(format!("{}: {}", record.command, record.status));
            details.extend(record.output.iter().map(|line| format!("    {line}")));
        }
        details.extend(
            report
                .refused
                .iter()
                .map(|reason| format!("Refused: {reason}")),
        );
        if incomplete {
            let mut lines: Vec<String> = report
                .ran
                .iter()
                .filter(|record| !record.success)
                .map(|record| format!("{} failed ({}).", record.command, record.status))
                .collect();
            lines.extend(report.refused.iter().cloned());
            self.notice = Some(Notice {
                title: "Some Homebrew items need your attention".to_string(),
                lines,
            });
        }
        self.activity.insert(
            0,
            ActivityEntry {
                when: SystemTime::now(),
                summary: summary.clone(),
                details,
                failed: incomplete,
            },
        );
        if report.ran.iter().any(|record| record.success) {
            self.breakdown = None;
        }
        self.set_message(MessageKind::Result { failed: incomplete }, summary);
        self.operation_summary = Some(self.message.clone());
        self.scan(Section::Homebrew);
    }

    fn finish_quit(&mut self, outcomes: Vec<QuitOutcome>) {
        let quit = outcomes
            .iter()
            .filter(|outcome| outcome.result == QuitResult::Quit)
            .count();
        let not = outcomes.len() - quit;
        for outcome in outcomes.iter().rev() {
            let holder = &outcome.holder;
            let signal = outcome.signal.name();
            let result = match &outcome.result {
                QuitResult::Quit => format!("{signal} sent, it quit."),
                QuitResult::StillRunning => format!(
                    "{signal} sent, still running after {} seconds.",
                    QUIT_WAIT.as_secs()
                ),
                QuitResult::Refused(refusal) => format!("{}.", refusal.text(holder.pid)),
                QuitResult::Failed(error) => format!("{signal} failed: {error}."),
            };
            self.activity.insert(
                0,
                ActivityEntry {
                    when: SystemTime::now(),
                    summary: format!("PID {} {}: {result}", holder.pid, holder.short),
                    details: vec![holder.shown_command()],
                    failed: outcome.result != QuitResult::Quit,
                },
            );
        }
        self.still_running.retain(|(pid, command)| {
            !outcomes.iter().any(|outcome| {
                outcome.holder.pid == *pid
                    && outcome.holder.command == *command
                    && outcome.result == QuitResult::Quit
            })
        });
        let running: Vec<&CacheHolder> = outcomes
            .iter()
            .filter(|outcome| outcome.result == QuitResult::StillRunning)
            .map(|outcome| &outcome.holder)
            .collect();
        for holder in &running {
            let key = (holder.pid, holder.command.clone());
            if !self.still_running.contains(&key) {
                self.still_running.push(key);
            }
        }
        let mut text = if not == 0 {
            format!("{} quit.", plural(quit, "process", "processes"))
        } else {
            format!(
                "{quit} of {} quit; {not} did not. See Activity.",
                plural(outcomes.len(), "process", "processes")
            )
        };
        if !running.is_empty() {
            text.push_str(&format!(
                " Still running: {}. Force quit… is in the details panel.",
                pid_list(&running)
            ));
        }
        self.set_message(MessageKind::Result { failed: not > 0 }, text);
        self.operation_summary = Some(self.message.clone());
        self.scan(Section::AiLeftovers);
    }

    fn finish_prune(&mut self, report: PruneReport, holders: Vec<CacheHolder>) {
        let summary = if report.success {
            format!("Pruned the cache: {}", report.text)
        } else if report.lock_timeout {
            format!("Prune stopped: other uv processes held the cache for {UV_LOCK_WAIT_SECONDS} seconds, so nothing was removed. Close the tools started by uv, then prune again.")
        } else {
            format!("Prune failed: {}", report.text)
        };
        let mut details = vec![report.command, report.text];
        details.extend(holders.iter().map(|holder| {
            format!(
                "Still using the cache: PID {}: {}",
                holder.pid,
                holder.shown_command()
            )
        }));
        self.activity.insert(
            0,
            ActivityEntry {
                when: SystemTime::now(),
                summary: summary.clone(),
                details,
                failed: !report.success,
            },
        );
        if report.success {
            self.breakdown = None;
        }
        let kind = if report.success {
            MessageKind::Result { failed: false }
        } else {
            MessageKind::Error
        };
        let message = if holders.is_empty() {
            summary
        } else {
            let holders: Vec<&CacheHolder> = holders.iter().collect();
            format!("{summary} Still using it: {}.", pid_list(&holders))
        };
        self.set_message(kind, message);
        self.operation_summary = Some(self.message.clone());
        self.scan(Section::AiLeftovers);
    }

    fn rows(&self, section: Section) -> Option<&dyn Rows> {
        match section {
            Section::Applications => Some(&self.app_items),
            Section::Homebrew => Some(&self.homebrew),
            Section::TerminalChats => Some(&self.chats),
            Section::Disk => Some(&self.disk_items),
            section => self.items(section).map(|items| items as &dyn Rows),
        }
    }

    fn rows_mut(&mut self, section: Section) -> Option<&mut dyn Rows> {
        match section {
            Section::Applications => Some(&mut self.app_items),
            Section::Homebrew => Some(&mut self.homebrew),
            Section::TerminalChats => Some(&mut self.chats),
            Section::Disk => Some(&mut self.disk_items),
            section => self.items_mut(section).map(|items| items as &mut dyn Rows),
        }
    }

    pub fn len(&self, section: Section) -> usize {
        match section {
            Section::Activity => self.activity.len(),
            section => self.rows(section).map_or(0, |rows| rows.len()),
        }
    }

    pub fn focus_index(&self) -> Option<usize> {
        self.focus[self.section.index()].filter(|index| *index < self.len(self.section))
    }

    pub fn set_focus(&mut self, index: usize) {
        self.focus[self.section.index()] = Some(index);
    }

    pub fn is_selected(&self, index: usize) -> bool {
        self.rows(self.section)
            .is_some_and(|rows| rows.is_selected(index))
    }

    /// Ticks or clears one item of the current section. A protected disk
    /// or Homebrew item stays clear.
    pub fn toggle(&mut self, index: usize) {
        if self.lock_text(self.section).is_some() {
            return;
        }
        if let Some(rows) = self.rows_mut(self.section) {
            rows.toggle(index);
        }
    }

    /// False for a list item Dasypus shows but never moves.
    pub fn can_tick(&self, index: usize) -> bool {
        self.lock_text(self.section).is_none()
            && self
                .rows(self.section)
                .and_then(|rows| rows.can_tick(index))
                .unwrap_or(false)
    }

    pub fn bulk_indices(&self, indices: &[usize]) -> Vec<usize> {
        let items = self.items(self.section);
        indices
            .iter()
            .copied()
            .filter(|&index| self.can_tick(index))
            .filter(|&index| {
                items
                    .and_then(|items| items.get(index))
                    .is_none_or(|item| item.removal_warning().is_none())
            })
            .collect()
    }

    pub fn all_ticked(&self, indices: &[usize]) -> bool {
        let tickable = self.bulk_indices(indices);
        !tickable.is_empty() && tickable.iter().all(|&index| self.is_selected(index))
    }

    /// The Terminal chats rows the filter and the "Older than" choice let
    /// through, in scan order: grouped by tool, newest first.
    pub fn visible_chats(&self) -> Vec<usize> {
        let filter = self.filter[Section::TerminalChats.index()].to_lowercase();
        let cutoff = self
            .chat_age
            .and_then(|days| SystemTime::now().checked_sub(Duration::from_secs(days * 86_400)));
        (0..self.chats.len())
            .filter(|&index| {
                let chat = &self.chats[index];
                let matches = filter.is_empty()
                    || [chat.tool.name(), &chat.project, &chat.name()]
                        .iter()
                        .any(|text| text.to_lowercase().contains(&filter));
                let old_enough = cutoff
                    .is_none_or(|cutoff| chat.changed.is_some_and(|changed| changed <= cutoff));
                matches && old_enough
            })
            .collect()
    }

    /// Ticks or clears "also move settings and app data" for one app.
    pub fn toggle_app_data(&mut self, index: usize) {
        if let Some(app) = self.app_items.get_mut(index) {
            app.include_data = !app.include_data;
        }
    }

    pub fn toggle_all(&mut self, indices: &[usize]) {
        let indices = self.bulk_indices(indices);
        let select = indices.iter().any(|&index| !self.is_selected(index));
        for &index in &indices {
            if self.is_selected(index) != select {
                self.toggle(index);
            }
        }
    }

    pub fn selected_total(&self, section: Section) -> (usize, u64) {
        self.rows(section)
            .map_or((0, 0), |rows| rows.selected_total())
    }

    /// Opens the review dialog for the current section's selection.
    pub fn review(&mut self) {
        if !self.can_start() {
            return;
        }
        let home = self.home.clone();
        let tilde = |path: &Path| tilde_path(path, &home);
        let confirmation = match self.section {
            Section::Applications => {
                let mut moves = Vec::new();
                let mut notes = Vec::new();
                let mut with_data = false;
                let mut shared_paths = HashSet::new();
                for app in self.app_items.iter().filter(|app| app.selected) {
                    moves.push((tilde(&app.path), app.bytes));
                    let related = related_app_data(&self.app_items, app);
                    moves.extend(
                        related
                            .paths
                            .iter()
                            .filter(|related| shared_paths.insert(related.path.clone()))
                            .map(|related| (tilde(&related.path), related.bytes)),
                    );
                    with_data |= app.include_data && !related.kept_shared;
                    if related.kept_shared {
                        notes.push(format!(
                            "{} shares caches and app data with another installed copy, so they stay.",
                            app.name
                        ));
                    }
                }
                if moves.is_empty() {
                    self.set_message(MessageKind::Info, "Select at least one app first.");
                    return;
                }
                notes.push(if with_data {
                    "Settings and app data move too for the apps where you ticked them. Documents stay.".to_string()
                } else {
                    "Settings, documents, and other personal data stay.".to_string()
                });
                notes.push("Quit an app before you uninstall it.".to_string());
                let apps = self.app_items.iter().filter(|app| app.selected).count();
                Confirmation {
                    title: format!("Uninstall {}?", plural(apps, "app", "apps")),
                    button: "Move to Trash".to_string(),
                    notes,
                    moves,
                    action: PendingAction::Applications,
                }
            }
            Section::Disk => {
                let selected: Vec<DiskItem> = self
                    .disk_items
                    .iter()
                    .filter(|item| item.selected)
                    .cloned()
                    .collect();
                let Some(confirmation) = self.disk_confirmation(selected) else {
                    return;
                };
                confirmation
            }
            Section::Homebrew => {
                let chosen: Vec<BrewItem> = self
                    .homebrew
                    .iter()
                    .filter(|item| item.selected)
                    .cloned()
                    .collect();
                let commands = match uninstall_commands(&self.homebrew, &chosen) {
                    Ok(commands) => commands,
                    Err(Refusal(reason)) => {
                        self.set_message(MessageKind::Info, reason);
                        return;
                    }
                };
                let moves: Vec<(String, u64)> = commands
                    .iter()
                    .map(|args| {
                        let bytes = chosen
                            .iter()
                            .find(|item| item.command() == *args)
                            .map_or(0, |item| item.bytes);
                        (command_line(args), bytes)
                    })
                    .collect();
                Confirmation {
                    title: format!(
                        "Uninstall {}?",
                        plural(moves.len(), "Homebrew item", "Homebrew items")
                    ),
                    button: "Uninstall".to_string(),
                    notes: Vec::new(),
                    moves,
                    action: PendingAction::Homebrew(chosen),
                }
            }
            Section::TerminalChats => {
                let chosen: Vec<Conversation> = self
                    .chats
                    .iter()
                    .filter(|chat| chat.selected && chat.can_move())
                    .cloned()
                    .collect();
                if chosen.is_empty() {
                    self.set_message(MessageKind::Info, "Select at least one conversation first.");
                    return;
                }
                let moves = chosen
                    .iter()
                    .map(|chat| (chat_confirmation_line(chat, &self.home), chat.bytes))
                    .collect();
                Confirmation {
                    title: format!(
                        "Move {} to Trash?",
                        plural(chosen.len(), "conversation", "conversations")
                    ),
                    button: "Move to Trash".to_string(),
                    notes: CHAT_NOTES.iter().map(|note| note.to_string()).collect(),
                    moves,
                    action: PendingAction::Chats(chosen),
                }
            }
            section => {
                let Some(items) = self.items(section) else {
                    return;
                };
                let mut warnings = HashMap::new();
                let mut moves: Vec<_> = items
                    .iter()
                    .filter(|item| item.selected)
                    .map(|item| {
                        let path = tilde(&item.path);
                        if let Some(warning) = item.removal_warning() {
                            warnings.insert(path.clone(), warning.to_string());
                        }
                        (path, item.bytes)
                    })
                    .collect();
                if moves.is_empty() {
                    self.set_message(MessageKind::Info, "Select at least one item first.");
                    return;
                }
                if !warnings.is_empty() {
                    moves.sort_by_key(|(path, _)| !warnings.contains_key(path));
                }
                let mut notes = vec![section.spec().trash_note.to_string()];
                let place = self.place(section);
                notes.extend(place.into_iter().flat_map(Self::drive_notes));
                if section == Section::Installers
                    && place.is_none()
                    && items
                        .iter()
                        .any(|item| item.selected && !item.path.starts_with(&self.home))
                {
                    notes.push("Items in /Applications belong to the whole Mac. macOS may ask for an administrator password to move them.".to_string());
                }
                if section == Section::Leftovers {
                    let selected = || items.iter().filter(|item| item.selected);
                    if selected().any(|item| {
                        item.path.extension().is_some_and(|e| e == "plist")
                            && item
                                .path
                                .parent()
                                .and_then(Path::file_name)
                                .is_some_and(|folder| {
                                    folder == "LaunchAgents" || folder == "LaunchDaemons"
                                })
                    }) {
                        notes.push("A startup item that is already running stops at the next restart or log-out.".to_string());
                    }
                    if selected().any(|item| !item.path.starts_with(&self.home)) {
                        notes.push("Items in /Library belong to the whole Mac. macOS asks for an administrator password to move them.".to_string());
                    }
                }
                Confirmation {
                    title: format!("Move {} to Trash?", plural(moves.len(), "item", "items")),
                    button: "Move to Trash".to_string(),
                    notes,
                    moves,
                    action: PendingAction::Items(section, warnings),
                }
            }
        };
        self.confirmation = Some(confirmation);
    }

    /// Opens the review dialog for the one disk map item in the inspector,
    /// whatever is ticked.
    pub fn review_focused_disk_item(&mut self) {
        if !self.can_start() || self.section != Section::Disk {
            return;
        }
        let focused = self
            .focus_index()
            .and_then(|index| self.disk_items.get(index))
            .cloned();
        self.confirmation = self.disk_confirmation(focused.into_iter().collect());
    }

    /// The prune command for an AI leftovers row: None when its tool has
    /// none, and the reason when the tool is not found or not trusted.
    pub fn prune_for(&self, index: usize) -> Option<Result<PruneCommand, String>> {
        let item = self.ai_items.get(index)?;
        prune_command(&item.path, &self.home, self.prune.as_ref())
    }

    /// Opens the review dialog for pruning the AI cache in the inspector.
    pub fn review_prune(&mut self) {
        if !self.can_start() || self.section != Section::AiLeftovers {
            return;
        }
        let Some(index) = self.focus_index() else {
            return;
        };
        let command = match self.prune_for(index) {
            Some(Ok(command)) => command,
            Some(Err(reason)) => {
                self.set_message(MessageKind::Info, reason);
                return;
            }
            None => return,
        };
        let bytes = self.ai_items.get(index).map_or(0, |item| item.bytes);
        let mut notes = vec![format!(
            "Cache folder: {}",
            tilde_path(&command.cache, &self.home)
        )];
        let processes = (self.ai_processes)();
        if let Some(busy) = processes.as_deref().and_then(uv_busy) {
            notes.push(format!("uv is busy: {busy}. Prune waits up to {UV_LOCK_WAIT_SECONDS} seconds for them to let go of the cache, and may stop without removing anything."));
            let holders: Vec<CacheHolder> = processes
                .as_deref()
                .map(|list| ai_cache_holders(&self.home, list))
                .unwrap_or_default()
                .into_iter()
                .filter(|(path, _)| *path == command.cache)
                .flat_map(|(_, holders)| holders)
                .collect();
            notes.extend(holder_lines(&holders));
        }
        self.confirmation = Some(Confirmation {
            title: format!("Prune the {} cache?", command.tool),
            button: "Prune".to_string(),
            notes,
            moves: vec![(command.command_line(), bytes)],
            action: PendingAction::Prune(command),
        });
    }

    fn uv_lock_holders(&self) -> Option<String> {
        uv_busy(&(self.ai_processes)()?)
    }

    /// The processes that used the AI cache at `index` in the latest scan.
    pub fn holders_for(&self, index: usize) -> &[CacheHolder] {
        self.ai_items
            .get(index)
            .and_then(|item| self.ai_holders.get(&item.path))
            .map_or(&[], Vec::as_slice)
    }

    /// True when `holder` still ran after Quit, so it offers Force quit.
    pub fn is_still_running(&self, holder: &CacheHolder) -> bool {
        self.still_running
            .iter()
            .any(|(pid, command)| *pid == holder.pid && *command == holder.command)
    }

    /// Opens the first Quit dialog for `pids` of the AI cache in the
    /// inspector, or Force quit for one process with `signal` Kill.
    pub fn review_quit(&mut self, pids: &[i32], signal: QuitSignal) {
        if !self.can_start() || self.section != Section::AiLeftovers {
            return;
        }
        let Some(index) = self.focus_index() else {
            return;
        };
        let Some(item) = self.ai_items.get(index) else {
            return;
        };
        let matched = self.holders_for(index).to_vec();
        let chosen: Vec<CacheHolder> = matched
            .iter()
            .filter(|holder| pids.contains(&holder.pid))
            .cloned()
            .collect();
        if chosen.is_empty() {
            return;
        }
        let step = match signal {
            QuitSignal::Term => QuitStep::Warning,
            QuitSignal::Kill => QuitStep::Force,
        };
        let request = QuitRequest {
            cache: item.path.clone(),
            chosen,
            matched,
            signal,
        };
        self.confirmation = Some(self.quit_confirmation(step, request));
    }

    fn quit_confirmation(&self, step: QuitStep, request: QuitRequest) -> Confirmation {
        let count = plural(request.chosen.len(), "process", "processes");
        let (title, button) = match step {
            QuitStep::Warning => ("Quit what uses this cache?".to_string(), "Continue"),
            QuitStep::Confirm => (format!("Quit {count}?"), "Quit"),
            QuitStep::Force => (format!("Force quit {count}?"), "Force Quit"),
        };
        let moves = request
            .chosen
            .iter()
            .map(|holder| match step {
                QuitStep::Confirm => (format!("PID {}  {}", holder.pid, holder.short), 0),
                _ => (format!("PID {}  {}", holder.pid, holder.shown_command()), 0),
            })
            .collect();
        Confirmation {
            title,
            button: button.to_string(),
            notes: vec![format!(
                "Cache folder: {}",
                tilde_path(&request.cache, &self.home)
            )],
            moves,
            action: PendingAction::Quit(step, request),
        }
    }

    fn disk_confirmation(&mut self, items: Vec<DiskItem>) -> Option<Confirmation> {
        if items.is_empty() {
            self.set_message(MessageKind::Info, "Select an item on the map first.");
            return None;
        }
        if let Some(item) = items.iter().find(|item| {
            item.protected
                || (self.disk_drive.is_none() && is_protected_disk_path(&item.path, &self.home))
        }) {
            let text = format!(
                "{} is protected. Dasypus does not move it to Trash.",
                item.name
            );
            self.set_message(MessageKind::Info, text);
            return None;
        }
        let mut notes = Vec::new();
        if items.iter().any(|item| item.is_directory) {
            notes.push("A folder moves with everything in it.".to_string());
        }
        if let Some(drive) = &self.disk_drive {
            notes.extend(Self::drive_notes(drive));
        } else if items.iter().any(|item| !item.path.starts_with(&self.home)) {
            notes.push("Items outside your home folder belong to the whole Mac. Other people and apps on this Mac may use them, and macOS may ask for an administrator password to move them.".to_string());
        }
        let title = match items.as_slice() {
            [item] => format!("Move {} to Trash?", item.name),
            items => format!("Move {} to Trash?", plural(items.len(), "item", "items")),
        };
        Some(Confirmation {
            title,
            button: "Move to Trash".to_string(),
            notes,
            moves: items
                .iter()
                .map(|item| (tilde_path(&item.path, &self.home), item.bytes))
                .collect(),
            action: PendingAction::Disk(items, self.disk_root.clone()),
        })
    }

    pub fn cancel_confirmation(&mut self) {
        self.confirmation = None;
    }

    /// Runs the reviewed operation. Only the dialog's Trash button calls this.
    pub fn accept_confirmation(&mut self) {
        if !self.can_start() {
            return;
        }
        let Some(confirmation) = self.confirmation.take() else {
            return;
        };
        if let PendingAction::Quit(QuitStep::Warning, request) = confirmation.action {
            self.confirmation = Some(self.quit_confirmation(QuitStep::Confirm, request));
            return;
        }
        let home = self.home.clone();
        let (label, section): (&str, Section) = match &confirmation.action {
            PendingAction::Items(Section::Clean, _) => {
                ("Moving caches and logs to Trash", Section::Clean)
            }
            PendingAction::Items(section, _) => ("Moving items to Trash", *section),
            PendingAction::Applications => ("Moving apps to Trash", Section::Applications),
            PendingAction::Disk(..) => ("Moving items to Trash", Section::Disk),
            PendingAction::Homebrew(_) => ("Uninstalling with Homebrew", Section::Homebrew),
            PendingAction::Chats(_) => ("Moving conversations to Trash", Section::TerminalChats),
            PendingAction::Prune(_) => ("Pruning the cache", Section::AiLeftovers),
            PendingAction::Quit(..) => ("Quitting processes", Section::AiLeftovers),
        };
        let holders = match &confirmation.action {
            PendingAction::Prune(_) => self.uv_lock_holders(),
            _ => None,
        };
        let label = match (holders, &confirmation.action) {
            (Some(holders), _) => {
                format!("Pruning: waiting up to {UV_LOCK_WAIT_SECONDS} seconds while {holders}")
            }
            (None, PendingAction::Quit(_, request)) => format!(
                "Quitting {}",
                plural(request.chosen.len(), "process", "processes")
            ),
            (None, _) => label.to_string(),
        };
        let items = self.items(section).cloned().unwrap_or_default();
        let apps = self.app_items.clone();
        let brew = self.brew.clone();
        let scan = self.homebrew.clone();
        let prune = Arc::clone(&self.prune);
        let processes = Arc::clone(&self.ai_processes);
        let control = Arc::clone(&self.process_control);
        let place = self.place(section).cloned();
        let action = confirmation.action;
        self.start_job(label, true, vec![section], move |_| {
            let result = match action {
                PendingAction::Items(..) => match &place {
                    Some(drive) => trash_drive_items(&items, drive, &home),
                    None => trash_items(&items, &home),
                },
                PendingAction::Applications => trash_apps(&apps, &home),
                PendingAction::Disk(items, root) => {
                    trash_disk_items(&items, &root, place.as_ref(), &home)
                }
                PendingAction::Chats(chosen) => trash_conversations(&chosen, &home),
                PendingAction::Prune(command) => {
                    let report = run_prune(&command, &home, prune.as_ref());
                    let holders = match processes().filter(|_| report.lock_timeout) {
                        Some(list) => ai_cache_holders(&home, &list)
                            .into_iter()
                            .filter(|(path, _)| *path == command.cache)
                            .flat_map(|(_, holders)| holders)
                            .collect(),
                        None => Vec::new(),
                    };
                    return WorkerMessage::Pruned(report, holders);
                }
                PendingAction::Quit(_, request) => {
                    return WorkerMessage::Quit(quit_processes(
                        &request,
                        control.as_ref(),
                        QUIT_WAIT,
                    ));
                }
                PendingAction::Homebrew(chosen) => {
                    let report = match brew {
                        Some(brew) => run_uninstall(
                            brew.as_ref(),
                            &scan,
                            &chosen,
                            &HomebrewRoots::for_home(&home),
                        ),
                        None => UninstallReport {
                            refused: vec!["Homebrew is not installed on this Mac.".to_string()],
                            ..UninstallReport::default()
                        },
                    };
                    return WorkerMessage::BrewRun(report);
                }
            };
            let lost = place.filter(|drive| section == Section::Disk && !drive.is_connected());
            WorkerMessage::Operation(section, result, lost)
        });
    }

    #[cfg(test)]
    pub fn inject_operation(&mut self, section: Section, result: OperationResult) {
        self.finish_operation(section, result);
    }

    #[cfg(test)]
    pub fn inject_homebrew(&mut self, brew: Arc<dyn BrewRunner>, scan: HomebrewScan) {
        self.brew = Some(brew);
        self.homebrew = scan.items;
        self.loaded[Section::Homebrew.index()] = true;
    }

    #[cfg(test)]
    pub fn inject_ai(&mut self, prune: Arc<dyn PruneRunner>, items: Vec<CleanItem>) {
        self.prune = prune;
        self.ai_items = items;
        self.loaded[Section::AiLeftovers.index()] = true;
    }
}

#[cfg(test)]
pub mod test_panic {
    use std::sync::Once;

    pub const MARKER: &str = "deliberate test panic";

    pub fn quiet() {
        static HOOK: Once = Once::new();
        HOOK.call_once(|| {
            let previous = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                let payload = info.payload();
                let text = payload
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
                if !text.is_some_and(|text| text.contains(MARKER)) {
                    previous(info);
                }
            }));
        });
    }
}

#[cfg(test)]
pub mod fake_prune {
    use dasypus::ai_leftovers::{PruneCommand, PruneRunner};
    use dasypus::homebrew::CommandOutput;
    use std::path::PathBuf;
    use std::sync::Mutex;

    pub struct FakePrune {
        found: Result<PathBuf, String>,
        runs: Mutex<Vec<PruneCommand>>,
        output: CommandOutput,
        panics: bool,
    }

    impl FakePrune {
        pub fn new(found: Result<PathBuf, String>) -> Self {
            Self::with_output(
                found,
                CommandOutput {
                    success: true,
                    code: Some(0),
                    stdout: String::new(),
                    stderr: "Removed 3 files (2.9MiB)\n".to_string(),
                },
            )
        }

        pub fn with_output(found: Result<PathBuf, String>, output: CommandOutput) -> Self {
            Self {
                found,
                runs: Mutex::new(Vec::new()),
                output,
                panics: false,
            }
        }

        pub fn panicking(found: Result<PathBuf, String>) -> Self {
            Self {
                panics: true,
                ..Self::new(found)
            }
        }

        pub fn runs(&self) -> Vec<PruneCommand> {
            self.runs.lock().unwrap().clone()
        }
    }

    impl PruneRunner for FakePrune {
        fn find(&self, _tool: &str, _candidates: &[PathBuf]) -> Result<PathBuf, String> {
            self.found.clone()
        }

        fn run(&self, command: &PruneCommand) -> CommandOutput {
            self.runs.lock().unwrap().push(command.clone());
            if self.panics {
                panic!("{}", super::test_panic::MARKER);
            }
            self.output.clone()
        }
    }
}

#[cfg(test)]
pub mod fake_processes {
    use dasypus::ai_leftovers::{Identity, ProcessControl, QuitSignal};
    use dasypus::system::ProcessInfo;
    use std::sync::Mutex;

    pub const UID: u32 = 501;

    /// A process list that only changes when a fake signal ends a process.
    pub struct FakeProcesses {
        list: Mutex<Vec<ProcessInfo>>,
        signals: Mutex<Vec<(i32, QuitSignal)>>,
        ignores_term: Vec<i32>,
    }

    impl FakeProcesses {
        pub fn new(commands: &[(i32, &str)], ignores_term: &[i32]) -> Self {
            Self {
                list: Mutex::new(
                    commands
                        .iter()
                        .map(|(pid, command)| ProcessInfo {
                            pid: *pid,
                            ppid: 1,
                            uid: UID,
                            command: command.to_string(),
                        })
                        .collect(),
                ),
                signals: Mutex::new(Vec::new()),
                ignores_term: ignores_term.to_vec(),
            }
        }

        pub fn list(&self) -> Vec<ProcessInfo> {
            self.list.lock().unwrap().clone()
        }

        pub fn signals(&self) -> Vec<(i32, QuitSignal)> {
            self.signals.lock().unwrap().clone()
        }
    }

    impl ProcessControl for FakeProcesses {
        fn processes(&self) -> Option<Vec<ProcessInfo>> {
            Some(self.list())
        }

        fn identity(&self) -> Identity {
            Identity {
                uid: UID,
                pid: 99_999,
                ppid: 99_998,
            }
        }

        fn signal(&self, pid: i32, signal: QuitSignal) -> std::io::Result<()> {
            self.signals.lock().unwrap().push((pid, signal));
            if signal == QuitSignal::Kill || !self.ignores_term.contains(&pid) {
                self.list
                    .lock()
                    .unwrap()
                    .retain(|process| process.pid != pid);
            }
            Ok(())
        }

        fn alive(&self, pid: i32) -> bool {
            self.list().iter().any(|process| process.pid == pid)
        }
    }
}

#[cfg(test)]
pub mod fake_brew {
    use dasypus::homebrew::{BrewItem, BrewRunner, CommandOutput, Group, HomebrewScan, Kind};
    use std::path::PathBuf;
    use std::sync::Mutex;

    pub const INFO: &str = r#"{"formulae":[
        {"name":"ghidra","full_name":"ghidra","tap":"homebrew/core","pinned":false,"dependencies":[],"installed":[{"version":"12.0","poured_from_bottle":true,"runtime_dependencies":[]}]},
        {"name":"gnupg","full_name":"gnupg","tap":"homebrew/core","pinned":false,"dependencies":[],"installed":[{"version":"2.5.24","poured_from_bottle":true,"runtime_dependencies":[]}]}
    ],"casks":[
        {"token":"obsidian","full_token":"obsidian","tap":"homebrew/cask","pinned":false,"url":"https://example.invalid/obsidian.zip","artifacts":[{"app":["Dasypus Test Missing Obsidian.app"]}],"depends_on":{}}
    ]}"#;

    #[derive(Default)]
    pub struct FakeBrew {
        pub calls: Mutex<Vec<Vec<String>>>,
        pub fail: Vec<String>,
    }

    impl FakeBrew {
        pub fn calls(&self) -> Vec<Vec<String>> {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone()
        }

        pub fn changes(&self) -> Vec<Vec<String>> {
            self.calls()
                .into_iter()
                .filter(|call| matches!(call[0].as_str(), "uninstall" | "untap" | "cleanup"))
                .filter(|call| call.get(1).map(String::as_str) != Some("--dry-run"))
                .collect()
        }
    }

    impl BrewRunner for FakeBrew {
        fn run(&self, args: &[String]) -> CommandOutput {
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(args.to_vec());
            if self.fail.contains(&args.join(" ")) {
                return CommandOutput {
                    success: false,
                    code: Some(1),
                    stdout: String::new(),
                    stderr: "Error: fake failure\n".to_string(),
                };
            }
            let missing = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/test-scratch/fake-brew-none");
            let stdout = match args.join(" ").as_str() {
                "info --json=v2 --installed" => INFO.to_string(),
                "--cellar" => missing.join("Cellar").display().to_string(),
                "--caskroom" => missing.join("Caskroom").display().to_string(),
                "--repository" => missing.display().to_string(),
                "leaves" | "tap" | "cleanup --dry-run" => String::new(),
                other => format!("==> {other}\n"),
            };
            CommandOutput {
                success: true,
                code: Some(0),
                stdout,
                stderr: String::new(),
            }
        }
    }

    fn item(kind: Kind, group: Group, name: &str, bytes: u64, protected: Option<&str>) -> BrewItem {
        BrewItem {
            kind,
            group,
            name: name.to_string(),
            tap: match kind {
                Kind::Formula => Some("homebrew/core".to_string()),
                Kind::Cask => Some("homebrew/cask".to_string()),
                Kind::Tap | Kind::Cleanup => None,
            },
            bytes,
            paths: Vec::new(),
            detail: format!("Fixed {} row.", kind.label().to_lowercase()),
            protected: protected.map(str::to_string),
            uninstall_steps: Vec::new(),
            selected: false,
        }
    }

    pub fn scan() -> HomebrewScan {
        let mut cleanup = item(
            Kind::Cleanup,
            Group::Cleanup,
            "Old versions and downloads",
            174_798_438,
            None,
        );
        cleanup.paths = vec![
            PathBuf::from("/opt/homebrew/Cellar/ripgrep/15.2.0"),
            PathBuf::from("/opt/homebrew/bin/orbctl"),
        ];
        let mut obsidian = item(
            Kind::Cask,
            Group::CasksWithoutApp,
            "obsidian",
            389_120_000,
            None,
        );
        obsidian.uninstall_steps = vec![
            "quits md.obsidian".to_string(),
            "removes package receipts md.obsidian.*".to_string(),
        ];
        HomebrewScan {
            items: vec![
                cleanup,
                item(Kind::Tap, Group::UnusedTaps, "exoscale/tap", 1_204_224, None),
                obsidian,
                item(Kind::Formula, Group::LargeFormulae, "ghidra", 813_072_384, None),
                item(
                    Kind::Formula,
                    Group::LargeFormulae,
                    "pandoc",
                    290_779_136,
                    Some("On the protected list: signing, access tools and shared runtimes stay installed."),
                ),
                item(
                    Kind::Formula,
                    Group::Protected,
                    "gnupg",
                    0,
                    Some("On the protected list: signing, access tools and shared runtimes stay installed."),
                ),
            ],
            errors: Vec::new(),
        }
    }
}

trait Row {
    fn selected(&self) -> bool;
    fn set_selected(&mut self, selected: bool);
    fn can_tick(&self) -> bool;
    fn bytes(&self) -> u64;
}

macro_rules! row {
    ($type:ty, $row:ident => $can_tick:expr) => {
        impl Row for $type {
            fn selected(&self) -> bool {
                self.selected
            }
            fn set_selected(&mut self, selected: bool) {
                self.selected = selected;
            }
            fn can_tick(&self) -> bool {
                let $row = self;
                $can_tick
            }
            fn bytes(&self) -> u64 {
                self.bytes
            }
        }
    };
}

row!(CleanItem, item => item.category.can_move());
row!(AppItem, _app => true);
row!(DiskItem, item => !item.protected);
row!(BrewItem, item => item.protected.is_none());
row!(Conversation, chat => chat.can_move());

trait Rows {
    fn len(&self) -> usize;
    fn is_selected(&self, index: usize) -> bool;
    fn can_tick(&self, index: usize) -> Option<bool>;
    fn toggle(&mut self, index: usize);
    fn selected_total(&self) -> (usize, u64);
}

impl<T: Row> Rows for Vec<T> {
    fn len(&self) -> usize {
        self.as_slice().len()
    }

    fn is_selected(&self, index: usize) -> bool {
        self.get(index).is_some_and(Row::selected)
    }

    fn can_tick(&self, index: usize) -> Option<bool> {
        self.get(index).map(Row::can_tick)
    }

    fn toggle(&mut self, index: usize) {
        if let Some(row) = self.get_mut(index) {
            let selected = !row.selected() && row.can_tick();
            row.set_selected(selected);
        }
    }

    fn selected_total(&self) -> (usize, u64) {
        self.iter()
            .filter(|row| row.selected())
            .fold((0, 0), |(count, bytes), row| {
                (count + 1, bytes + row.bytes())
            })
    }
}

fn drop_rows<T>(rows: &mut Vec<T>, gone: impl Fn(&T) -> bool) -> bool {
    let count = rows.len();
    rows.retain(|row| !gone(row));
    rows.len() != count
}

fn prune_orphan_duplicate_groups(rows: &mut Vec<CleanItem>) -> bool {
    let mut counts: HashMap<String, (usize, bool)> = HashMap::new();
    for item in rows.iter() {
        let entry = counts.entry(item.id.clone()).or_insert((0, false));
        entry.0 += 1;
        if item.category == dasypus::model::CleanCategory::KeptCopy {
            entry.1 = true;
        }
    }
    let before = rows.len();
    rows.retain(|item| {
        counts
            .get(&item.id)
            .is_some_and(|&(count, has_kept)| count >= 2 && has_kept)
    });
    rows.len() != before
}

/// Installed app names by lowercased bundle ID.
pub fn app_names(apps: &[AppItem]) -> HashMap<String, String> {
    apps.iter()
        .filter_map(|app| Some((app.bundle_id.as_ref()?.to_lowercase(), app.name.clone())))
        .collect()
}

fn uv_busy(processes: &[system::ProcessInfo]) -> Option<String> {
    let commands: Vec<&str> = processes
        .iter()
        .map(|process| process.command.as_str())
        .collect();
    uv_lock_holders(&commands)
}

/// One line per holder, PID then short command, at most `HOLDER_LINES`,
/// then "and N more".
pub fn holder_lines(holders: &[CacheHolder]) -> Vec<String> {
    let mut lines: Vec<String> = holders
        .iter()
        .take(HOLDER_LINES)
        .map(|holder| format!("{}  {}", holder.pid, holder.short))
        .collect();
    if holders.len() > HOLDER_LINES {
        lines.push(format!("and {} more", holders.len() - HOLDER_LINES));
    }
    lines
}

fn pid_list(holders: &[&CacheHolder]) -> String {
    const SHOWN: usize = 3;
    let mut pids: Vec<String> = holders
        .iter()
        .take(SHOWN)
        .map(|holder| holder.pid.to_string())
        .collect();
    if holders.len() > SHOWN {
        pids.push(format!("and {} more", holders.len() - SHOWN));
    }
    format!("PID {}", pids.join(", "))
}

pub fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn chat_confirmation_line(chat: &Conversation, home: &Path) -> String {
    let project = if chat.project.is_empty() {
        "No project"
    } else {
        &chat.project
    };
    format!(
        "{} · {} · {} · {}",
        chat.tool.name(),
        project,
        local_date(chat.changed),
        tilde_path(&chat.main, home)
    )
}

/// Shows paths inside the home folder as `~/…`.
pub fn tilde_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}

/// The local calendar date, such as "2026-11-23".
pub fn local_date(when: Option<SystemTime>) -> String {
    let Some(seconds) = when
        .and_then(|when| when.duration_since(SystemTime::UNIX_EPOCH).ok())
        .and_then(|elapsed| libc::time_t::try_from(elapsed.as_secs()).ok())
    else {
        return "Unknown date".to_string();
    };
    let mut parts = std::mem::MaybeUninit::<libc::tm>::zeroed();
    // SAFETY: localtime_r writes a complete tm into the provided buffer.
    if unsafe { libc::localtime_r(&seconds, parts.as_mut_ptr()) }.is_null() {
        return "Unknown date".to_string();
    }
    // SAFETY: localtime_r returned non-null, so it filled the buffer.
    let parts = unsafe { parts.assume_init() };
    format!(
        "{:04}-{:02}-{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday
    )
}

/// "Today", "Yesterday", "3 days ago", "5 weeks ago", "2 years ago".
pub fn age(modified: Option<SystemTime>) -> String {
    let Some(modified) = modified else {
        return "Unknown".to_string();
    };
    let Ok(elapsed) = SystemTime::now().duration_since(modified) else {
        return "Today".to_string();
    };
    let days = elapsed.as_secs() / 86_400;
    match days {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        2..=13 => format!("{days} days ago"),
        14..=59 => format!("{} weeks ago", days / 7),
        60..=729 => format!("{} months ago", days / 30),
        _ => format!("{} years ago", days / 365),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dasypus::model::RelatedPath;

    fn fixture_home() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home")
    }

    fn panicking_processes() -> ProcessList {
        Arc::new(|| panic!("{}", test_panic::MARKER))
    }

    fn assert_internal_error(state: &State, text: &str) {
        assert!(state.busy.is_none(), "the job ended");
        assert!(state.message.is_error(), "{}", state.message.text());
        assert_eq!(state.message.text(), text);
        let entry = &state.activity[0];
        assert!(entry.failed);
        assert!(
            entry
                .details
                .iter()
                .any(|line| line.contains(test_panic::MARKER)),
            "{:?}",
            entry.details
        );
    }

    #[test]
    fn a_scan_whose_worker_panics_ends_with_an_error_and_frees_the_app() {
        test_panic::quiet();
        let mut state = State::new(fixture_home(), None);
        state.section = Section::AiLeftovers;
        state.ai_processes = panicking_processes();
        state.scan(Section::AiLeftovers);
        wait_idle(&mut state);
        assert_internal_error(
            &state,
            "Dasypus hit an internal error while looking for AI leftovers. Nothing else was changed after that point. You can try again.",
        );
        assert!(!state.is_loaded(Section::AiLeftovers));
        state.update();
        assert!(state.busy.is_none(), "no automatic retry");

        state.ai_processes = Arc::new(|| Some(Vec::new()));
        state.scan(Section::AiLeftovers);
        wait_idle(&mut state);
        assert!(
            state.message.text().starts_with("Found"),
            "{}",
            state.message.text()
        );
        assert!(state.is_loaded(Section::AiLeftovers));
    }

    #[test]
    fn a_job_that_ends_without_a_result_frees_the_app() {
        let mut state = State::new(fixture_home(), None);
        let reply = state.begin_job(
            "Looking for installer files".to_string(),
            false,
            vec![Section::Installers],
        );
        assert!(state.busy.is_some());
        drop(reply);
        state.poll_worker();
        assert!(state.busy.is_none());
        assert!(state.message.is_error());
        assert_eq!(
            state.message.text(),
            "Dasypus hit an internal error while looking for installer files. Nothing else was changed after that point. You can try again."
        );
        assert!(state.activity[0].details[0].contains("without reporting a result"));
        state.scan(Section::Installers);
        wait_idle(&mut state);
        assert!(state.message.text().starts_with("Found"));
    }

    struct PanicsOnSecondChange(Arc<fake_brew::FakeBrew>);

    impl BrewRunner for PanicsOnSecondChange {
        fn run(&self, args: &[String]) -> dasypus::homebrew::CommandOutput {
            let change = matches!(args[0].as_str(), "uninstall" | "untap");
            if change && !self.0.changes().is_empty() {
                panic!("{}", test_panic::MARKER);
            }
            self.0.run(args)
        }
    }

    #[test]
    fn a_mutating_job_that_panics_part_way_says_so_and_refreshes_the_list() {
        test_panic::quiet();
        let mut state = State::new(fixture_home(), None);
        let brew = Arc::new(fake_brew::FakeBrew::default());
        state.inject_homebrew(
            Arc::new(PanicsOnSecondChange(brew.clone())),
            fake_brew::scan(),
        );
        state.section = Section::Homebrew;
        state.toggle(index_of(&state, "ghidra"));
        state.toggle(index_of(&state, "exoscale/tap"));
        state.review();
        state.accept_confirmation();
        wait_idle(&mut state);
        assert_eq!(brew.changes().len(), 1, "the first item ran");
        assert_internal_error(
            &state,
            "Dasypus hit an internal error while uninstalling with Homebrew. Some items may already have moved or been removed. Nothing else was changed after that point. You can try again. List refreshed.",
        );
        assert!(
            state.is_loaded(Section::Homebrew),
            "the list was scanned again"
        );
        assert!(state.confirmation.is_none());
        state.scan(Section::Installers);
        assert!(state.busy.is_some(), "another job starts");
        wait_idle(&mut state);
    }

    struct NoBrew;

    impl BrewRunner for NoBrew {
        fn run(&self, _args: &[String]) -> dasypus::homebrew::CommandOutput {
            dasypus::homebrew::CommandOutput {
                stderr: "brew did not start: No such file or directory (os error 2)".to_string(),
                ..Default::default()
            }
        }
    }

    #[test]
    fn a_homebrew_scan_when_brew_cannot_start_is_an_error() {
        let mut state = State::new(fixture_home(), None);
        state.inject_homebrew(Arc::new(NoBrew), fake_brew::scan());
        state.section = Section::Homebrew;
        state.scan(Section::Homebrew);
        wait_idle(&mut state);
        assert!(state.homebrew.is_empty());
        assert!(state.message.is_error(), "{}", state.message.text());
        assert!(state.scan_errors[Section::Homebrew.index()]
            .iter()
            .all(|line| line.contains("brew did not start")));
    }

    #[test]
    fn a_homebrew_uninstall_when_brew_cannot_start_is_an_error() {
        let mut state = State::new(fixture_home(), None);
        state.inject_homebrew(Arc::new(NoBrew), fake_brew::scan());
        state.section = Section::Homebrew;
        state.toggle(index_of(&state, "ghidra"));
        state.review();
        state.accept_confirmation();
        wait_idle(&mut state);
        assert!(state.busy.is_none());
        assert!(state.activity[0].failed);
        let notice = state.notice.as_ref().expect("a notice names the problem");
        assert!(
            notice
                .lines
                .iter()
                .any(|line| line.contains("brew did not start")),
            "{:?}",
            notice.lines
        );
    }

    impl State {
        pub fn skip_app_scan(&mut self) {
            self.loaded[Section::Applications.index()] = true;
        }
    }

    pub fn wait_idle(state: &mut State) {
        for _ in 0..12_000 {
            state.poll_worker();
            if state.busy.is_none() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("worker did not finish");
    }

    #[test]
    fn overview_scans_caches_and_apps_together_but_not_private_folders() {
        let mut state = State::new(fixture_home(), None);
        state.update();
        assert_eq!(
            state.busy.as_ref().unwrap().label,
            "Scanning caches and apps"
        );
        wait_idle(&mut state);
        assert_eq!(state.clean_items.len(), 5);
        assert!(state.is_loaded(Section::Clean) && state.is_loaded(Section::Applications));
        state.update();
        assert!(state.busy.is_none(), "nothing else starts on its own");
        assert!(!state.is_loaded(Section::Installers));
        assert!(!state.is_loaded(Section::LargeFiles));
        assert!(!state.is_loaded(Section::Duplicates));
        assert!(!state.is_loaded(Section::BuildFolders));
        assert!(!state.is_loaded(Section::Disk));
        assert!(state.status.is_some());
        for section in [
            Section::Installers,
            Section::LargeFiles,
            Section::Duplicates,
            Section::BuildFolders,
        ] {
            state.select_section(section);
            state.update();
            assert!(
                state.busy.is_none(),
                "{section:?} waits for an explicit scan"
            );
        }
        state.scan(Section::Installers);
        wait_idle(&mut state);
        assert_eq!(state.installer_items.len(), 4);
        state.scan(Section::BuildFolders);
        wait_idle(&mut state);
        assert_eq!(state.build_items.len(), 2);
    }

    #[test]
    fn stopping_a_rescan_discards_the_previous_selection() {
        let mut state = State::new(fixture_home(), None);
        state.select_section(Section::Clean);
        state.scan(Section::Clean);
        wait_idle(&mut state);
        state.toggle(0);
        assert_eq!(state.selected_total(Section::Clean).0, 1);
        state.scan(Section::Clean);
        state.cancel_scan();
        state.update();
        assert!(state.is_stopped(Section::Clean));
        assert_eq!(state.focus_index(), None);
        assert_eq!(state.selected_total(Section::Clean), (0, 0));
        state.review();
        assert!(state.confirmation.is_none());
    }

    #[test]
    fn a_stopped_scan_stays_stopped_until_the_person_scans_again() {
        let mut state = State::new(fixture_home(), None);
        state.update();
        let control = Arc::clone(&state.control);
        state.cancel_scan();
        assert!(control.is_stopped(), "the walk is told to stop");
        assert!(!state.is_loaded(Section::Clean));
        assert!(!state.is_loaded(Section::Applications));
        assert!(state.is_stopped(Section::Clean));
        state.update();
        assert!(state.busy.is_none(), "the overview does not restart it");
        state.scan(Section::Clean);
        assert!(!state.is_stopped(Section::Clean));
        wait_idle(&mut state);
        assert!(state.is_loaded(Section::Clean));
    }

    #[test]
    fn cpu_check_waits_for_twenty_seconds_then_names_busy_processes() {
        let mut state = State::new(fixture_home(), None);
        assert_eq!(state.cpu_check(), None, "no samples yet");
        let now = Instant::now();
        let sample = |ago: u64, busy_ms: u64| CpuSample {
            at: now - Duration::from_secs(ago),
            processes: [
                (7, ("Indexer".to_string(), Duration::from_millis(busy_ms))),
                (
                    8,
                    ("Quiet".to_string(), Duration::from_millis(busy_ms / 100)),
                ),
            ]
            .into_iter()
            .collect(),
        };
        state.cpu_samples = [sample(10, 0), sample(0, 10_000)].into_iter().collect();
        assert_eq!(state.cpu_check(), None, "10 s is not enough");
        state.cpu_samples = [sample(30, 0), sample(0, 27_000)].into_iter().collect();
        let (busy, window) = state.cpu_check().unwrap();
        assert_eq!(window, Duration::from_secs(30));
        assert_eq!(busy.len(), 1);
        assert_eq!(busy[0].name, "Indexer");
        assert!((busy[0].percent - 90.0).abs() < 0.01);
    }

    #[test]
    fn progress_resets_per_scan_and_never_moves_backward() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Activity;
        state.progress.fraction = Some(0.9);
        state.scan(Section::Installers);
        assert_eq!(
            state.progress,
            ScanProgress::default(),
            "a new scan starts at zero"
        );
        assert!(state.is_scanning(Section::Installers));
        assert!(!state.is_scanning(Section::Clean));
        let mut seen = Vec::new();
        while state.busy.is_some() {
            state.update();
            seen.extend(state.progress.fraction);
            std::thread::sleep(Duration::from_millis(1));
        }
        assert!(seen.windows(2).all(|pair| pair[0] <= pair[1]), "{seen:?}");
        assert!(seen.iter().all(|fraction| (0.0..=1.0).contains(fraction)));
        assert!(!state.is_scanning(Section::Installers));
    }

    #[test]
    fn operation_keeps_summary_rescans_origin_and_logs_activity() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Activity;
        state.inject_operation(
            Section::Installers,
            OperationResult {
                moved: 2,
                bytes: 2_000,
                ..OperationResult::default()
            },
        );
        assert!(state.busy.is_some(), "installer rescan started");
        wait_idle(&mut state);
        assert_eq!(state.installer_items.len(), 4);
        assert_eq!(
            state.message.text(),
            "Moved 2 items (2.00 KB) to Trash. List refreshed."
        );
        assert_eq!(state.activity.len(), 1);
        assert!(state.notice.is_none());
    }

    #[test]
    fn failures_open_a_notice_and_mark_the_activity_entry() {
        let mut state = State::new(fixture_home(), None);
        state.inject_operation(
            Section::Clean,
            OperationResult {
                failures: vec!["/x: denied".to_string()],
                ..OperationResult::default()
            },
        );
        assert!(state.notice.is_some());
        assert!(state.activity[0].failed);
        assert!(state.message.text().contains("1 failed"));
    }

    #[test]
    fn activity_lists_what_moved_and_not_what_was_only_reviewed() {
        use dasypus::model::CleanCategory;
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        state.section = Section::Installers;
        let gone = home.join("Downloads/gone.dmg");
        let mut item = CleanItem::unselected(gone.clone(), CleanCategory::Installer, "gone".into());
        item.selected = true;
        state.installer_items = vec![item];
        state.review();
        assert_eq!(
            state.confirmation.as_ref().unwrap().moves[0].0,
            "~/Downloads/gone.dmg"
        );
        state.accept_confirmation();
        wait_idle(&mut state);
        assert_eq!(
            state.activity[0].details,
            [format!(
                "Failed: {}: path changed or failed protection",
                gone.display()
            )]
        );

        state.inject_operation(
            Section::Disk,
            OperationResult {
                moved: 1,
                moved_paths: vec![home.join("Downloads/moved.dmg")],
                ..OperationResult::default()
            },
        );
        assert_eq!(state.activity[0].details, ["~/Downloads/moved.dmg"]);
    }

    #[test]
    fn a_scan_asked_for_while_another_runs_starts_when_that_one_ends() {
        let mut state = State::new(fixture_home(), None);
        state.update();
        assert!(state.is_scanning(Section::Clean), "the launch scan runs");
        state.section = Section::Installers;
        state.scan(Section::Installers);
        assert!(state.is_waiting(Section::Installers));
        assert!(!state.is_loaded(Section::Installers));

        wait_idle(&mut state);
        state.update();
        assert!(state.is_scanning(Section::Installers));
        assert!(!state.is_waiting(Section::Installers));
        wait_idle(&mut state);
        assert_eq!(state.installer_items.len(), 4);
        state.update();
        assert!(state.can_start(), "it runs once");
    }

    #[test]
    fn stopping_a_scan_also_drops_the_one_that_waits() {
        let mut state = State::new(fixture_home(), None);
        state.update();
        state.section = Section::Installers;
        state.scan(Section::Installers);
        state.cancel_scan();
        state.update();
        assert!(!state.is_waiting(Section::Installers));
        assert!(state.can_start(), "nothing reads Downloads after Stop");
    }

    #[test]
    fn a_list_that_the_running_job_reads_again_is_scanned_once() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Installers;
        let mut reply = state.begin_job(
            "Moving items to Trash".to_string(),
            true,
            vec![Section::Installers],
        );
        state.scan(Section::Installers);
        let moved = OperationResult {
            moved: 2,
            bytes: 2_000,
            ..OperationResult::default()
        };
        reply.send(Ok(WorkerMessage::Operation(
            Section::Installers,
            moved,
            None,
        )));
        wait_idle(&mut state);
        state.update();
        assert!(state.can_start());
        assert_eq!(
            state.message.text(),
            "Moved 2 items (2.00 KB) to Trash. List refreshed."
        );
    }

    #[test]
    fn a_page_without_a_scan_does_not_replace_the_one_that_waits() {
        let mut state = State::new(fixture_home(), None);
        state.update();
        state.scan(Section::Installers);
        for page in [Section::Activity, Section::Homebrew] {
            state.scan(page);
            assert!(state.is_waiting(Section::Installers), "{page:?}");
        }
    }

    #[test]
    fn the_window_does_not_wait_for_the_process_list() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Status;
        state.update();
        assert!(state.status.is_some());
        assert!(state.cpu_samples.is_empty());

        let deadline = Instant::now() + Duration::from_secs(20);
        while state.cpu_samples.is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
            state.update();
        }
        assert!(!state.cpu_samples[0].processes.is_empty());
    }

    #[test]
    fn asking_again_for_the_scan_that_runs_does_not_repeat_it() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Installers;
        state.scan(Section::Installers);
        state.scan(Section::Installers);
        wait_idle(&mut state);
        state.update();
        assert!(state.can_start());

        state.section = Section::Overview;
        state.scan(Section::Overview);
        state.scan(Section::Overview);
        wait_idle(&mut state);
        state.update();
        assert!(state.can_start());
    }

    #[test]
    fn no_second_job_starts_while_one_runs_and_trash_cannot_be_cancelled() {
        let mut state = State::new(fixture_home(), None);
        state.busy = Some(Busy {
            label: "Moving".to_string(),
            mutating: true,
            sections: Vec::new(),
        });
        let generation = state.generation;
        state.scan(Section::Clean);
        state.open_folder(fixture_home());
        state.cancel_scan();
        assert_eq!(state.generation, generation);
        assert!(!state.can_quit());

        state.busy = Some(Busy {
            label: "Scanning".to_string(),
            mutating: false,
            sections: vec![Section::Clean],
        });
        state.cancel_scan();
        assert!(state.busy.is_none());
        assert!(state.generation > generation);
        assert!(state.can_quit());
    }

    #[test]
    fn cancelled_folder_scan_clears_the_previous_listing() {
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        state.open_folder(home.clone());
        wait_idle(&mut state);
        assert!(!state.disk_items.is_empty());
        state.open_folder(home.join("Library"));
        state.cancel_scan();
        assert!(state.disk_items.is_empty());
        assert!(!state.is_loaded(Section::Disk));
        assert_eq!(state.disk_root, home.join("Library"));
    }

    #[test]
    fn disk_map_reuses_measured_folders_until_something_moves() {
        let home = fixture_home();
        let library = home.join("Library");
        let mut state = State::new(home.clone(), None);
        state.open_folder(home.clone());
        wait_idle(&mut state);
        let measured = Arc::as_ptr(state.disk_tree.as_ref().unwrap());
        state.open_folder(library.clone());
        wait_idle(&mut state);
        assert_eq!(
            Arc::as_ptr(state.disk_tree.as_ref().unwrap()),
            measured,
            "a folder inside the measured one opens without a new walk"
        );
        assert_eq!(state.disk_items.len(), 5);

        state.inject_operation(
            Section::Installers,
            OperationResult {
                moved: 1,
                moved_paths: vec![library.join("Caches/com.example.gone")],
                ..OperationResult::default()
            },
        );
        assert!(
            state.disk_tree.is_none(),
            "a move from another view makes the measured sizes stale"
        );
        wait_idle(&mut state);
        state.open_folder(home.clone());
        wait_idle(&mut state);
        assert!(state.disk_tree.is_some());

        state.scan(Section::Disk);
        assert!(state.disk_tree.is_none(), "Measure again forgets sizes");
        wait_idle(&mut state);
    }

    #[test]
    fn a_disk_map_move_drops_the_item_without_measuring_again() {
        let home =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/state-disk-home");
        std::fs::create_dir_all(home.join("Library/Caches/com.example")).unwrap();
        std::fs::create_dir_all(home.join("Library/Logs")).unwrap();
        std::fs::write(
            home.join("Library/Caches/com.example/data.bin"),
            vec![1_u8; 2_000_000],
        )
        .unwrap();
        std::fs::write(home.join("Library/Logs/app.log"), vec![2_u8; 30_000]).unwrap();
        let mut state = State::new(home.clone(), None);
        state.open_folder(home.clone());
        wait_idle(&mut state);
        state.open_folder(home.join("Library"));
        wait_idle(&mut state);
        let moved = home.join("Library/Caches");
        let moved_bytes = state
            .disk_items
            .iter()
            .find(|item| item.path == moved)
            .unwrap()
            .bytes;
        assert!(moved_bytes > 0);
        let count = state.disk_items.len();
        state.inject_operation(
            Section::Disk,
            OperationResult {
                moved: 1,
                moved_paths: vec![moved.clone()],
                ..OperationResult::default()
            },
        );
        assert!(state.busy.is_none(), "no rescan");
        assert_eq!(state.disk_items.len(), count - 1);
        assert!(!state.disk_items.iter().any(|item| item.path == moved));
        let remaining: u64 = state.disk_items.iter().map(|item| item.bytes).sum();

        let measured = Arc::as_ptr(state.disk_tree.as_ref().unwrap());
        state.open_folder(home.clone());
        wait_idle(&mut state);
        assert_eq!(Arc::as_ptr(state.disk_tree.as_ref().unwrap()), measured);
        let library = state
            .disk_items
            .iter()
            .find(|item| item.path == home.join("Library"))
            .unwrap();
        assert_eq!(
            library.bytes, remaining,
            "the folder that held the moved item shrank by its size"
        );
    }

    #[test]
    fn disk_items_tick_together_and_protected_ones_stay_clear() {
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        state.section = Section::Disk;
        state.open_folder(home.clone());
        wait_idle(&mut state);
        let index = |state: &State, name: &str| {
            state
                .disk_items
                .iter()
                .position(|item| item.name == name)
                .unwrap()
        };
        let (cache, npm, library) = (
            index(&state, ".cache"),
            index(&state, ".npm"),
            index(&state, "Library"),
        );
        assert!(state.disk_items[library].protected);
        state.toggle(library);
        assert!(!state.is_selected(library));
        state.toggle(cache);
        state.toggle(npm);
        let (count, bytes) = state.selected_total(Section::Disk);
        assert_eq!(count, 2);
        assert_eq!(
            bytes,
            state.disk_items[cache].bytes + state.disk_items[npm].bytes
        );

        state.review();
        let confirmation = state.confirmation.clone().unwrap();
        assert_eq!(confirmation.title, "Move 2 items to Trash?");
        assert_eq!(confirmation.moves.len(), 2);
        assert!(
            matches!(&confirmation.action, PendingAction::Disk(items, root)
                if items.len() == 2 && root == &home)
        );
        state.cancel_confirmation();
        assert!(home.join(".cache").exists() && home.join(".npm").exists());

        state.set_focus(npm);
        state.review_focused_disk_item();
        let confirmation = state.confirmation.clone().unwrap();
        assert_eq!(confirmation.title, "Move .npm to Trash?");
        assert_eq!(confirmation.moves.len(), 1);
        state.cancel_confirmation();
    }

    #[test]
    fn typed_folder_accepts_tilde_and_rejects_missing_paths() {
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        state.path_draft = "~/Library".to_string();
        state.open_typed_folder();
        assert_eq!(state.disk_root, home.join("Library"));
        wait_idle(&mut state);
        assert_eq!(state.disk_items.len(), 5);
        state.path_draft = "relative/path".to_string();
        state.open_typed_folder();
        assert!(state.busy.is_none());
        assert!(state.message.text().contains("is not a folder"));
    }

    #[test]
    fn protected_disk_items_are_refused_before_the_dialog() {
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        state.section = Section::Disk;
        state.disk_items = vec![DiskItem {
            name: "Library".to_string(),
            path: home.join("Library"),
            bytes: 1,
            is_directory: true,
            complete: true,
            identity: None,
            modified: None,
            selected: true,
            protected: true,
            nested: Vec::new(),
        }];
        state.set_focus(0);
        state.review();
        assert!(state.confirmation.is_none());
        assert!(state.message.text().contains("protected"));
        state.set_message(MessageKind::Info, "");
        state.review_focused_disk_item();
        assert!(state.confirmation.is_none());
        assert!(state.message.text().contains("protected"));
    }

    #[test]
    fn leftover_review_warns_about_running_and_system_items_only_when_selected() {
        use dasypus::model::{CleanCategory, CleanItem};
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        state.section = Section::Leftovers;
        let item = |path: PathBuf, category, selected| CleanItem {
            id: path.to_string_lossy().into_owned(),
            category,
            name: "item".to_string(),
            path,
            bytes: 1,
            selected,
            complete: true,
            items: None,
            identity: None,
            modified: None,
            note: None,
        };
        state.leftover_items = vec![
            item(
                home.join("Library/Application Support/com.gone.data"),
                CleanCategory::Leftover,
                true,
            ),
            item(
                PathBuf::from("/Library/LaunchDaemons/com.gone.helper.plist"),
                CleanCategory::Leftover,
                false,
            ),
        ];
        state.review();
        let notes = &state.confirmation.take().expect("dialog").notes;
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("guessed"));

        state.leftover_items[1].selected = true;
        state.review();
        let notes = &state.confirmation.take().expect("dialog").notes;
        assert_eq!(notes.len(), 3, "{notes:?}");
        assert!(notes[1].contains("restart"));
        assert!(notes[2].contains("administrator password"));
    }

    #[test]
    fn uninstall_review_lists_the_same_paths_the_operation_moves() {
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        state.section = Section::Applications;
        state.app_items = vec![AppItem {
            name: "Example".to_string(),
            bundle_id: Some("com.example.alpha".to_string()),
            version: Some("1.0".to_string()),
            path: home.join("Applications/Example.app"),
            bytes: 100,
            selected: true,
            related: vec![RelatedPath {
                path: home.join("Library/Caches/com.example.alpha"),
                bytes: 10,
                identity: None,
            }],
            data: vec![RelatedPath {
                path: home.join("Library/Preferences/com.example.alpha.plist"),
                bytes: 4,
                identity: None,
            }],
            ..AppItem::default()
        }];
        state.review();
        let paths = |state: &State| -> Vec<String> {
            state
                .confirmation
                .as_ref()
                .unwrap()
                .moves
                .iter()
                .map(|(path, _)| path.clone())
                .collect()
        };
        assert_eq!(paths(&state).len(), 2);
        assert!(paths(&state)[1].ends_with("Library/Caches/com.example.alpha"));
        assert_eq!(
            state.confirmation.as_ref().unwrap().title,
            "Uninstall 1 app?"
        );
        state.cancel_confirmation();

        state.toggle_app_data(0);
        state.review();
        assert_eq!(paths(&state).len(), 3);
        assert!(paths(&state)[2].ends_with("Preferences/com.example.alpha.plist"));
        state.cancel_confirmation();
        let mut second = state.app_items[0].clone();
        second.path = home.join("Applications/Second.app");
        state.app_items.push(second);
        state.review();
        assert_eq!(paths(&state).len(), 4);
        let review = state.confirmation.as_ref().unwrap();
        assert_eq!(review.moves.iter().map(|(_, size)| size).sum::<u64>(), 214);
        state.cancel_confirmation();
        assert!(state.confirmation.is_none());
        assert!(state.busy.is_none());
    }

    #[test]
    fn bulk_selection_skips_cache_folders_with_incomplete_measurements() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Clean;
        state.scan(Section::Clean);
        wait_idle(&mut state);
        let index = state
            .clean_items
            .iter()
            .position(|item| item.name == "example")
            .unwrap();
        assert_eq!(state.bulk_indices(&[index]), [index]);
        state.clean_items[index].complete = false;
        state.toggle_all(&[index]);
        assert!(!state.is_selected(index));
        state.toggle(index);
        assert!(state.is_selected(index));
        assert!(state.clean_items[index]
            .removal_warning()
            .unwrap()
            .contains("couldn't measure"));
    }

    #[test]
    fn toggle_all_respects_the_visible_subset() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Clean;
        state.scan(Section::Clean);
        wait_idle(&mut state);
        state.toggle_all(&[0, 1]);
        assert_eq!(state.selected_total(Section::Clean).0, 2);
        state.toggle_all(&[0, 1]);
        assert_eq!(state.selected_total(Section::Clean).0, 0);
        state.toggle(3);
        assert_eq!(state.selected_total(Section::Clean).0, 1);
    }

    #[test]
    fn system_view_reads_trash_and_snapshots_in_the_background() {
        let mut state = State::new(fixture_home(), None);
        state.select_section(Section::Status);
        state.update();
        assert_eq!(
            state.busy.as_ref().unwrap().label,
            "Reading Trash and snapshots"
        );
        wait_idle(&mut state);
        let extras = state.extras.expect("extras");
        assert_eq!(extras.trash, None, "the fixture has no readable Trash");
    }

    #[test]
    fn a_move_drops_rows_at_or_under_the_moved_paths_from_every_list() {
        use dasypus::model::CleanCategory;
        let home = fixture_home();
        let mut state = State::new(home.clone(), None);
        let folder = home.join("Downloads/sub");
        let row =
            |path: PathBuf| CleanItem::unselected(path, CleanCategory::LargeFile, "row".into());
        state.large_items = vec![
            row(folder.join("big.iso")),
            row(home.join("Downloads/subway.iso")),
        ];
        state.installer_items = vec![row(folder.clone())];
        state.focus[Section::LargeFiles.index()] = Some(1);
        state.inject_operation(
            Section::Disk,
            OperationResult {
                moved: 1,
                moved_paths: vec![folder],
                ..OperationResult::default()
            },
        );
        assert_eq!(state.large_items.len(), 1);
        assert_eq!(state.large_items[0].path, home.join("Downloads/subway.iso"));
        assert!(state.installer_items.is_empty());
        assert_eq!(state.focus[Section::LargeFiles.index()], None);
    }

    #[test]
    fn a_move_forgets_the_trash_size_and_reads_it_again() {
        let mut state = State::new(fixture_home(), None);
        state.select_section(Section::Status);
        state.update();
        wait_idle(&mut state);
        state.extras = Some(StorageExtras {
            trash: Some(dasypus::scanner::Size {
                bytes: 5,
                complete: true,
                items: None,
            }),
            ..StorageExtras::default()
        });
        state.inject_operation(
            Section::Disk,
            OperationResult {
                moved: 1,
                moved_paths: vec![fixture_home().join("Downloads/gone.dmg")],
                ..OperationResult::default()
            },
        );
        assert_eq!(state.extras, None);
        state.update();
        assert_eq!(
            state.busy.as_ref().unwrap().label,
            "Reading Trash and snapshots"
        );
        wait_idle(&mut state);
        assert_eq!(state.extras.expect("extras").trash, None);
    }

    #[test]
    fn helpers_format_counts_paths_and_ages() {
        assert_eq!(plural(1, "item", "items"), "1 item");
        assert_eq!(plural(3, "item", "items"), "3 items");
        let home = Path::new("/Users/test");
        assert_eq!(tilde_path(home, home), "~");
        assert_eq!(tilde_path(Path::new("/System"), home), "/System");
        let now = SystemTime::now();
        assert_eq!(age(Some(now)), "Today");
        assert_eq!(
            age(Some(now - Duration::from_secs(3 * 86_400))),
            "3 days ago"
        );
        assert_eq!(
            age(Some(now - Duration::from_secs(400 * 86_400))),
            "13 months ago"
        );
        assert_eq!(age(None), "Unknown");
    }

    fn homebrew_state() -> (State, Arc<fake_brew::FakeBrew>) {
        let mut state = State::new(fixture_home(), None);
        let brew = Arc::new(fake_brew::FakeBrew::default());
        state.inject_homebrew(brew.clone(), fake_brew::scan());
        state.section = Section::Homebrew;
        (state, brew)
    }

    fn index_of(state: &State, name: &str) -> usize {
        state
            .homebrew
            .iter()
            .position(|item| item.name == name)
            .unwrap()
    }

    #[test]
    fn homebrew_never_scans_by_itself_and_needs_brew() {
        let mut state = State::new(fixture_home(), None);
        assert!(state.brew.is_none(), "tests never reach the real brew");
        state.select_section(Section::Homebrew);
        state.update();
        assert!(state.busy.is_none());
        assert!(!state.is_loaded(Section::Homebrew));
        state.scan(Section::Homebrew);
        assert!(state.busy.is_none(), "no brew, no job");

        let brew = Arc::new(fake_brew::FakeBrew::default());
        state.inject_homebrew(brew.clone(), HomebrewScan::default());
        state.scan(Section::Homebrew);
        wait_idle(&mut state);
        assert_eq!(
            state
                .homebrew
                .iter()
                .map(|item| item.name.as_str())
                .collect::<Vec<_>>(),
            ["obsidian", "gnupg"],
            "a cask whose app is missing, and an installed protected formula"
        );
        assert!(brew.changes().is_empty(), "a scan runs read commands only");
        assert!(brew
            .calls()
            .contains(&vec!["cleanup".to_string(), "--dry-run".to_string()]));
    }

    #[test]
    fn protected_homebrew_rows_cannot_be_ticked() {
        let (mut state, brew) = homebrew_state();
        for name in ["gnupg", "pandoc"] {
            let index = index_of(&state, name);
            state.toggle(index);
            assert!(!state.is_selected(index), "{name}");
        }
        let all: Vec<usize> = (0..state.len(Section::Homebrew)).collect();
        assert!(!state.can_tick(index_of(&state, "gnupg")));
        assert!(!state.can_tick(index_of(&state, "pandoc")));
        assert!(state.can_tick(index_of(&state, "ghidra")));
        state.toggle_all(&all);
        assert!(!state.is_selected(index_of(&state, "gnupg")));
        assert!(state.is_selected(index_of(&state, "ghidra")));
        state.toggle_all(&all);
        assert_eq!(
            state.selected_total(Section::Homebrew).0,
            0,
            "a second toggle of all rows clears every tickable row"
        );
        state.toggle_all(&all);
        let gnupg = index_of(&state, "gnupg");
        state.homebrew[gnupg].selected = true;
        state.review();
        assert!(state.confirmation.is_none());
        assert!(
            state.message.text().contains("gnupg is protected"),
            "{}",
            state.message.text()
        );
        assert!(brew.calls().is_empty());
    }

    #[test]
    fn homebrew_review_lists_the_commands_and_cancel_runs_nothing() {
        let (mut state, brew) = homebrew_state();
        state.toggle(index_of(&state, "ghidra"));
        state.toggle(index_of(&state, "exoscale/tap"));
        state.review();
        let confirmation = state.confirmation.clone().expect("review dialog");
        assert_eq!(confirmation.title, "Uninstall 2 Homebrew items?");
        assert_eq!(confirmation.button, "Uninstall");
        assert!(
            matches!(confirmation.action, PendingAction::Homebrew(ref items) if items.len() == 2)
        );
        assert_eq!(
            confirmation.moves,
            [
                (
                    "brew uninstall --formula -- ghidra".to_string(),
                    813_072_384
                ),
                ("brew untap -- exoscale/tap".to_string(), 1_204_224),
            ]
        );
        state.cancel_confirmation();
        assert!(state.busy.is_none());
        assert!(brew.calls().is_empty());

        state.review();
        state.accept_confirmation();
        wait_idle(&mut state);
        assert_eq!(
            brew.changes(),
            [
                vec![
                    "uninstall".to_string(),
                    "--formula".to_string(),
                    "--".to_string(),
                    "ghidra".to_string()
                ],
                vec![
                    "untap".to_string(),
                    "--".to_string(),
                    "exoscale/tap".to_string()
                ],
            ]
        );
        let entry = &state.activity[0];
        assert!(!entry.failed);
        assert!(
            entry.summary.starts_with("Ran 2 brew commands"),
            "{}",
            entry.summary
        );
        assert_eq!(
            entry.details[0],
            "brew uninstall --formula -- ghidra: exit 0"
        );
        assert!(entry
            .details
            .contains(&"    ==> uninstall --formula -- ghidra".to_string()));
        assert!(
            state.is_loaded(Section::Homebrew),
            "the section scanned again"
        );
        assert!(!state.message.is_error());
        state.select_section(Section::Activity);
        assert!(
            state.message.text().ends_with("List refreshed."),
            "{}",
            state.message.text()
        );
    }

    #[test]
    fn a_failed_homebrew_scan_keeps_its_error() {
        let mut state = State::new(fixture_home(), None);
        let brew = Arc::new(fake_brew::FakeBrew {
            fail: vec!["info --json=v2 --installed".to_string()],
            ..Default::default()
        });
        state.inject_homebrew(brew.clone(), fake_brew::scan());
        state.section = Section::Homebrew;
        state.scan(Section::Homebrew);
        wait_idle(&mut state);
        assert!(state.homebrew.is_empty());
        assert_eq!(
            state.scan_errors[Section::Homebrew.index()],
            ["brew info --json=v2 --installed failed: Error: fake failure"]
        );
        assert_eq!(
            state.message.text(),
            "Found 0 items; 1 location could not be read."
        );

        let mut state = State::new(fixture_home(), None);
        let brew = Arc::new(fake_brew::FakeBrew {
            fail: vec!["leaves".to_string()],
            ..Default::default()
        });
        state.inject_homebrew(brew.clone(), fake_brew::scan());
        state.section = Section::Homebrew;
        state.toggle(index_of(&state, "ghidra"));
        state.review();
        state.accept_confirmation();
        wait_idle(&mut state);
        assert_eq!(brew.changes().len(), 1);
        assert!(
            state.message.text().starts_with("Ran 1 brew command")
                && state.message.text().ends_with("could not be read."),
            "the rescan error stays in place of List refreshed: {}",
            state.message.text()
        );
        assert_eq!(
            state.scan_errors[Section::Homebrew.index()],
            ["brew leaves failed: Error: fake failure"]
        );
    }

    #[test]
    fn a_refused_homebrew_uninstall_is_an_error_and_stays() {
        let (mut state, brew) = homebrew_state();
        state.toggle(index_of(&state, "ghidra"));
        state.review();
        let ghidra = index_of(&state, "ghidra");
        state.homebrew.remove(ghidra);
        state.accept_confirmation();
        wait_idle(&mut state);
        assert!(brew.changes().is_empty());
        assert_eq!(
            state.message.text(),
            "Ran 0 brew commands; 0 failed, 1 refused. List refreshed."
        );
        assert!(state.message.is_error());
        assert!(state.activity[0].failed);
        state.select_section(Section::Activity);
        assert_eq!(
            state.message.text(),
            "Ran 0 brew commands; 0 failed, 1 refused. List refreshed."
        );
    }

    #[test]
    fn a_homebrew_result_with_a_failure_is_an_error() {
        let mut state = State::new(fixture_home(), None);
        let brew = Arc::new(fake_brew::FakeBrew {
            fail: vec!["uninstall --formula -- ghidra".to_string()],
            ..Default::default()
        });
        state.inject_homebrew(brew.clone(), fake_brew::scan());
        state.section = Section::Homebrew;
        state.toggle(index_of(&state, "ghidra"));
        state.review();
        state.accept_confirmation();
        wait_idle(&mut state);
        assert_eq!(
            state.message.text(),
            "Ran 1 brew command; 1 failed, 0 refused. List refreshed."
        );
        assert!(state.message.is_error());
    }

    #[test]
    fn a_trash_result_stays_after_a_section_switch() {
        let mut state = State::new(fixture_home(), None);
        state.section = Section::Installers;
        state.inject_operation(
            Section::Installers,
            OperationResult {
                moved: 2,
                bytes: 2_000,
                ..OperationResult::default()
            },
        );
        wait_idle(&mut state);
        state.select_section(Section::Clean);
        assert_eq!(
            state.message.text(),
            "Moved 2 items (2.00 KB) to Trash. List refreshed."
        );
        assert!(!state.message.is_error());
    }

    #[test]
    fn failed_in_a_folder_name_is_not_an_error_but_an_unreadable_folder_is() {
        let home = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch/state-failed-name-home");
        std::fs::create_dir_all(home.join("failed-build")).unwrap();
        std::fs::write(home.join("failed-build/log.txt"), b"x").unwrap();
        let mut state = State::new(home.clone(), None);
        state.open_folder(home.join("failed-build"));
        wait_idle(&mut state);
        assert_eq!(state.message.text(), "1 item in ~/failed-build.");
        assert!(!state.message.is_error());

        state.open_folder(home.join("missing"));
        wait_idle(&mut state);
        assert!(
            state.message.text().starts_with("Cannot open ~/missing"),
            "{}",
            state.message.text()
        );
        assert!(state.message.is_error());
    }

    #[test]
    fn chat_confirmation_line_names_the_main_path_with_home_as_tilde() {
        use dasypus::terminal_chats::{ChatState, ChatTool};
        let home = PathBuf::from("/Users/me");
        let chat = Conversation {
            tool: ChatTool::ClaudeCode,
            id: "id".to_string(),
            project: "/Users/me/p".to_string(),
            title: None,
            started: None,
            changed: None,
            bytes: 1,
            complete: true,
            main: home.join(".claude/projects/-p/id.jsonl"),
            paths: Vec::new(),
            state: ChatState::Movable,
            note: None,
            selected: true,
        };
        let line = chat_confirmation_line(&chat, &home);
        assert!(line.starts_with("Claude Code · /Users/me/p · "), "{line}");
        assert!(
            line.ends_with(" · ~/.claude/projects/-p/id.jsonl"),
            "{line}"
        );
    }

    #[test]
    fn invalidate_prunes_orphan_duplicates_and_marks_stale_disk_unloaded() {
        let home = PathBuf::from("/Users/me");
        let mut state = State::new(home.clone(), None);
        state.loaded[Section::Disk.index()] = true;
        state.disk_root = home.clone();
        state.disk_items.push(DiskItem {
            name: "Downloads".to_string(),
            path: home.join("Downloads"),
            bytes: 100,
            is_directory: true,
            complete: true,
            protected: true,
            identity: None,
            modified: None,
            selected: false,
            nested: Vec::new(),
        });

        let kept = CleanItem {
            id: "grp-1".to_string(),
            category: dasypus::model::CleanCategory::KeptCopy,
            name: "a.iso".to_string(),
            path: home.join("Desktop/a.iso"),
            bytes: 50,
            selected: false,
            complete: true,
            items: None,
            identity: None,
            modified: None,
            note: None,
        };
        let copy = CleanItem {
            id: "grp-1".to_string(),
            category: dasypus::model::CleanCategory::Duplicate,
            name: "a.iso".to_string(),
            path: home.join("Downloads/a.iso"),
            bytes: 50,
            selected: false,
            complete: true,
            items: None,
            identity: None,
            modified: None,
            note: None,
        };
        state.duplicate_items = vec![kept, copy];
        state.invalidate(&[home.join("Desktop/a.iso")]);
        assert!(state.duplicate_items.is_empty());
        assert!(!state.loaded[Section::Disk.index()]);
        assert!(state.disk_items.is_empty());

        state.start_scan(Section::Homebrew);
        assert!(!state.loaded[Section::Homebrew.index()]);
    }

    fn probe_state(name: &str, mode: Option<u32>) -> State {
        use std::os::unix::fs::PermissionsExt;
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let probe = folder.join("TCC.db");
        if let Some(mode) = mode {
            std::fs::write(&probe, b"").unwrap();
            std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let mut state = State::new(fixture_home(), None);
        state.privacy_probe = probe;
        state
    }

    #[test]
    fn the_full_disk_banner_shows_at_launch_only_when_macos_refuses_the_probe() {
        let banner = |name, mode| {
            let mut state = probe_state(name, mode);
            assert!(!state.full_disk_banner);
            state.show_full_disk_banner_if_refused();
            state.full_disk_banner
        };
        assert!(banner("fda-refused", Some(0o000)));
        assert!(!banner("fda-open", Some(0o600)));
        assert!(!banner("fda-gone", None));
    }

    #[test]
    fn checking_again_keeps_the_banner_until_access_is_on() {
        use std::os::unix::fs::PermissionsExt;
        let mut state = probe_state("fda-check", Some(0o000));
        state.full_disk_banner = true;
        state.check_full_disk_access();
        assert!(state.full_disk_banner);
        assert!(
            state.message.text.contains("still off"),
            "{}",
            state.message.text
        );

        let probe = state.privacy_probe.clone();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o600)).unwrap();
        state.check_full_disk_access();
        assert!(!state.full_disk_banner);
        assert!(
            state.message.text.contains("is on"),
            "{}",
            state.message.text
        );
    }

    #[test]
    fn checking_again_without_a_probe_closes_the_banner_and_says_so() {
        let mut state = probe_state("fda-unknown", None);
        state.full_disk_banner = true;
        state.check_full_disk_access();
        assert!(!state.full_disk_banner);
        assert!(
            state.message.text.contains("could not check"),
            "{}",
            state.message.text
        );
    }
}
