use crate::ai_leftovers::{cache_in_use, names_path_inside, tool_cache};
use crate::drives::{is_bundle, stays_on_drive, Drive, DriveSearch, Keeper, Reach};
use crate::entries::{self, allocated, EntryFacts};
use crate::layout::{
    app_folders, user_applications, DATA_VOLUME, PHOTOS_LIBRARY_EXTENSION, SYSTEM_APPLICATIONS,
};
use crate::model::{
    AppItem, CleanCategory, CleanItem, DiskItem, DiskNested, ItemIdentity, RelatedPath,
};
use crate::system::{running_processes, ProcessInfo};
use objc2::runtime::AnyObject;
use objc2_foundation::{ns_string, NSDictionary, NSString};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};

/// What a scan found, and what it could not read.
#[derive(Clone, Debug)]
pub struct ScanResult<T> {
    pub items: Vec<T>,
    /// Messages about paths the scan could not read.
    pub errors: Vec<String>,
}

impl<T> Default for ScanResult<T> {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            errors: Vec::new(),
        }
    }
}

/// Space an item takes on disk: allocated blocks, each hard-linked file
/// counted once. `complete` is false when part of it could not be read or
/// the walk was stopped.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Size {
    /// Allocated space, in bytes.
    pub bytes: u64,
    /// False when part of the item could not be read or the walk was stopped.
    pub complete: bool,
    /// Files, folders and links counted by the same walk and rules as `bytes`, the item itself included. None when not counted.
    pub items: Option<u64>,
}

const TREE_FILE_BYTES: u64 = 1_000_000;
const NESTED_PER_FOLDER: usize = 24;
const NESTED_DEPTH: usize = 2;

/// Large-file search defaults: at least 1 GB on disk, unchanged for 180 days.
pub const LARGE_FILE_BYTES: u64 = 1_000_000_000;
/// Time a large file must stay unchanged before the search lists it: 180 days.
pub const LARGE_FILE_AGE: Duration = Duration::from_secs(180 * 86_400);

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub(crate) fn into_inner<T>(mutex: Mutex<T>) -> T {
    mutex
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Shared by a scan and the window: a stop flag the walk checks, and counts
/// the window turns into a progress bar.
#[derive(Debug, Default)]
pub struct Control {
    stopped: AtomicBool,
    checked: AtomicU64,
    done: AtomicUsize,
    total: AtomicUsize,
}

/// A snapshot of a scan's progress. `total` grows as each phase starts.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Progress {
    /// Top-level items fully measured or searched.
    pub done: usize,
    /// Top-level items started.
    pub total: usize,
    /// Files and folders read so far.
    pub checked: u64,
}

impl Progress {
    /// Share of the started items that are finished, when any have started.
    pub fn fraction(self) -> Option<f32> {
        (self.total > 0).then(|| (self.done as f32 / self.total as f32).min(1.0))
    }
}

impl Control {
    /// Asks the scan to stop. Walks check the flag and return early.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::Relaxed);
    }

    /// True after `stop` was called.
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    pub fn progress(&self) -> Progress {
        Progress {
            done: self.done.load(Ordering::Relaxed),
            total: self.total.load(Ordering::Relaxed),
            checked: self.checked.load(Ordering::Relaxed),
        }
    }

    pub(crate) fn started(&self, items: usize) {
        self.total.fetch_add(items, Ordering::Relaxed);
    }

    pub(crate) fn finished(&self, items: usize) {
        self.done.fetch_add(items, Ordering::Relaxed);
    }
}

pub(crate) struct Entry<'a> {
    pub(crate) directory: &'a Path,
    pub(crate) name: &'a OsStr,
    pub(crate) facts: EntryFacts,
}

impl Entry<'_> {
    pub(crate) fn path(&self) -> PathBuf {
        self.directory.join(self.name)
    }
}

pub(crate) struct Visit {
    pub(crate) bytes: u64,
    pub(crate) items: u64,
    pub(crate) descend: bool,
    pub(crate) complete: bool,
}

pub(crate) struct Node {
    path: PathBuf,
    parent: Option<usize>,
    root: usize,
    bytes: u64,
    items: u64,
    pub(crate) complete: bool,
}

struct Queue {
    jobs: Vec<usize>,
    nodes: Vec<Node>,
    active: usize,
    pending: Vec<usize>,
}

pub(crate) fn walk(
    starts: Vec<(usize, PathBuf)>,
    control: &Control,
    errors: Option<&mut Vec<String>>,
    visit: &(dyn Fn(usize, usize, &Entry) -> Visit + Sync),
) -> Vec<Node> {
    let mut pending = vec![0; starts.iter().map(|(root, _)| root + 1).max().unwrap_or(0)];
    for (root, _) in &starts {
        pending[*root] += 1;
    }
    let nodes: Vec<Node> = starts
        .into_iter()
        .map(|(root, path)| Node {
            path,
            parent: None,
            root,
            bytes: 0,
            items: 0,
            complete: true,
        })
        .collect();
    let queue = Mutex::new(Queue {
        jobs: (0..nodes.len()).rev().collect(),
        nodes,
        active: 0,
        pending,
    });
    let ready = Condvar::new();
    let threads = std::thread::available_parallelism()
        .map_or(4, |count| count.get())
        .min(16);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| worker(&queue, &ready, control, visit));
        }
    });
    let mut nodes = into_inner(queue).nodes;
    if control.is_stopped() {
        for node in &mut nodes {
            node.complete = false;
        }
    } else if let Some(errors) = errors {
        errors.extend(
            nodes
                .iter()
                .filter(|node| !node.complete)
                .map(|node| format!("{}: cannot be read in full", node.path.display())),
        );
    }
    aggregate(&mut nodes);
    nodes
}

fn worker(
    queue: &Mutex<Queue>,
    ready: &Condvar,
    control: &Control,
    visit: &(dyn Fn(usize, usize, &Entry) -> Visit + Sync),
) {
    let mut buffer = vec![0; entries::BUFFER_BYTES];
    loop {
        let (id, root, directory) = {
            let mut state = lock(queue);
            loop {
                if control.is_stopped() {
                    state.jobs.clear();
                }
                if let Some(id) = state.jobs.pop() {
                    state.active += 1;
                    let node = &state.nodes[id];
                    break (id, node.root, node.path.clone());
                }
                if state.active == 0 {
                    ready.notify_all();
                    return;
                }
                state = ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let mut bytes = 0_u64;
        let mut items = 0_u64;
        let mut entries = 0_u64;
        let mut complete = true;
        let mut children = Vec::new();
        let listed = entries::read_directory(&directory, &mut buffer, |name, facts| {
            if control.is_stopped() {
                complete = false;
                return false;
            }
            let Some(facts) = facts else {
                complete = false;
                return true;
            };
            entries += 1;
            let entry = Entry {
                directory: &directory,
                name,
                facts,
            };
            let seen = visit(root, id, &entry);
            items += seen.items;
            complete &= seen.complete;
            if seen.descend {
                children.push((entry.path(), seen.bytes));
            } else {
                bytes = bytes.saturating_add(seen.bytes);
            }
            true
        });
        complete &= listed.is_ok();
        control.checked.fetch_add(entries, Ordering::Relaxed);
        let mut state = lock(queue);
        let node = &mut state.nodes[id];
        node.bytes = node.bytes.saturating_add(bytes);
        node.items = items;
        node.complete = complete;
        state.pending[root] = state.pending[root] + children.len() - 1;
        if state.pending[root] == 0 {
            control.finished(1);
        }
        for (path, child_bytes) in children {
            let child = state.nodes.len();
            state.nodes.push(Node {
                path,
                parent: Some(id),
                root,
                bytes: child_bytes,
                items: 0,
                complete: true,
            });
            state.jobs.push(child);
        }
        state.active -= 1;
        ready.notify_all();
    }
}

fn aggregate(nodes: &mut [Node]) {
    for index in (0..nodes.len()).rev() {
        if let Some(parent) = nodes[index].parent {
            let (bytes, items, complete) = {
                let node = &nodes[index];
                (node.bytes, node.items, node.complete)
            };
            let parent = &mut nodes[parent];
            parent.bytes = parent.bytes.saturating_add(bytes);
            parent.items += items;
            parent.complete &= complete;
        }
    }
}

fn is_repeat_link(
    links: &Mutex<HashSet<(usize, u64, u64)>>,
    root: usize,
    facts: &EntryFacts,
) -> bool {
    !facts.is_dir && facts.links > 1 && !lock(links).insert((root, facts.device, facts.inode))
}

/// Measures every path at once on all cores and returns the sizes in input
/// order. Symlinks count as themselves, other volumes are not entered, and a
/// file with several hard links counts once per measured path.
pub fn measure_all(paths: &[PathBuf], control: &Control) -> Vec<Size> {
    control.started(paths.len());
    let mut sizes = vec![Size::default(); paths.len()];
    let mut devices = vec![0_u64; paths.len()];
    let mut starts = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        let Ok(metadata) = fs::symlink_metadata(path) else {
            control.finished(1);
            continue;
        };
        sizes[index] = Size {
            bytes: allocated(&metadata),
            complete: true,
            items: Some(1),
        };
        if metadata.is_dir() {
            devices[index] = metadata.dev();
            starts.push((index, path.clone()));
        } else {
            control.finished(1);
        }
    }
    let links = Mutex::new(HashSet::new());
    let visit = |root: usize, _: usize, entry: &Entry| {
        let facts = entry.facts;
        if is_repeat_link(&links, root, &facts) {
            return Visit {
                bytes: 0,
                items: 0,
                descend: false,
                complete: true,
            };
        }
        let same_volume = facts.device == devices[root];
        Visit {
            bytes: facts.allocated,
            items: 1,
            descend: facts.is_dir && same_volume,
            complete: !facts.is_dir || same_volume,
        }
    };
    let nodes = walk(starts, control, None, &visit);
    for node in nodes.iter().filter(|node| node.parent.is_none()) {
        let size = &mut sizes[node.root];
        size.bytes = size.bytes.saturating_add(node.bytes);
        size.items = size.items.map(|items| items + node.items);
        size.complete = node.complete;
    }
    if control.is_stopped() {
        for size in &mut sizes {
            size.complete = false;
        }
    }
    sizes
}

#[derive(Debug)]
struct TreeNode {
    name: OsString,
    parent: usize,
    bytes: u64,
    complete: bool,
    is_directory: bool,
    holds_kept: bool,
    children: Vec<usize>,
}

/// Every folder below one measured folder with its size on disk, plus the
/// large files. The disk map opens any folder inside it without walking the
/// disk again.
#[derive(Debug)]
pub struct DiskTree {
    root: PathBuf,
    nodes: Vec<TreeNode>,
}

/// ADR-0002: What a disk map walk enters
fn startup_volumes() -> Option<[u64; 2]> {
    let device = |path: &str| fs::metadata(path).ok().map(|metadata| metadata.dev());
    Some([device("/")?, device(DATA_VOLUME)?])
}

pub(crate) fn is_startup_device(device: u64) -> bool {
    startup_volumes().is_some_and(|volumes| volumes.contains(&device))
}

/// ADR-0002: What a disk map walk enters
fn is_volumes_folder(directory: &Path, name: &OsStr) -> bool {
    directory == Path::new("/System") && name == "Volumes"
}

/// Measures every folder below `root` on all cores, without entering other
/// disks mounted inside it. Fails only when `root` itself cannot be read. A
/// stopped `control` leaves the unfinished folders marked incomplete.
pub fn measure_tree(root: &Path, control: &Control) -> std::io::Result<DiskTree> {
    let disk = fs::metadata(root)?.dev();
    let startup = startup_volumes().filter(|volumes| volumes.contains(&disk));
    let on_this_disk =
        |device: u64| device == disk || startup.is_some_and(|volumes| volumes.contains(&device));
    let mut starts = Vec::new();
    let mut own = Vec::new();
    for entry in fs::read_dir(root)?.flatten() {
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        if metadata.is_dir()
            && on_this_disk(metadata.dev())
            && !is_volumes_folder(root, &entry.file_name())
        {
            starts.push((starts.len(), entry.path()));
            own.push(allocated(&metadata));
        }
    }
    control.started(starts.len());
    let links = Mutex::new(HashSet::new());
    let files = Mutex::new(Vec::new());
    let keeper = Keeper::of_drive_holding(root);
    let kept = Mutex::new(Vec::new());
    let visit = |root: usize, folder: usize, entry: &Entry| {
        let facts = entry.facts;
        if is_repeat_link(&links, root, &facts) {
            return Visit {
                bytes: 0,
                items: 0,
                descend: false,
                complete: true,
            };
        }
        if facts.is_file && facts.allocated >= TREE_FILE_BYTES {
            lock(&files).push((folder, entry.name.to_os_string(), facts.allocated));
        }
        let stays = |keeper: &Keeper| facts.device != disk || keeper.seals(&entry.path());
        if facts.is_dir && keeper.as_ref().is_some_and(stays) {
            lock(&kept).push(folder + 1);
        }
        let enters = facts.is_dir
            && on_this_disk(facts.device)
            && !is_volumes_folder(entry.directory, entry.name);
        Visit {
            bytes: facts.allocated,
            items: 1,
            descend: enters,
            complete: !facts.is_dir || enters,
        }
    };
    let walked = walk(starts, control, None, &visit);
    let files = into_inner(files);
    let mut nodes = Vec::with_capacity(1 + walked.len() + files.len());
    nodes.push(TreeNode {
        name: OsString::new(),
        parent: 0,
        bytes: 0,
        complete: true,
        is_directory: true,
        holds_kept: false,
        children: Vec::new(),
    });
    for node in walked {
        nodes.push(TreeNode {
            name: node.path.file_name().unwrap_or_default().to_os_string(),
            parent: node.parent.map_or(0, |parent| parent + 1),
            bytes: match node.parent {
                None => node.bytes.saturating_add(own[node.root]),
                Some(_) => node.bytes,
            },
            complete: node.complete,
            is_directory: true,
            holds_kept: false,
            children: Vec::new(),
        });
    }
    for mut node in into_inner(kept) {
        while node != 0 && !nodes[node].holds_kept && !is_bundle(Path::new(&nodes[node].name)) {
            nodes[node].holds_kept = true;
            node = nodes[node].parent;
        }
    }
    for (folder, name, bytes) in files {
        nodes.push(TreeNode {
            name,
            parent: folder + 1,
            bytes,
            complete: true,
            is_directory: false,
            holds_kept: false,
            children: Vec::new(),
        });
    }
    for index in 1..nodes.len() {
        let parent = nodes[index].parent;
        nodes[parent].children.push(index);
    }
    for index in 0..nodes.len() {
        let mut children = std::mem::take(&mut nodes[index].children);
        children.sort_by_key(|&child| std::cmp::Reverse(nodes[child].bytes));
        nodes[index].children = children;
    }
    nodes[0].bytes = nodes[0].children.iter().fold(0, |total: u64, &child| {
        total.saturating_add(nodes[child].bytes)
    });
    Ok(DiskTree {
        root: root.to_path_buf(),
        nodes,
    })
}

impl DiskTree {
    fn find(&self, path: &Path) -> Option<usize> {
        let mut node = 0;
        for component in path.strip_prefix(&self.root).ok()?.components() {
            node = *self.nodes[node]
                .children
                .iter()
                .find(|&&child| self.nodes[child].name == component.as_os_str())?;
        }
        Some(node)
    }

    /// True when `folder` was measured, so `list` knows its folders' sizes.
    pub fn covers(&self, folder: &Path) -> bool {
        self.find(folder)
            .is_some_and(|node| self.nodes[node].is_directory)
    }

    /// Lists `folder` with each item's size, largest first. Files are read
    /// fresh; folder sizes come from the tree. Unreadable entries are
    /// skipped and reported in `errors`; only an unreadable `folder` fails.
    pub fn list(&self, folder: &Path, home: &Path) -> std::io::Result<ScanResult<DiskItem>> {
        let known: HashMap<&OsStr, usize> = self.find(folder).map_or_else(HashMap::new, |node| {
            self.nodes[node]
                .children
                .iter()
                .map(|&child| (self.nodes[child].name.as_os_str(), child))
                .collect()
        });
        let is_locked = Drive::holding(folder).is_some_and(|drive| drive.lock.is_some());
        let mut result = ScanResult::default();
        for entry in fs::read_dir(folder)? {
            let found = entry.and_then(|entry| Ok((entry.metadata()?, entry)));
            let (metadata, entry) = match found {
                Ok(found) => found,
                Err(error) => {
                    result.errors.push(format!("{}: {error}", folder.display()));
                    continue;
                }
            };
            let path = entry.path();
            let name = entry.file_name();
            let measured = known
                .get(name.as_os_str())
                .copied()
                .filter(|&node| metadata.is_dir() && self.nodes[node].is_directory);
            let (size, nested) = match measured {
                Some(node) => (
                    Size {
                        bytes: self.nodes[node].bytes,
                        complete: self.nodes[node].complete,
                        items: None,
                    },
                    self.nested(node, &path, NESTED_DEPTH),
                ),
                None => (
                    Size {
                        bytes: allocated(&metadata),
                        complete: !metadata.is_dir(),
                        items: None,
                    },
                    Vec::new(),
                ),
            };
            result.items.push(DiskItem {
                name: name.to_string_lossy().into_owned(),
                identity: item_identity(&path),
                protected: is_locked
                    || measured.is_some_and(|node| self.nodes[node].holds_kept)
                    || is_protected_disk_path(&path, home),
                path,
                bytes: size.bytes,
                is_directory: metadata.is_dir(),
                complete: size.complete,
                modified: metadata.modified().ok(),
                selected: false,
                nested,
            });
        }
        result
            .items
            .sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
        Ok(result)
    }

    fn nested(&self, node: usize, path: &Path, depth: usize) -> Vec<DiskNested> {
        if depth == 0 {
            return Vec::new();
        }
        self.nodes[node]
            .children
            .iter()
            .take(NESTED_PER_FOLDER)
            .map(|&child| (child, &self.nodes[child]))
            .filter(|(_, child)| child.bytes > 0)
            .map(|(index, child)| {
                let path = path.join(&child.name);
                DiskNested {
                    name: child.name.to_string_lossy().into_owned(),
                    nested: self.nested(index, &path, depth - 1),
                    path,
                    bytes: child.bytes,
                    is_directory: child.is_directory,
                }
            })
            .collect()
    }

    /// Takes a moved item out of the tree and its size out of every folder
    /// that held it. `bytes` is the size of an item too small to be a leaf.
    pub fn remove(&mut self, path: &Path, bytes: u64) {
        let Some(parent) = path.parent().and_then(|parent| self.find(parent)) else {
            return;
        };
        let position = self.nodes[parent]
            .children
            .iter()
            .position(|&child| Some(self.nodes[child].name.as_os_str()) == path.file_name());
        let bytes = match position {
            Some(position) => {
                let child = self.nodes[parent].children.remove(position);
                self.nodes[child].bytes
            }
            None => bytes,
        };
        let mut node = parent;
        loop {
            self.nodes[node].bytes = self.nodes[node].bytes.saturating_sub(bytes);
            if node == 0 {
                return;
            }
            let up = self.nodes[node].parent;
            let mut children = std::mem::take(&mut self.nodes[up].children);
            children.sort_by(|&a, &b| {
                self.nodes[b]
                    .bytes
                    .cmp(&self.nodes[a].bytes)
                    .then_with(|| self.nodes[a].name.cmp(&self.nodes[b].name))
            });
            self.nodes[up].children = children;
            node = up;
        }
    }
}

fn cleanup_groups(home: &Path) -> Vec<(PathBuf, CleanCategory)> {
    let xcode = home.join("Library/Developer/Xcode");
    vec![
        (home.join("Library/Caches"), CleanCategory::Cache),
        (home.join("Library/Logs"), CleanCategory::Log),
        (home.join(".cache"), CleanCategory::Temporary),
        (xcode.join("DerivedData"), CleanCategory::Developer),
        (xcode.join("iOS DeviceSupport"), CleanCategory::Developer),
        (
            xcode.join("watchOS DeviceSupport"),
            CleanCategory::Developer,
        ),
        (xcode.join("tvOS DeviceSupport"), CleanCategory::Developer),
        (
            xcode.join("visionOS DeviceSupport"),
            CleanCategory::Developer,
        ),
        (
            home.join("Library/Developer/CoreSimulator/Caches"),
            CleanCategory::Developer,
        ),
        (home.join(".npm/_cacache"), CleanCategory::Developer),
    ]
}

fn cleanup_roots(home: &Path) -> Vec<PathBuf> {
    cleanup_groups(home)
        .into_iter()
        .map(|(root, _)| root)
        .collect()
}

/// Lists and measures each entry inside the cache, log, download, and developer folders, largest first. Nothing is selected.
pub fn scan_cleanup(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    scan_cleanup_with_processes(home, control, running_processes().as_deref())
}

fn scan_cleanup_with_processes(
    home: &Path,
    control: &Control,
    processes: Option<&[ProcessInfo]>,
) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let mut found = Vec::new();
    for (root, category) in cleanup_groups(home) {
        list_real_children(&root, home, &mut result.errors, |path| {
            let item = match tool_cache(&path, home) {
                Some(cache) => {
                    let kind = if cache_in_use(cache.owners, &path, processes) {
                        CleanCategory::AiCacheInUse
                    } else {
                        CleanCategory::ToolCache
                    };
                    Found::new(path, kind).with_note(cache.warning.to_string())
                }
                None => Found::new(path, category),
            };
            found.push(item);
        });
    }
    let mut result = finish_items(found, result, control);
    sort_largest_first(&mut result.items);
    result
}

/// True only when `root` is a real directory, not a symlink, and no part of
/// its path below the home folder (or below its own parent, for a root
/// outside home) is a symlink.
pub(crate) fn is_real_root(root: &Path, home: &Path) -> bool {
    let base = if root.starts_with(home) {
        home
    } else {
        match root.parent() {
            Some(parent) => parent,
            None => return false,
        }
    };
    let Ok(relative) = root.strip_prefix(base) else {
        return false;
    };
    fs::symlink_metadata(root).is_ok_and(|metadata| metadata.file_type().is_dir())
        && fs::canonicalize(root)
            .ok()
            .zip(fs::canonicalize(base).ok())
            .is_some_and(|(root, base)| root == base.join(relative))
}

pub(crate) fn list_children(root: &Path, errors: &mut Vec<String>, mut add: impl FnMut(PathBuf)) {
    for_each_entry(root, errors, |entry, _| add(entry.path()));
}

pub(crate) fn list_real_children(
    root: &Path,
    home: &Path,
    errors: &mut Vec<String>,
    add: impl FnMut(PathBuf),
) {
    if is_real_root(root, home) {
        list_children(root, errors, add);
    }
}

fn for_each_entry(
    root: &Path,
    errors: &mut Vec<String>,
    mut visit: impl FnMut(fs::DirEntry, &mut Vec<String>),
) {
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) => {
            errors.push(format!("{}: {error}", root.display()));
            return;
        }
    };
    for entry in entries {
        match entry {
            Ok(entry) => visit(entry, errors),
            Err(error) => errors.push(format!("{}: {error}", root.display())),
        }
    }
}

pub(crate) struct Found {
    pub(crate) path: PathBuf,
    pub(crate) category: CleanCategory,
    pub(crate) note: Option<String>,
    pub(crate) name: Option<String>,
}

impl Found {
    pub(crate) fn new(path: PathBuf, category: CleanCategory) -> Self {
        Self {
            path,
            category,
            note: None,
            name: None,
        }
    }

    pub(crate) fn with_note(self, note: String) -> Self {
        Self {
            note: Some(note),
            ..self
        }
    }

    pub(crate) fn with_name(self, name: Option<String>) -> Self {
        Self { name, ..self }
    }
}

impl From<(PathBuf, CleanCategory)> for Found {
    fn from((path, category): (PathBuf, CleanCategory)) -> Self {
        Self::new(path, category)
    }
}

pub(crate) fn finish_items(
    found: Vec<impl Into<Found>>,
    mut result: ScanResult<CleanItem>,
    control: &Control,
) -> ScanResult<CleanItem> {
    let found: Vec<Found> = found.into_iter().map(Into::into).collect();
    let paths: Vec<PathBuf> = found.iter().map(|found| found.path.clone()).collect();
    let sizes = measure_all(&paths, control);
    for (
        Found {
            path,
            category,
            note,
            name,
        },
        size,
    ) in found.into_iter().zip(sizes)
    {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    result.errors.push(format!("{}: {error}", path.display()));
                }
                continue;
            }
        };
        let name = name.unwrap_or_else(|| {
            path.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.display().to_string())
        });
        let identity = item_identity(&path);
        result.items.push(CleanItem {
            bytes: size.bytes,
            complete: size.complete,
            items: size.items,
            identity,
            modified: metadata.modified().ok(),
            note,
            ..CleanItem::unselected(path, category, name)
        });
    }
    result
}

pub(crate) fn sort_largest_first(items: &mut [CleanItem]) {
    items.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
}

const INSTALLER_EXTENSIONS: [&str; 6] = ["dmg", "pkg", "mpkg", "iso", "xip", "ipsw"];
/// Installer packages that are often folders (bundle packages), not files.
const BUNDLE_INSTALLER_EXTENSIONS: [&str; 2] = ["pkg", "mpkg"];
const MACOS_INSTALLER_PREFIX: &str = "Install macOS ";

/// User-owned folders where downloaded installers usually collect. Other apps'
/// sandbox containers are left out so scanning never raises a privacy prompt
/// for another app's data.
fn installer_roots(home: &Path) -> Vec<PathBuf> {
    vec![
        home.join("Downloads"),
        home.join("Desktop"),
        home.join("Documents"),
        home.join("Public"),
        home.join("Library/Downloads"),
        home.join("Library/Mobile Documents/com~apple~CloudDocs/Downloads"),
    ]
}

fn installer_app_roots(home: &Path, applications: &Path) -> [PathBuf; 2] {
    [applications.to_path_buf(), user_applications(home)]
}

/// Finds installer images, packages and Install macOS apps directly inside
/// each root or one folder below it, and directly inside `/Applications`
/// and `~/Applications`, without following symlinks or opening app bundles.
pub fn scan_installers(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    scan_installers_in(home, Path::new(SYSTEM_APPLICATIONS), control)
}

/// Finds installer images, packages and Install macOS apps anywhere on
/// `drive`, outside hidden folders and the folders that belong to tools.
pub fn scan_installers_on(drive: &Drive, control: &Control) -> ScanResult<CleanItem> {
    let search = DriveSearch::new(&drive.root, Reach::OutsideTools);
    let found = |entry: &Entry, add: &dyn Fn(PathBuf)| {
        let path = entry.path();
        let hit = is_installer_kind(&path, entry.facts.is_file, entry.facts.is_dir);
        if hit {
            add(path);
        }
        hit
    };
    scan_drive_items(&search, control, CleanCategory::Installer, found)
}

fn scan_installers_in(
    home: &Path,
    applications: &Path,
    control: &Control,
) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let mut found = Vec::new();
    for root in installer_roots(home)
        .into_iter()
        .filter(|root| is_real_root(root, home))
    {
        collect_installers(&root, 2, &mut found, &mut result.errors);
    }
    for root in installer_app_roots(home, applications)
        .into_iter()
        .filter(|root| is_real_root(root, home))
    {
        collect_installers(&root, 1, &mut found, &mut result.errors);
    }
    let mut result = finish_items(found, result, control);
    sort_largest_first(&mut result.items);
    result
}

fn collect_installers(
    directory: &Path,
    depth: usize,
    found: &mut Vec<(PathBuf, CleanCategory)>,
    errors: &mut Vec<String>,
) {
    for_each_entry(directory, errors, |entry, errors| {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            return;
        };
        if is_installer_kind(&path, file_type.is_file(), file_type.is_dir()) {
            found.push((path, CleanCategory::Installer));
        } else if file_type.is_dir()
            && depth > 1
            && path.extension().is_none_or(|extension| extension != "app")
        {
            collect_installers(&path, depth - 1, found, errors);
        }
    });
}

fn has_extension(path: &Path, known: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| known.iter().any(|k| extension.eq_ignore_ascii_case(k)))
}

fn is_installer_kind(path: &Path, is_file: bool, is_dir: bool) -> bool {
    (is_file && has_extension(path, &INSTALLER_EXTENSIONS))
        || (is_dir
            && (has_extension(path, &BUNDLE_INSTALLER_EXTENSIONS) || is_macos_installer_name(path)))
}

fn is_installer(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| is_installer_kind(path, metadata.is_file(), metadata.is_dir()))
}

fn is_macos_installer_name(path: &Path) -> bool {
    has_extension(path, &["app"])
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with(MACOS_INSTALLER_PREFIX))
}

pub(crate) fn is_safe_installer_path(path: &Path, home: &Path) -> bool {
    is_safe_installer_path_in(path, home, Path::new(SYSTEM_APPLICATIONS))
        && !is_protected_disk_path(path, home)
}

fn is_safe_installer_path_in(path: &Path, home: &Path, applications: &Path) -> bool {
    if !is_plain_absolute_path(path) || !is_installer(path) {
        return false;
    }
    let Some(parent) = path
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
    else {
        return false;
    };
    let within = |roots: &[PathBuf], depth: usize| {
        roots
            .iter()
            .filter(|root| is_real_root(root, home))
            .any(|root| {
                fs::canonicalize(root).is_ok_and(|root| {
                    parent
                        .strip_prefix(&root)
                        .is_ok_and(|rest| rest.components().count() <= depth)
                })
            })
    };
    within(&installer_roots(home), 1) || within(&installer_app_roots(home, applications), 0)
}

fn with_resolved_parent(path: &Path) -> Option<PathBuf> {
    path.parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
        .zip(path.file_name())
        .map(|(parent, name)| parent.join(name))
}

/// The item's path relative to the home folder, lowercased, with its parent
/// resolved. None when it is outside the home folder or cannot be resolved.
/// macOS volumes are usually case-insensitive, so `~/library/keychains`
/// names the same folder as `~/Library/Keychains`.
pub(crate) fn home_relative_lowercase(path: &Path, home: &Path) -> Option<PathBuf> {
    let resolved = with_resolved_parent(path)?;
    let home = fs::canonicalize(home).ok()?;
    let (path, home) = (
        resolved.to_str()?.to_lowercase(),
        home.to_str()?.to_lowercase(),
    );
    Path::new(&path)
        .strip_prefix(&home)
        .ok()
        .map(Path::to_path_buf)
}

/// ADR-0003: What the disk map may move outside the home folder
const MOVABLE_SHARED_AREAS: [(&str, usize); 6] = [
    ("/applications", 1),
    ("/library", 2),
    ("/opt", 2),
    ("/usr/local", 2),
    ("/users/shared", 1),
    ("/volumes", 2),
];

/// ADR-0003: What the disk map may move outside the home folder
const PROTECTED_SHARED_TREES: [&str; 7] = [
    "/applications/utilities",
    "/library/keychains",
    "/library/security",
    "/library/apple",
    "/library/preferences",
    "/library/launchdaemons",
    "/library/launchagents",
];

/// ADR-0003: What the disk map may move outside the home folder
fn holds_this_app(path: &Path) -> bool {
    let Some(resolved) = with_resolved_parent(path) else {
        return false;
    };
    let Some(resolved_lower) = resolved.to_str().map(str::to_lowercase) else {
        return false;
    };
    std::env::current_exe()
        .and_then(fs::canonicalize)
        .ok()
        .and_then(|program| program.to_str().map(str::to_lowercase))
        .is_some_and(|program| Path::new(&program).starts_with(Path::new(&resolved_lower)))
}

fn is_movable_shared_path(path: &Path) -> bool {
    let Some(resolved) = with_resolved_parent(path) else {
        return false;
    };
    let Some(lowercase) = resolved.to_str().map(str::to_lowercase) else {
        return false;
    };
    let lowercase = Path::new(&lowercase);
    let deep_enough = MOVABLE_SHARED_AREAS.iter().any(|(area, levels)| {
        lowercase
            .strip_prefix(area)
            .is_ok_and(|rest| rest.components().count() >= *levels)
    });
    let in_protected_tree = PROTECTED_SHARED_TREES
        .iter()
        .any(|tree| lowercase.starts_with(tree));
    deep_enough && !in_protected_tree && !stays_on_drive(&resolved) && !holds_this_app(path)
}

fn holds_home(path: &Path, home: &Path) -> bool {
    let lowercase = |path: PathBuf| PathBuf::from(path.to_string_lossy().to_lowercase());
    with_resolved_parent(path)
        .zip(fs::canonicalize(home).ok())
        .is_some_and(|(path, home)| lowercase(home).starts_with(lowercase(path)))
}

fn stays_on_a_drive_inside(home: &Path, path: &Path) -> bool {
    let device = |path: &Path| fs::symlink_metadata(path).map(|metadata| metadata.dev());
    let is_on_another_volume =
        device(path).is_ok_and(|own| fs::metadata(home).is_ok_and(|home| home.dev() != own));
    is_on_another_volume && with_resolved_parent(path).is_none_or(|path| stays_on_drive(&path))
}

/// Items directly in a home folder that always stay in place.
pub(crate) const PROTECTED_HOME_CHILDREN: [&str; 24] = [
    "Applications",
    "Desktop",
    "Documents",
    "Downloads",
    "Library",
    "Movies",
    "Music",
    "Pictures",
    "Public",
    ".Trash",
    ".ssh",
    ".gnupg",
    ".config",
    ".vault",
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".zlogout",
    ".bash_profile",
    ".bash_login",
    ".bash_logout",
    ".bashrc",
    ".profile",
];

/// Items the disk map must never offer to move to Trash. Inside the home
/// folder: its standard top-level folders, the shell startup files, the
/// folders directly in `~/Library`, each app's iCloud folder and the
/// credential stores. Outside it: everything except items inside the shared
/// areas.
pub fn is_protected_disk_path(path: &Path, home: &Path) -> bool {
    if holds_this_app(path) {
        return true;
    }
    let Some(relative) = home_relative_lowercase(path, home) else {
        return !is_movable_shared_path(path) || holds_home(path, home);
    };
    relative.as_os_str().is_empty()
        || stays_on_a_drive_inside(home, path)
        || (relative.components().count() == 1
            && PROTECTED_HOME_CHILDREN
                .iter()
                .any(|name| relative.as_os_str() == name.to_lowercase().as_str()))
        || ["library", "library/mobile documents"]
            .iter()
            .any(|folder| relative.parent() == Some(Path::new(folder)))
        || [".ssh", ".gnupg", ".vault", "library/keychains"]
            .iter()
            .any(|tree| relative.starts_with(tree))
}

/// Lists the apps in `/Applications` and `Applications` in `home`, one subfolder deep, sorted by name.
/// Each app comes with its measured caches, logs, and data.
pub fn scan_apps(home: &Path, control: &Control) -> ScanResult<AppItem> {
    let mut result = ScanResult::default();
    let mut found = Vec::new();
    for root in app_folders(home) {
        if is_real_root(&root, home) {
            collect_apps(&root, 1, &mut found, &mut result.errors);
        }
    }
    result.items = describe_apps(found, home, control);
    result.items.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    result
}

fn collect_apps(root: &Path, depth: usize, found: &mut Vec<PathBuf>, errors: &mut Vec<String>) {
    for_each_entry(root, errors, |entry, errors| {
        if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            return;
        }
        let path = entry.path();
        if path.extension().is_some_and(|extension| extension == "app") {
            found.push(path);
        } else if depth > 0 && !entry.file_name().to_string_lossy().starts_with('.') {
            collect_apps(&path, depth - 1, found, errors);
        }
    });
}

fn describe_apps(paths: Vec<PathBuf>, home: &Path, control: &Control) -> Vec<AppItem> {
    let mut apps: Vec<AppItem> = paths
        .into_iter()
        .map(|path| {
            let (bundle_id, version) = read_bundle_info(&path);
            let id = bundle_id.as_deref().filter(|id| is_safe_bundle_id(id));
            let found = |paths: Vec<PathBuf>, safe: &dyn Fn(&Path) -> bool| -> Vec<RelatedPath> {
                paths
                    .into_iter()
                    .filter(|path| safe(path))
                    .map(|path| RelatedPath {
                        identity: item_identity(&path),
                        path,
                        bytes: 0,
                    })
                    .collect()
            };
            let (related, data) = id.map_or_else(Default::default, |id| {
                (
                    found(exact_bundle_caches(home, id).to_vec(), &|path| {
                        is_safe_cleanup_path(path, home)
                    }),
                    found(exact_app_data(home, id).to_vec(), &|path| {
                        is_safe_app_data_path(path, home, id)
                    }),
                )
            });
            AppItem {
                name: path
                    .file_stem()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Application".to_string()),
                bundle_id,
                version,
                identity: item_identity(&path),
                modified: fs::symlink_metadata(&path)
                    .and_then(|metadata| metadata.modified())
                    .ok(),
                path,
                related,
                data,
                ..AppItem::default()
            }
        })
        .collect();
    let mut paths = Vec::new();
    for app in &apps {
        paths.push(app.path.clone());
        paths.extend(
            app.related
                .iter()
                .chain(&app.data)
                .map(|related| related.path.clone()),
        );
    }
    let mut sizes = measure_all(&paths, control).into_iter();
    for app in &mut apps {
        let size = sizes.next().unwrap_or_default();
        app.bytes = size.bytes;
        app.complete = size.complete;
        app.items = size.items;
        for related in app.related.iter_mut().chain(&mut app.data) {
            related.bytes = sizes.next().unwrap_or_default().bytes;
        }
    }
    apps
}

/// Settings and app data named after the exact bundle ID. Containers and
/// Group Containers are left out: macOS asks for permission before another
/// app's container can be read or moved.
fn exact_app_data(home: &Path, bundle_id: &str) -> [PathBuf; 5] {
    let library = home.join("Library");
    [
        library.join("Application Support").join(bundle_id),
        library
            .join("Preferences")
            .join(format!("{bundle_id}.plist")),
        library
            .join("Saved Application State")
            .join(format!("{bundle_id}.savedState")),
        library.join("HTTPStorages").join(bundle_id),
        library.join("WebKit").join(bundle_id),
    ]
}

/// True only for an existing path that is exactly one of `exact_app_data`,
/// inside the real `~/Library` folder it names.
pub fn is_safe_app_data_path(path: &Path, home: &Path, bundle_id: &str) -> bool {
    if !is_safe_bundle_id(bundle_id)
        || !has_safe_path_text(path)
        || !exact_app_data(home, bundle_id)
            .iter()
            .any(|expected| expected == path)
        || fs::symlink_metadata(path).is_err()
    {
        return false;
    }
    let Some((parent, folder)) = path
        .parent()
        .and_then(|parent| Some((parent, parent.file_name()?)))
    else {
        return false;
    };
    fs::canonicalize(parent)
        .ok()
        .zip(fs::canonicalize(home).ok())
        .is_some_and(|(parent, home)| parent == home.join("Library").join(folder))
}

/// A bundle ID from an app's Info.plist is untrusted text. It must be a
/// single plain path component before it is joined to a Library folder.
fn is_safe_bundle_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && !id.starts_with('.')
        && !id.contains('/')
        && !id.to_ascii_lowercase().starts_with("com.apple.")
        && !id.chars().any(char::is_control)
}

fn exact_bundle_caches(home: &Path, bundle_id: &str) -> [PathBuf; 2] {
    [
        home.join("Library/Caches").join(bundle_id),
        home.join("Library/Logs").join(bundle_id),
    ]
}

pub(crate) fn info_plist(bundle: &Path) -> PathBuf {
    let missing = |file: &Path| {
        fs::metadata(file).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
    };
    let contents = bundle.join("Contents/Info.plist");
    let wrapped = bundle.join("WrappedBundle/Info.plist");
    if missing(&contents) && !missing(&wrapped) {
        wrapped
    } else {
        contents
    }
}

fn read_bundle_info(app_path: &Path) -> (Option<String>, Option<String>) {
    with_plist(&info_plist(app_path), |dictionary| {
        (
            plist_text(dictionary, ns_string!("CFBundleIdentifier")),
            plist_text(dictionary, ns_string!("CFBundleShortVersionString")),
        )
    })
    .unwrap_or((None, None))
}

pub(crate) fn with_plist<R>(
    file: &Path,
    read: impl FnOnce(&NSDictionary<NSString, AnyObject>) -> R,
) -> Option<R> {
    const LARGEST_PLIST_BYTES: u64 = 1_048_576;
    if !fs::symlink_metadata(file).is_ok_and(|metadata| {
        metadata.file_type().is_file() && metadata.len() <= LARGEST_PLIST_BYTES
    }) {
        return None;
    }
    #[allow(deprecated)]
    objc2::rc::autoreleasepool(|_| {
        let path = NSString::from_str(&file.to_string_lossy());
        let dictionary =
            unsafe { NSDictionary::<NSString, AnyObject>::dictionaryWithContentsOfFile(&path) }?;
        Some(read(&dictionary))
    })
}

pub(crate) fn plist_text(
    dictionary: &NSDictionary<NSString, AnyObject>,
    key: &NSString,
) -> Option<String> {
    dictionary
        .objectForKey(key)
        .and_then(|value| value.downcast::<NSString>().ok())
        .map(|value| value.to_string())
}

/// Home-folder children the searches never enter: Library holds other apps'
/// data (reading it raises privacy prompts), and Trash is already deleted.
const SEARCH_SKIPPED_HOME_CHILDREN: [&str; 2] = ["library", ".trash"];

/// Bundles the searches never open: app bundles are listed under
/// Applications, and reading a Photos library raises a privacy prompt.
const SEARCH_SKIPPED_EXTENSIONS: [&str; 2] = ["app", PHOTOS_LIBRARY_EXTENSION];

pub(crate) fn search_enters(entry: &Entry, home: &Path, device: u64) -> bool {
    if !entry.facts.is_dir
        || entry.facts.device != device
        || has_extension(Path::new(entry.name), &SEARCH_SKIPPED_EXTENSIONS)
    {
        return false;
    }
    !(entry.directory == home
        && SEARCH_SKIPPED_HOME_CHILDREN
            .iter()
            .any(|skipped| entry.name.to_string_lossy().eq_ignore_ascii_case(skipped)))
}

fn search_home(
    home: &Path,
    control: &Control,
    max_depth: Option<usize>,
    errors: &mut Vec<String>,
    found: &(dyn Fn(&Entry) -> bool + Sync),
) {
    let enters = |entry: &Entry, device: u64| {
        search_enters(entry, home, device)
            && max_depth.is_none_or(|max_depth| {
                let depth = entry
                    .directory
                    .strip_prefix(home)
                    .map_or(usize::MAX, |rest| rest.components().count() + 1);
                !entry.name.to_string_lossy().starts_with('.') && depth < max_depth
            })
    };
    search_below(home, control, errors, &enters, found);
}

fn search_below(
    root: &Path,
    control: &Control,
    errors: &mut Vec<String>,
    enters: &(dyn Fn(&Entry, u64) -> bool + Sync),
    found: &(dyn Fn(&Entry) -> bool + Sync),
) {
    let device = match fs::symlink_metadata(root) {
        Ok(metadata) => metadata.dev(),
        Err(error) => {
            errors.push(format!("{}: {error}", root.display()));
            return;
        }
    };
    let enters = |entry: &Entry| enters(entry, device);
    let found = |entry: &Entry| entry.facts.device == device && found(entry);
    let mut starts = Vec::new();
    for_each_entry(root, errors, |listed, errors| {
        let metadata = match listed.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                errors.push(format!("{}: {error}", listed.path().display()));
                return;
            }
        };
        let name = listed.file_name();
        let entry = Entry {
            directory: root,
            name: &name,
            facts: EntryFacts::from(&metadata),
        };
        if !found(&entry) && enters(&entry) {
            starts.push((starts.len(), entry.path()));
        }
    });
    control.started(starts.len());
    let visit = |_: usize, _: usize, entry: &Entry| {
        let claimed = found(entry);
        Visit {
            bytes: 0,
            items: 0,
            descend: !claimed && enters(entry),
            complete: true,
        }
    };
    walk(starts, control, Some(errors), &visit);
}

pub(crate) fn search_home_within(
    home: &Path,
    max_depth: usize,
    control: &Control,
    errors: &mut Vec<String>,
    found: &(dyn Fn(&Path, &OsStr, bool) -> bool + Sync),
) {
    search_home(home, control, Some(max_depth), errors, &|entry: &Entry| {
        found(entry.directory, entry.name, entry.facts.is_dir)
    });
}

/// Files of at least `min_bytes` on disk that have not changed for `min_age`.
pub fn scan_large_files(
    home: &Path,
    min_bytes: u64,
    min_age: Duration,
    control: &Control,
) -> ScanResult<CleanItem> {
    let found = old_large_files(home, min_bytes, min_age);
    scan_home_items(home, control, CleanCategory::LargeFile, found)
}

/// The same files as `scan_large_files`, anywhere on `drive`.
pub fn scan_large_files_on(
    drive: &Drive,
    home: &Path,
    min_bytes: u64,
    min_age: Duration,
    control: &Control,
) -> ScanResult<CleanItem> {
    let found = old_large_files(home, min_bytes, min_age);
    let search = DriveSearch::new(&drive.root, Reach::Everything);
    scan_drive_items(&search, control, CleanCategory::LargeFile, found)
}

fn old_large_files(
    home: &Path,
    min_bytes: u64,
    min_age: Duration,
) -> impl Fn(&Entry, &dyn Fn(PathBuf)) -> bool + Sync + '_ {
    let now = SystemTime::now();
    move |entry: &Entry, add: &dyn Fn(PathBuf)| {
        let facts = entry.facts;
        let old = facts
            .modified
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= min_age);
        if facts.is_file && facts.allocated >= min_bytes && old {
            let path = entry.path();
            if !is_protected_disk_path(&path, home) {
                add(path);
            }
        }
        false
    }
}

/// Cargo `target` folders (marked with `CACHEDIR.TAG`, next to a
/// `Cargo.toml`) and npm `node_modules` folders next to a `package.json`.
/// ADR-0011: Build folders only in projects
pub fn scan_build_folders(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    with_running_processes(|processes| build_folders(home, control, processes))
}

/// The same folders as `scan_build_folders`, anywhere on `drive`.
pub fn scan_build_folders_on(drive: &Drive, control: &Control) -> ScanResult<CleanItem> {
    let search = DriveSearch::new(&drive.root, Reach::Visible);
    with_running_processes(|processes| {
        let found = idle_build_folders(processes);
        scan_drive_items(&search, control, CleanCategory::BuildFolder, found)
    })
}

fn with_running_processes(
    scan: impl FnOnce(Option<&[ProcessInfo]>) -> ScanResult<CleanItem>,
) -> ScanResult<CleanItem> {
    let processes = running_processes();
    let mut result = scan(processes.as_deref());
    if processes.is_none() {
        result
            .errors
            .push("The process list could not be read, so no build folder is listed.".to_string());
    }
    result
}

fn build_folders(
    home: &Path,
    control: &Control,
    processes: Option<&[ProcessInfo]>,
) -> ScanResult<CleanItem> {
    let found = idle_build_folders(processes);
    scan_home_items(home, control, CleanCategory::BuildFolder, found)
}

fn idle_build_folders(
    processes: Option<&[ProcessInfo]>,
) -> impl Fn(&Entry, &dyn Fn(PathBuf)) -> bool + Sync + '_ {
    move |entry: &Entry, add: &dyn Fn(PathBuf)| {
        if !entry.facts.is_dir {
            return false;
        }
        let path = entry.path();
        if !is_build_folder(&path) {
            return is_hidden_or_build_output(&path);
        }
        if !build_folder_in_use(&path, processes) {
            add(path);
        }
        true
    }
}

const BUILD_OUTPUT_MARKERS: [&str; 2] = ["CACHEDIR.TAG", ".rustc_info.json"];

fn is_regular_file(path: PathBuf) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

fn is_hidden_or_build_output(folder: &Path) -> bool {
    folder
        .file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with('.'))
        || BUILD_OUTPUT_MARKERS
            .iter()
            .any(|marker| is_regular_file(folder.join(marker)))
}

fn is_inside_a_project(path: &Path, home: &Path) -> bool {
    let (Some(resolved), Ok(home)) = (with_resolved_parent(path), fs::canonicalize(home)) else {
        return false;
    };
    let Some(parents) = resolved
        .parent()
        .and_then(|parent| parent.strip_prefix(&home).ok())
    else {
        return false;
    };
    let mut folder = home.clone();
    parents.components().all(|component| {
        folder.push(component);
        !is_hidden_or_build_output(&folder)
    })
}

fn build_folder_in_use(path: &Path, processes: Option<&[ProcessInfo]>) -> bool {
    let Some(processes) = processes else {
        return true;
    };
    let folder = path.to_string_lossy().to_lowercase();
    processes
        .iter()
        .any(|process| names_path_inside(&process.command, &folder))
}

fn scan_home_items<F>(
    home: &Path,
    control: &Control,
    category: CleanCategory,
    found: F,
) -> ScanResult<CleanItem>
where
    F: Fn(&Entry, &dyn Fn(PathBuf)) -> bool + Sync,
{
    collect_items(control, category, found, |errors, found| {
        search_home(home, control, None, errors, found)
    })
}

fn scan_drive_items<F>(
    search: &DriveSearch,
    control: &Control,
    category: CleanCategory,
    found: F,
) -> ScanResult<CleanItem>
where
    F: Fn(&Entry, &dyn Fn(PathBuf)) -> bool + Sync,
{
    collect_items(control, category, found, |errors, found| {
        search_drive(search, control, errors, found)
    })
}

pub(crate) fn search_drive(
    search: &DriveSearch,
    control: &Control,
    errors: &mut Vec<String>,
    found: &(dyn Fn(&Entry) -> bool + Sync),
) {
    if !search.enters_root() {
        return;
    }
    let enters = |entry: &Entry, device: u64| search.enters(entry, device);
    search_below(search.root, control, errors, &enters, &|entry| {
        search.may_list(entry.name) && found(entry)
    });
}

fn collect_items<F>(
    control: &Control,
    category: CleanCategory,
    found: F,
    search: impl FnOnce(&mut Vec<String>, &(dyn Fn(&Entry) -> bool + Sync)),
) -> ScanResult<CleanItem>
where
    F: Fn(&Entry, &dyn Fn(PathBuf)) -> bool + Sync,
{
    let matches = Mutex::new(Vec::new());
    let add = |path: PathBuf| lock(&matches).push((path, category));
    let mut result = ScanResult::default();
    search(&mut result.errors, &|entry| found(entry, &add));
    if control.is_stopped() {
        return ScanResult::default();
    }
    let found = into_inner(matches);
    let mut result = finish_items(found, result, control);
    sort_largest_first(&mut result.items);
    result
}

pub(crate) fn is_build_folder(path: &Path) -> bool {
    let beside = |manifest: &str| {
        path.parent()
            .is_some_and(|parent| is_regular_file(parent.join(manifest)))
    };
    match path.file_name().and_then(|name| name.to_str()) {
        Some("target") => is_regular_file(path.join("CACHEDIR.TAG")) && beside("Cargo.toml"),
        Some("node_modules") => beside("package.json"),
        _ => false,
    }
}

fn is_in_searched_home(path: &Path, home: &Path) -> bool {
    if !is_plain_absolute_path(path) {
        return false;
    }
    let Some(relative) = home_relative_lowercase(path, home) else {
        return false;
    };
    let first = relative.components().next();
    first.is_some_and(|first| {
        !SEARCH_SKIPPED_HOME_CHILDREN
            .iter()
            .any(|skipped| first.as_os_str() == *skipped)
    }) && !is_protected_disk_path(path, home)
}

pub(crate) fn is_safe_large_file_path(path: &Path, home: &Path) -> bool {
    is_in_searched_home(path, home)
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

pub(crate) fn is_safe_build_folder_path(path: &Path, home: &Path) -> bool {
    is_movable_build_folder(path, home, running_processes().as_deref())
}

/// True when a search of `drive` with this reach still comes to `path`, and
/// Dasypus may move it.
pub(crate) fn is_in_searched_drive(path: &Path, drive: &Drive, reach: Reach, home: &Path) -> bool {
    is_plain_absolute_path(path)
        && DriveSearch::new(&drive.root, reach).reaches(path)
        && !is_protected_disk_path(path, home)
}

/// The move-time guard for an installer file, large file or build folder on a drive.
pub(crate) fn is_safe_drive_path(
    path: &Path,
    category: CleanCategory,
    drive: &Drive,
    home: &Path,
) -> bool {
    match category {
        CleanCategory::Installer => {
            is_in_searched_drive(path, drive, Reach::OutsideTools, home) && is_installer(path)
        }
        CleanCategory::LargeFile => {
            is_in_searched_drive(path, drive, Reach::Everything, home)
                && is_regular_file(path.to_path_buf())
        }
        CleanCategory::BuildFolder => {
            is_in_searched_drive(path, drive, Reach::Visible, home)
                && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
                && is_build_folder(path)
                && is_inside_a_project(path, &drive.root)
                && !build_folder_in_use(path, running_processes().as_deref())
        }
        _ => false,
    }
}

fn is_movable_build_folder(path: &Path, home: &Path, processes: Option<&[ProcessInfo]>) -> bool {
    is_in_searched_home(path, home)
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
        && is_build_folder(path)
        && is_inside_a_project(path, home)
        && !build_folder_in_use(path, processes)
}

pub(crate) fn item_identity(path: &Path) -> Option<ItemIdentity> {
    let metadata = fs::symlink_metadata(path).ok()?;
    let parent = fs::canonicalize(path.parent()?).ok()?;
    let parent_metadata = fs::metadata(parent).ok()?;
    Some(ItemIdentity {
        device: metadata.dev(),
        inode: metadata.ino(),
        parent_device: parent_metadata.dev(),
        parent_inode: parent_metadata.ino(),
    })
}

pub(crate) fn identity_matches(path: &Path, expected: Option<ItemIdentity>) -> bool {
    expected.is_some_and(|expected| item_identity(path) == Some(expected))
}

pub(crate) fn has_safe_path_text(path: &Path) -> bool {
    path.to_str().is_some_and(|text| {
        !text
            .chars()
            .any(|character| character.is_control() || hides_or_reorders_text(character))
    })
}

pub(crate) fn hides_or_reorders_text(character: char) -> bool {
    matches!(
        character,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{061C}'
    )
}

pub(crate) fn is_plain_absolute_path(path: &Path) -> bool {
    has_safe_path_text(path) && path.is_absolute() && !has_parent_component(path)
}

pub(crate) fn is_uuid(text: &str) -> bool {
    text.len() == 36
        && text.char_indices().all(|(index, character)| match index {
            8 | 13 | 18 | 23 => character == '-',
            _ => character.is_ascii_hexdigit(),
        })
}

pub(crate) fn has_parent_component(path: &Path) -> bool {
    path.components()
        .any(|component| matches!(component, Component::ParentDir))
}

pub(crate) fn is_idle_tool_cache(
    path: &Path,
    home: &Path,
    processes: Option<&[ProcessInfo]>,
) -> bool {
    is_safe_cleanup_path(path, home)
        && tool_cache(path, home).is_some_and(|cache| !cache_in_use(cache.owners, path, processes))
}

pub(crate) fn is_safe_cleanup_path(path: &Path, home: &Path) -> bool {
    if !is_plain_absolute_path(path)
        || path.file_name().is_none()
        || fs::symlink_metadata(path).is_err()
        || is_protected_disk_path(path, home)
    {
        return false;
    }

    cleanup_roots(home).iter().any(|root| {
        if path == root || !is_real_root(root, home) {
            return false;
        }
        let Ok(root) = fs::canonicalize(root) else {
            return false;
        };
        let Some(parent) = path.parent() else {
            return false;
        };
        fs::canonicalize(parent).is_ok_and(|parent| parent.starts_with(root))
    })
}

pub(crate) fn is_safe_app_path(path: &Path, home: &Path) -> bool {
    if !is_plain_absolute_path(path)
        || path.extension().is_none_or(|extension| extension != "app")
        || !fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir())
    {
        return false;
    }
    app_folders(home).iter().any(|root| {
        if path == root || !is_real_root(root, home) {
            return false;
        }
        let Ok(root) = fs::canonicalize(root) else {
            return false;
        };
        path.parent().is_some_and(|parent| {
            fs::canonicalize(parent).is_ok_and(|parent| parent.starts_with(root))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{du_bytes, fixture_home, fresh_scratch, go, scratch};

    #[test]
    fn tool_caches_require_review_but_similar_names_stay_ordinary() {
        let home = fresh_scratch("tool-cache-warnings");
        let flagged = [
            "Library/Caches/camoufox-mcp-260-b39",
            "Library/Caches/Camoufox",
            "Library/Caches/ms-playwright",
            "Library/Caches/ms-playwright-go",
            "Library/Caches/ms-playwright-mcp",
            "Library/Caches/claude-cli-nodejs",
            "Library/Caches/com.anthropic.claudefordesktop",
            ".cache/chrome-devtools-mcp",
            ".cache/opencode",
            ".cache/uv",
            ".cache/huggingface",
            ".cache/codex-runtimes",
            ".cache/whisper",
            ".cache/torch",
        ];
        let ordinary = [
            "Library/Caches/camoufox-notes",
            "Library/Logs/ms-playwright",
            ".cache/uv-example",
        ];
        for folder in flagged.iter().chain(&ordinary) {
            fs::create_dir_all(home.join(folder)).unwrap();
        }
        let scan = scan_cleanup_with_processes(&home, &go(), Some(&[]));
        assert!(scan.errors.is_empty());
        assert_eq!(scan.items.len(), flagged.len() + ordinary.len());
        for item in scan.items {
            let name = item.path.strip_prefix(&home).unwrap().to_str().unwrap();
            assert!(!item.selected);
            assert_eq!(
                item.removal_warning().is_some(),
                flagged.contains(&name),
                "{name}"
            );
            assert_eq!(
                is_idle_tool_cache(&item.path, &home, Some(&[])),
                flagged.contains(&name)
            );
        }
    }

    #[test]
    fn general_cleanup_locks_tool_caches_and_rechecks_before_a_move() {
        let home = fresh_scratch("tool-cache-busy");
        let browser = home.join("Library/Caches/camoufox-mcp-future");
        let uv = home.join(".cache/uv");
        for folder in [&browser, &uv] {
            fs::create_dir_all(folder).unwrap();
        }
        let running = [
            "uvx tool".to_string(),
            format!("node {}/tool", browser.display()),
        ]
        .map(|command| ProcessInfo {
            pid: 10,
            ppid: 1,
            uid: 501,
            command,
        });
        let idle = scan_cleanup_with_processes(&home, &go(), Some(&[]));
        assert_eq!(idle.items.len(), 2);
        for processes in [Some(running.as_slice()), None] {
            let locked = scan_cleanup_with_processes(&home, &go(), processes);
            assert_eq!(locked.items.len(), 2);
            for item in &locked.items {
                assert_eq!(item.category, CleanCategory::AiCacheInUse);
                assert!(!item.category.can_move());
            }
            for item in &idle.items {
                assert_eq!(item.category, CleanCategory::ToolCache);
                assert!(!is_idle_tool_cache(&item.path, &home, processes));
            }
        }
    }

    #[test]
    fn cleanup_scan_finds_fixture_caches_without_selecting_them() {
        let result = scan_cleanup(&fixture_home(), &go());
        assert_eq!(result.items.len(), 5, "errors: {:?}", result.errors);
        assert!(result
            .items
            .iter()
            .all(|item| !item.selected && item.complete));
        assert!(result.items.iter().all(|item| item.identity.is_some()));
        for item in &result.items {
            assert_eq!(item.bytes, du_bytes(&item.path), "{}", item.path.display());
        }
        assert!(result.errors.is_empty());
    }

    #[test]
    fn cleanup_guard_accepts_children_and_rejects_roots_and_escape() {
        let home = fixture_home();
        let child = home.join("Library/Caches/com.example.alpha");
        assert!(is_safe_cleanup_path(&child, &home));
        assert!(is_safe_cleanup_path(
            &home.join(".npm/_cacache/content-v2"),
            &home
        ));
        assert!(!is_safe_cleanup_path(&home.join(".npm/_cacache"), &home));
        assert!(!is_safe_cleanup_path(&home.join("Library/Caches"), &home));
        assert!(!is_safe_cleanup_path(Path::new("/etc/hosts"), &home));
        assert!(!is_safe_cleanup_path(
            &home.join("Library/Caches/../../Documents"),
            &home
        ));
        assert!(!is_safe_cleanup_path(
            &home.join("Library/Caches/missing/child"),
            &home
        ));
    }

    #[test]
    fn measure_all_matches_du_counts_hard_links_once_and_sparse_files_as_allocated() {
        let folder = scratch("links");
        let original = folder.join("original.bin");
        fs::write(&original, vec![7_u8; 200_000]).unwrap();
        let link = folder.join("link.bin");
        if fs::symlink_metadata(&link).is_err() {
            fs::hard_link(&original, &link).unwrap();
        }
        assert!(fs::metadata(&original).unwrap().nlink() >= 2);
        let sparse = folder.join("sparse.bin");
        let file = fs::File::create(&sparse).unwrap();
        file.set_len(64 * 1024 * 1024).unwrap();

        let size = measure_all(std::slice::from_ref(&folder), &go())[0];
        assert!(size.complete);
        assert_eq!(size.bytes, du_bytes(&folder));
        let one_copy = fs::metadata(&original).unwrap().blocks() * 512;
        assert!(size.bytes < 2 * one_copy, "hard link counted twice");
        assert!(
            size.bytes < 64 * 1024 * 1024,
            "sparse file counted at full length"
        );
    }

    #[test]
    fn measure_all_counts_each_entry_once_like_its_bytes() {
        let folder = fresh_scratch("items");
        let original = folder.join("original.txt");
        fs::write(&original, "kept").unwrap();
        fs::hard_link(&original, folder.join("link.txt")).unwrap();
        let sub = folder.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("inner.txt"), "inner").unwrap();
        let missing = folder.join("missing");

        let sizes = measure_all(&[folder.clone(), original, missing], &go());
        assert!(sizes[0].complete);
        assert_eq!(
            sizes[0].items,
            Some(4),
            "the folder, one of the two hard links, sub, and inner.txt"
        );
        assert_eq!(sizes[1].items, Some(1), "a file counts itself");
        assert_eq!(sizes[2].items, None, "a missing path has no count");
    }

    #[test]
    fn measure_all_keeps_input_order_and_reports_missing_paths() {
        let home = fixture_home();
        let paths = [
            home.join("Library/Caches/com.example.beta"),
            home.join("missing"),
            home.join("Library/Logs/example.log"),
        ];
        let sizes = measure_all(&paths, &go());
        assert_eq!(sizes[0].bytes, du_bytes(&paths[0]));
        assert_eq!(sizes[1], Size::default());
        assert_eq!(sizes[2].bytes, du_bytes(&paths[2]));
        assert!(sizes[0].complete && sizes[2].complete);
    }

    #[test]
    fn progress_counts_every_measured_item_and_entry() {
        let home = fixture_home();
        let paths = [
            home.join("Library"),
            home.join("missing"),
            home.join("Downloads/Setup.dmg"),
        ];
        let control = go();
        assert_eq!(control.progress().fraction(), None, "nothing started yet");
        measure_all(&paths, &control);
        let progress = control.progress();
        assert_eq!((progress.done, progress.total), (3, 3));
        assert_eq!(progress.fraction(), Some(1.0));
        assert!(progress.checked >= 11, "{progress:?}");

        let search = go();
        scan_build_folders(&home, &search);
        let progress = search.progress();
        assert_eq!(progress.done, progress.total, "{progress:?}");
        assert!(progress.total >= 2 && progress.checked > 0);
    }

    #[test]
    fn stopped_walk_marks_sizes_incomplete_and_caches_nothing() {
        let stop = Control::default();
        stop.stop();
        let sizes = measure_all(&[fixture_home()], &stop);
        assert!(!sizes[0].complete);
        let home = fixture_home();
        let tree = measure_tree(&home, &stop).unwrap();
        let listed = tree.list(&home, &home).unwrap();
        let folders: Vec<_> = listed
            .items
            .iter()
            .filter(|item| item.is_directory)
            .collect();
        assert!(!folders.is_empty());
        assert!(folders.iter().all(|item| !item.complete));
    }

    #[test]
    fn disk_tree_lists_any_measured_folder_with_du_sizes() {
        let home = fixture_home();
        let tree = measure_tree(&home, &go()).unwrap();
        for folder in [
            home.clone(),
            home.join("Library"),
            home.join("Library/Caches"),
        ] {
            assert!(tree.covers(&folder), "{}", folder.display());
            let listed = tree.list(&folder, &home).unwrap();
            assert!(listed.errors.is_empty(), "{:?}", listed.errors);
            assert!(!listed.items.is_empty());
            for item in &listed.items {
                assert_eq!(item.bytes, du_bytes(&item.path), "{}", item.path.display());
                assert!(item.complete && item.identity.is_some() && !item.selected);
            }
            assert!(listed
                .items
                .windows(2)
                .all(|pair| pair[0].bytes >= pair[1].bytes));
        }
        assert!(!tree.covers(&home.join("missing")));
        assert!(!tree.covers(home.parent().unwrap()));
        assert!(tree.list(&home.join("missing"), &home).is_err());
        let listed = tree.list(&home, &home).unwrap();
        let library = listed.items.iter().find(|item| item.name == "Library");
        assert!(library.is_some_and(|item| item.protected));
    }

    #[test]
    fn disk_tree_keeps_large_files_and_draws_the_largest_children_inside_folders() {
        let home = scratch("tree-home");
        let big = home.join("media/films/big.bin");
        fs::create_dir_all(big.parent().unwrap()).unwrap();
        fs::write(&big, vec![5_u8; 3_000_000]).unwrap();
        fs::write(home.join("media/films/small.txt"), "small").unwrap();
        fs::write(home.join("media/notes.bin"), vec![6_u8; 1_500_000]).unwrap();
        let tree = measure_tree(&home, &go()).unwrap();
        let listed = tree.list(&home, &home).unwrap();
        let media = listed
            .items
            .iter()
            .find(|item| item.name == "media")
            .unwrap();
        assert_eq!(media.bytes, du_bytes(&media.path));
        let names = |nested: &[DiskNested]| -> Vec<String> {
            nested.iter().map(|item| item.name.clone()).collect()
        };
        assert_eq!(names(&media.nested), ["films", "notes.bin"]);
        let films = &media.nested[0];
        assert!(films.is_directory && films.path == home.join("media/films"));
        assert_eq!(films.bytes, du_bytes(&films.path));
        assert_eq!(
            names(&films.nested),
            ["big.bin"],
            "small files only add size"
        );
        assert!(!films.nested[0].is_directory && films.nested[0].nested.is_empty());
    }

    #[test]
    fn disk_tree_forgets_a_moved_item_and_shrinks_the_folders_that_held_it() {
        let home = scratch("tree-remove");
        fs::create_dir_all(home.join("a/b")).unwrap();
        fs::write(home.join("a/b/large.bin"), vec![1_u8; 2_000_000]).unwrap();
        fs::write(home.join("a/b/tiny.txt"), vec![2_u8; 9_000]).unwrap();
        fs::write(home.join("a/keep.bin"), vec![3_u8; 1_200_000]).unwrap();
        let mut tree = measure_tree(&home, &go()).unwrap();
        let size = |tree: &DiskTree, folder: &Path, name: &str| {
            let listed = tree.list(folder, &home).unwrap();
            listed
                .items
                .iter()
                .find(|item| item.name == name)
                .unwrap()
                .bytes
        };
        let before = size(&tree, &home, "a");
        let large = du_bytes(&home.join("a/b/large.bin"));
        let tiny = du_bytes(&home.join("a/b/tiny.txt"));
        tree.remove(&home.join("a/b/large.bin"), 0);
        assert_eq!(size(&tree, &home, "a"), before - large);
        tree.remove(&home.join("a/b/tiny.txt"), tiny);
        assert_eq!(size(&tree, &home, "a"), before - large - tiny);
        assert_eq!(size(&tree, &home.join("a"), "b"), 0);
        tree.remove(&home.join("a/b"), 0);
        assert!(!tree.covers(&home.join("a/b")));
        tree.remove(Path::new("/etc/hosts"), 5);
        assert_eq!(size(&tree, &home, "a"), before - large - tiny);
    }

    #[test]
    fn app_inventory_reads_metadata_and_measures_exact_caches() {
        let home = fixture_home();
        let mut found = Vec::new();
        let mut errors = Vec::new();
        collect_apps(&home.join("Applications"), 0, &mut found, &mut errors);
        let apps = describe_apps(found, &home, &go());
        assert_eq!(apps.len(), 1, "errors: {errors:?}");
        assert_eq!(apps[0].name, "Example");
        assert_eq!(apps[0].bundle_id.as_deref(), Some("com.example.alpha"));
        assert!(apps[0].identity.is_some() && apps[0].complete);
        assert_eq!(apps[0].bytes, du_bytes(&apps[0].path));
        assert!(is_safe_app_path(&apps[0].path, &home));
        let cache = home.join("Library/Caches/com.example.alpha");
        assert_eq!(apps[0].related.len(), 1);
        assert_eq!(apps[0].related[0].path, cache);
        assert_eq!(apps[0].related[0].bytes, du_bytes(&cache));
        assert!(apps[0].related[0].identity.is_some());
        let data: Vec<_> = apps[0].data.iter().map(|data| data.path.clone()).collect();
        assert_eq!(
            data,
            [
                home.join("Library/Application Support/com.example.alpha"),
                home.join("Library/Preferences/com.example.alpha.plist"),
            ]
        );
        assert!(apps[0]
            .data
            .iter()
            .all(|data| data.bytes == du_bytes(&data.path)));
        assert!(!apps[0].include_data, "app data starts unticked");
    }

    #[test]
    fn an_iphone_app_shows_the_details_of_the_app_it_wraps() {
        let home = fresh_scratch("wrapped-app");
        let app = home.join("Applications/Reader.app");
        let wrapped = app.join("Wrapper/ReaderPad.app");
        fs::create_dir_all(&wrapped).unwrap();
        std::os::unix::fs::symlink("Wrapper/ReaderPad.app", app.join("WrappedBundle")).unwrap();
        fs::write(
            wrapped.join("Info.plist"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>com.example.reader</string>\
             <key>CFBundleShortVersionString</key><string>4.2</string>\
             </dict></plist>",
        )
        .unwrap();
        let apps = describe_apps(vec![app], &home, &go());
        assert_eq!(apps[0].bundle_id.as_deref(), Some("com.example.reader"));
        assert_eq!(apps[0].version.as_deref(), Some("4.2"));
    }

    #[test]
    fn app_data_guard_accepts_only_the_exact_names() {
        let home = fixture_home();
        let id = "com.example.alpha";
        assert!(is_safe_app_data_path(
            &home.join("Library/Preferences/com.example.alpha.plist"),
            &home,
            id
        ));
        for rejected in [
            "Library/Preferences/com.example.beta.plist",
            "Library/Preferences",
            "Library/Application Support/com.example.alpha/data.bin",
            "Library/Saved Application State/com.example.alpha.savedState",
            "Library/Caches/com.example.alpha",
        ] {
            assert!(
                !is_safe_app_data_path(&home.join(rejected), &home, id),
                "{rejected}"
            );
        }
        assert!(!is_safe_app_data_path(
            &home.join("Library/Application Support/../Preferences"),
            &home,
            "../Preferences"
        ));
    }

    #[test]
    fn bundle_ids_must_be_one_plain_component() {
        assert!(is_safe_bundle_id("com.example.app"));
        for bad in ["", ".", "..", "../x", "a/b", "/abs", ".hidden", "a\nb"] {
            assert!(!is_safe_bundle_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn installer_scan_finds_images_and_bundle_packages_two_levels_deep_only() {
        let home = fixture_home();
        let result = scan_installers_in(&home, &home.join("Applications"), &go());
        let mut names: Vec<_> = result.items.iter().map(|item| item.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["Bundle.mpkg", "Setup.dmg", "Tool.PKG", "Xcode.xip"],
            "{result:?}"
        );
        for item in &result.items {
            assert_eq!(item.bytes, du_bytes(&item.path));
        }
        assert!(result
            .items
            .iter()
            .all(|item| !item.selected && item.identity.is_some()));
        assert!(result.errors.is_empty());
    }

    #[test]
    fn installer_guard_accepts_found_files_and_rejects_everything_else() {
        let home = fixture_home();
        for accepted in [
            "Downloads/Setup.dmg",
            "Downloads/sub/Tool.PKG",
            "Downloads/Bundle.mpkg",
        ] {
            assert!(
                is_safe_installer_path(&home.join(accepted), &home),
                "{accepted}"
            );
        }
        for rejected in [
            "Downloads/sub/deeper/TooDeep.iso",
            "Downloads/Link.dmg",
            "Downloads/readme.txt",
            "Downloads/missing.dmg",
            "Downloads/../Downloads/Setup.dmg",
            "Downloads/Folder.dmg",
            "Library/Caches/com.example.alpha",
        ] {
            assert!(
                !is_safe_installer_path(&home.join(rejected), &home),
                "{rejected}"
            );
        }
    }

    #[test]
    fn installer_guard_refuses_a_protected_folder_reached_through_a_symlinked_root() {
        let home = fresh_scratch("installers-protected");
        fs::create_dir_all(home.join("Desktop")).unwrap();
        fs::write(home.join("Desktop/Setup.dmg"), b"image").unwrap();
        assert!(is_safe_installer_path(
            &home.join("Desktop/Setup.dmg"),
            &home
        ));
        fs::create_dir_all(home.join(".ssh")).unwrap();
        fs::write(home.join(".ssh/Keys.dmg"), b"image").unwrap();
        std::os::unix::fs::symlink(home.join(".ssh"), home.join("Downloads")).unwrap();
        assert!(!is_safe_installer_path(
            &home.join("Downloads/Keys.dmg"),
            &home
        ));
    }

    #[test]
    fn installer_scan_lists_ipsw_files_and_install_macos_apps_but_not_other_apps() {
        let root = fresh_scratch("installers-macos");
        let home = root.join("home");
        let applications = root.join("Applications");
        for folder in [
            "home/Applications/Install macOS Sonoma.app/Contents",
            "home/Applications/Utilities/Install macOS Deep.app/Contents",
            "home/Applications/Editor.app/Contents",
            "home/Downloads/Install macOS Tahoe.app/Contents",
            "home/Downloads/Normal.app/Contents",
            "home/Downloads/sub",
            "Applications/Install macOS Sequoia.app/Contents",
            "Applications/Install Something.app/Contents",
            "Applications/Install macOS Inner.dmg.app/Contents",
            "Applications/Normal.app/Contents",
        ] {
            fs::create_dir_all(root.join(folder)).unwrap();
        }
        for file in [
            "home/Downloads/iPhone.ipsw",
            "home/Downloads/sub/Mac.IPSW",
            "home/Downloads/Normal.app/Contents/Hidden.ipsw",
            "home/Downloads/Install macOS File.app",
            "Applications/Normal.app/Contents/Inside.ipsw",
        ] {
            fs::write(root.join(file), "x").unwrap();
        }
        let result = scan_installers_in(&home, &applications, &go());
        let mut names: Vec<_> = result.items.iter().map(|item| item.name.as_str()).collect();
        names.sort_unstable();
        assert_eq!(
            names,
            [
                "Install macOS Inner.dmg.app",
                "Install macOS Sequoia.app",
                "Install macOS Sonoma.app",
                "Install macOS Tahoe.app",
                "Mac.IPSW",
                "iPhone.ipsw",
            ],
            "{result:?}"
        );
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        for item in &result.items {
            assert!(
                is_safe_installer_path_in(&item.path, &home, &applications),
                "{}",
                item.path.display()
            );
            assert_eq!(item.bytes, du_bytes(&item.path));
        }
        for rejected in [
            "Applications/Normal.app",
            "Applications/Install Something.app",
            "Applications/Normal.app/Contents/Inside.ipsw",
            "home/Applications/Editor.app",
            "home/Applications/Utilities/Install macOS Deep.app",
            "home/Downloads/Normal.app",
            "home/Downloads/Normal.app/Contents/Hidden.ipsw",
            "home/Downloads/Install macOS File.app",
            "Applications/Missing.ipsw",
        ] {
            assert!(
                !is_safe_installer_path_in(&root.join(rejected), &home, &applications),
                "{rejected}"
            );
        }
    }

    #[test]
    fn analyzer_protects_home_structure_and_credentials() {
        let home = fixture_home();
        for protected in ["", "Library", "Downloads", "Desktop", ".ssh/id_ed25519"] {
            assert!(
                is_protected_disk_path(&home.join(protected), &home),
                "{protected}"
            );
        }
        assert!(is_protected_disk_path(
            &home.join("Library/Keychains/placeholder"),
            &home
        ));
        // Case-insensitive volumes resolve differently cased names to the same folder.
        assert!(is_protected_disk_path(
            &home.join("library/keychains/placeholder"),
            &home
        ));
        assert!(is_protected_disk_path(&home.join("LIBRARY"), &home));
        assert!(is_protected_disk_path(Path::new("/etc/hosts"), &home));
        assert!(is_protected_disk_path(Path::new("/"), &home));
        assert!(!is_protected_disk_path(
            &home.join("Downloads/Setup.dmg"),
            &home
        ));
        assert!(!is_protected_disk_path(
            &home.join("Library/Caches/com.example.alpha"),
            &home
        ));
    }

    #[test]
    fn analyzer_protects_shell_startup_files() {
        let home = fixture_home();
        for name in [
            ".zshenv",
            ".zprofile",
            ".zshrc",
            ".zlogin",
            ".zlogout",
            ".bash_profile",
            ".bash_login",
            ".bash_logout",
            ".bashrc",
            ".profile",
        ] {
            assert!(is_protected_disk_path(&home.join(name), &home), "{name}");
            assert!(
                !is_protected_disk_path(&home.join("Downloads").join(name), &home),
                "Downloads/{name}"
            );
        }
    }

    #[test]
    fn analyzer_protects_the_folders_that_macos_keeps_in_the_home_library() {
        let home = fresh_scratch("protected-library");
        let drive = "Library/Mobile Documents/com~apple~CloudDocs";
        fs::create_dir_all(home.join(drive)).unwrap();
        fs::create_dir_all(home.join("Library/Mail")).unwrap();
        for protected in [
            "Library/Mail",
            "Library/Messages",
            "Library/Application Support",
            "Library/Mobile Documents",
            "LIBRARY/mail",
            drive,
            "Library/Mobile Documents/com~apple~Pages",
        ] {
            assert!(
                is_protected_disk_path(&home.join(protected), &home),
                "{protected}"
            );
        }
        for movable in [
            "Library/Mail/old-export.mbox".to_string(),
            format!("{drive}/old-installer.dmg"),
        ] {
            assert!(
                !is_protected_disk_path(&home.join(&movable), &home),
                "{movable}"
            );
        }
    }

    #[test]
    fn outside_home_only_items_inside_shared_areas_can_move() {
        let home = fixture_home();
        for movable in [
            "/Applications/Example.app",
            "/Library/Caches/com.example.alpha",
            "/Users/Shared/old-installer.dmg",
            "/library/caches/Com.Example.Alpha",
        ] {
            assert!(
                !is_protected_disk_path(Path::new(movable), &home),
                "{movable}"
            );
        }
        for protected in [
            "/Applications",
            "/Applications/Utilities",
            "/Library",
            "/Library/Caches",
            "/Library/Keychains/System.keychain",
            "/LIBRARY/KEYCHAINS/System.keychain",
            "/Library/Preferences/com.example.plist",
            "/Library/LaunchDaemons/com.example.plist",
            "/Library/LaunchAgents/com.example.plist",
            "/Library/Security/item",
            "/Library/Apple/item",
            "/Library/Caches/missing-folder/item",
            "/System/Library/CoreServices",
            "/usr/bin/true",
            "/usr/local",
            "/private/etc/hosts",
            "/private/var/db/item",
            "/Users",
            "/Users/Shared",
            "/Users/someone-else",
            "/Users/someone-else/Documents",
            "/Volumes",
            "/Applications/../System/Library",
        ] {
            assert!(
                is_protected_disk_path(Path::new(protected), &home),
                "{protected}"
            );
        }
    }

    #[test]
    fn a_link_out_of_the_home_folder_does_not_carry_its_permission_along() {
        let home = fs::canonicalize(scratch("guard-home")).unwrap();
        fs::create_dir_all(home.join("real")).unwrap();
        if fs::symlink_metadata(home.join("system")).is_err() {
            std::os::unix::fs::symlink("/System", home.join("system")).unwrap();
        }
        assert!(!is_protected_disk_path(&home.join("real/file"), &home));
        assert!(is_protected_disk_path(&home.join("system/Library"), &home));
    }

    #[test]
    fn app_guard_rejects_non_apps_and_paths_outside_application_roots() {
        let home = fixture_home();
        assert!(!is_safe_app_path(Path::new("/etc/hosts"), &home));
        assert!(!is_safe_app_path(&home.join("Library/Fake.app"), &home));
        assert!(!is_safe_app_path(
            Path::new("/Applications/Missing.app"),
            &home
        ));
    }

    #[test]
    fn large_file_search_skips_library_apps_and_respects_size_and_age() {
        let home = fixture_home();
        let result = scan_large_files(&home, 1, Duration::ZERO, &go());
        let paths: Vec<_> = result.items.iter().map(|item| item.path.clone()).collect();
        assert!(paths.contains(&home.join("Downloads/Setup.dmg")));
        assert!(paths.contains(&home.join("Documents/proj/target/debug/out.bin")));
        for path in &paths {
            let relative = path.strip_prefix(&home).unwrap();
            assert!(!relative.starts_with("Library"), "{}", path.display());
            assert!(
                !path
                    .components()
                    .any(|c| c.as_os_str().to_string_lossy().ends_with(".app")),
                "{}",
                path.display()
            );
            assert!(is_safe_large_file_path(path, &home), "{}", path.display());
        }
        assert!(result
            .items
            .iter()
            .all(|item| item.category == CleanCategory::LargeFile));
        let none = scan_large_files(&home, LARGE_FILE_BYTES, Duration::ZERO, &go());
        assert!(none.items.is_empty());
        let too_new = scan_large_files(&home, 1, Duration::from_secs(100 * 365 * 86_400), &go());
        assert!(too_new.items.is_empty());
    }

    #[test]
    fn large_file_guard_rejects_library_trash_protected_and_folders() {
        let home = fixture_home();
        for rejected in [
            "Library/Caches/com.example.alpha/cache.bin",
            "library/logs/example.log",
            ".ssh/id_ed25519",
            "Downloads",
            "Downloads/sub",
            "Downloads/missing.bin",
        ] {
            assert!(
                !is_safe_large_file_path(&home.join(rejected), &home),
                "{rejected}"
            );
        }
        assert!(!is_safe_large_file_path(Path::new("/etc/hosts"), &home));
        assert!(!is_safe_large_file_path(
            &home.join("Downloads/../Downloads/Setup.dmg"),
            &home
        ));
    }

    #[test]
    fn searches_report_a_folder_that_vanishes_before_enumeration() {
        let home = fresh_scratch("partial-search");
        let directory = home.join("Documents");
        fs::create_dir(&directory).unwrap();
        let mut errors = Vec::new();
        search_home(&home, &go(), None, &mut errors, &|entry| {
            if entry.path() == directory {
                fs::rename(&directory, home.join(".aside")).unwrap();
            }
            false
        });
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains(directory.to_string_lossy().as_ref()));
    }

    #[test]
    fn build_folder_search_needs_the_tool_markers() {
        let home = fixture_home();
        let result = scan_build_folders(&home, &go());
        let mut paths: Vec<_> = result
            .items
            .iter()
            .map(|item| item.path.strip_prefix(&home).unwrap().to_path_buf())
            .collect();
        paths.sort();
        assert_eq!(
            paths,
            [
                PathBuf::from("Documents/proj/target"),
                PathBuf::from("Documents/web/node_modules")
            ]
        );
        for item in &result.items {
            assert_eq!(item.bytes, du_bytes(&item.path));
            assert!(is_safe_build_folder_path(&item.path, &home));
        }
        for rejected in [
            "Documents/fake/target",
            "Documents/loose/node_modules",
            "Documents/proj",
            "Library/Caches/com.example.alpha",
        ] {
            assert!(
                !is_safe_build_folder_path(&home.join(rejected), &home),
                "{rejected}"
            );
        }
    }

    #[test]
    fn build_folder_search_stays_in_projects_and_skips_folders_in_use() {
        let home = fresh_scratch("build-folders-projects");
        let plant_tagged_target = |project: &str| {
            let target = home.join(project).join("target");
            fs::create_dir_all(&target).unwrap();
            fs::write(target.join("CACHEDIR.TAG"), "tag").unwrap();
            target
        };
        let plant_cargo_target = |project: &str| {
            let target = plant_tagged_target(project);
            fs::write(home.join(project).join("Cargo.toml"), "").unwrap();
            target
        };
        let idle = plant_cargo_target("Documents/idle");
        let busy = plant_cargo_target("Documents/busy");
        let refused = [
            busy.clone(),
            plant_cargo_target(".config/tools/guard"),
            plant_cargo_target("Documents/idle/.worktrees/one"),
            plant_cargo_target("Documents/idle/target.nosync/test-scratch/case"),
            plant_tagged_target("Documents/output"),
        ];
        fs::write(
            home.join("Documents/idle/target.nosync/.rustc_info.json"),
            "{}",
        )
        .unwrap();
        let processes = [ProcessInfo {
            pid: 7,
            ppid: 1,
            uid: 501,
            command: format!("{}/debug/server --port 1", busy.display()),
        }];

        let listed: Vec<_> = build_folders(&home, &go(), Some(&processes))
            .items
            .into_iter()
            .map(|item| item.path)
            .collect();
        assert_eq!(listed, std::slice::from_ref(&idle));
        assert!(is_movable_build_folder(&idle, &home, Some(&processes)));
        for path in &refused {
            assert!(
                !is_movable_build_folder(path, &home, Some(&processes)),
                "{}",
                path.display()
            );
        }
        assert!(is_movable_build_folder(&busy, &home, Some(&[])));

        assert!(build_folders(&home, &go(), None).items.is_empty());
        assert!(!is_movable_build_folder(&idle, &home, None));
    }

    #[test]
    #[ignore]
    fn live_build_folders_prints_what_can_move_and_moves_nothing() {
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let result = scan_build_folders(&home, &go());
        for item in &result.items {
            println!("{}\t{}", item.bytes, item.path.display());
        }
        for error in &result.errors {
            println!("error\t{error}");
        }
    }

    #[test]
    #[ignore]
    fn live_tree_prints_sizes_and_moves_nothing() {
        let roots = std::env::var_os("DASYPUS_BENCH_ROOTS").unwrap();
        for root in std::env::split_paths(&roots) {
            let control = go();
            let started = std::time::Instant::now();
            let tree = measure_tree(&root, &control).unwrap();
            let elapsed = started.elapsed();
            let listed = tree.list(&root, &root).unwrap();
            let total: u64 = listed.items.iter().map(|item| item.bytes).sum();
            println!(
                "{}\t{:.3} s\t{} entries\t{} folders and large files\t{total} bytes",
                root.display(),
                elapsed.as_secs_f64(),
                control.progress().checked,
                tree.nodes.len()
            );
            for item in &listed.items {
                println!("item\t{}\t{}\t{}", item.bytes, item.complete, item.name);
            }
        }
    }

    #[test]
    #[ignore]
    fn live_measure_prints_timing_and_moves_nothing() {
        let roots: Vec<PathBuf> = match std::env::var_os("DASYPUS_BENCH_ROOTS") {
            Some(list) => std::env::split_paths(&list).collect(),
            None => vec![PathBuf::from(std::env::var("HOME").unwrap())],
        };
        for run in 1..=4 {
            let control = go();
            let started = std::time::Instant::now();
            let sizes = measure_all(&roots, &control);
            let elapsed = started.elapsed();
            let entries = control.progress().checked;
            let bytes: u64 = sizes.iter().map(|size| size.bytes).sum();
            println!(
                "run {run}\t{:.3} s\t{entries} entries\t{:.0} entries/s\t{bytes} bytes",
                elapsed.as_secs_f64(),
                entries as f64 / elapsed.as_secs_f64()
            );
        }
    }

    fn symlinked_root_home(name: &str) -> PathBuf {
        let home = fresh_scratch(name);
        fs::create_dir_all(home.join("outside/victim/inner")).unwrap();
        fs::write(home.join("outside/victim/inner/data.bin"), "x").unwrap();
        home
    }

    #[test]
    fn cleanup_refuses_roots_that_are_symlinks() {
        let home = symlinked_root_home("cleanup-symlink-root");
        std::os::unix::fs::symlink(home.join("outside"), home.join(".cache")).unwrap();
        fs::create_dir_all(home.join("realdir/Caches/victim")).unwrap();
        std::os::unix::fs::symlink(home.join("realdir"), home.join("Library")).unwrap();
        std::os::unix::fs::symlink(home.join("outside"), home.join(".npm")).unwrap();

        assert!(!is_safe_cleanup_path(&home.join(".cache/victim"), &home));
        assert!(!is_safe_cleanup_path(
            &home.join("Library/Caches/victim"),
            &home
        ));
        let result = scan_cleanup(&home, &go());
        assert!(result.items.is_empty(), "{:?}", result.items);
    }

    #[test]
    fn cleanup_guard_refuses_protected_items() {
        let home = fresh_scratch("cleanup-protected");
        fs::create_dir_all(home.join("Library/Caches")).unwrap();
        assert!(!is_safe_cleanup_path(&home.join("Library/Caches"), &home));
        fs::create_dir_all(home.join(".cache/real")).unwrap();
        assert!(is_safe_cleanup_path(&home.join(".cache/real"), &home));
    }

    #[test]
    fn app_roots_that_are_symlinks_are_refused() {
        let home = fresh_scratch("apps-symlink-root");
        fs::create_dir_all(home.join("outside/Evil.app/Contents")).unwrap();
        std::os::unix::fs::symlink(home.join("outside"), home.join("Applications")).unwrap();
        assert!(!is_safe_app_path(
            &home.join("Applications/Evil.app"),
            &home
        ));
        let result = scan_apps(&home, &go());
        assert!(
            result.items.iter().all(|app| !app.path.starts_with(&home)),
            "{:?}",
            result.items
        );
    }

    #[test]
    fn installer_roots_that_are_symlinks_are_refused() {
        let home = fresh_scratch("installer-symlink-root");
        let applications = home.join("system-apps");
        fs::create_dir_all(&applications).unwrap();
        fs::create_dir_all(home.join("outside")).unwrap();
        fs::write(home.join("outside/Evil.dmg"), "x").unwrap();
        std::os::unix::fs::symlink(home.join("outside"), home.join("Downloads")).unwrap();
        assert!(!is_safe_installer_path_in(
            &home.join("Downloads/Evil.dmg"),
            &home,
            &applications
        ));
        let result = scan_installers_in(&home, &applications, &go());
        assert!(result.items.is_empty(), "{:?}", result.items);
    }

    #[test]
    fn apple_bundle_ids_get_no_extras_in_any_case() {
        for id in ["com.apple.Safari", "COM.APPLE.Safari", "Com.Apple.dt.Xcode"] {
            assert!(!is_safe_bundle_id(id), "{id}");
        }
        assert!(is_safe_bundle_id("com.applesauce.app"));
    }

    #[test]
    fn path_text_rejects_hidden_and_reordering_characters() {
        for hidden in [
            '\u{200B}', '\u{200D}', '\u{200F}', '\u{202A}', '\u{202E}', '\u{2060}', '\u{2064}',
            '\u{2066}', '\u{2069}', '\u{FEFF}', '\u{2028}', '\u{2029}', '\u{061C}',
        ] {
            let path = PathBuf::from(format!("/tmp/a{hidden}b"));
            assert!(!has_safe_path_text(&path), "{:04X}", hidden as u32);
        }
        assert!(has_safe_path_text(Path::new(
            "/tmp/plain \u{00E9}\u{1F600}"
        )));
    }

    const SMALL_PLIST: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>A</key><string>b</string></dict></plist>\n";

    #[test]
    fn with_plist_reads_only_small_regular_files() {
        let base = fresh_scratch("with-plist");
        let regular = base.join("regular.plist");
        fs::write(&regular, SMALL_PLIST).unwrap();
        assert_eq!(
            with_plist(&regular, |dictionary| plist_text(
                dictionary,
                ns_string!("A")
            ))
            .flatten(),
            Some("b".to_string())
        );

        let link = base.join("link.plist");
        std::os::unix::fs::symlink(&regular, &link).unwrap();
        assert!(with_plist(&link, |_| ()).is_none());

        let big = base.join("big.plist");
        let padding = " ".repeat(1_048_577);
        fs::write(&big, format!("{SMALL_PLIST}{padding}")).unwrap();
        assert!(with_plist(&big, |_| ()).is_none());

        let fifo = base.join("fifo.plist");
        if fs::symlink_metadata(&fifo).is_err() {
            let made = std::process::Command::new("/usr/bin/mkfifo")
                .arg(&fifo)
                .status()
                .unwrap();
            assert!(made.success());
        }
        assert!(with_plist(&fifo, |_| ()).is_none());
    }

    #[test]
    fn symlinked_apps_and_protected_large_files_are_excluded() {
        let home = fresh_scratch("symlink-app-and-protected-large");
        let apps = home.join("Applications");
        let target = home.join("Outside/Real.app");
        fs::create_dir_all(&apps).unwrap();
        fs::create_dir_all(target.join("Contents")).unwrap();
        let link = apps.join("Real.app");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let mut found = Vec::new();
        let mut errors = Vec::new();
        collect_apps(&apps, 1, &mut found, &mut errors);
        assert!(found.is_empty());
        assert!(!is_safe_app_path(&link, &home));

        let ssh = home.join(".ssh");
        fs::create_dir_all(&ssh).unwrap();
        let key = ssh.join("big_key");
        fs::write(&key, vec![b'a'; 8192]).unwrap();
        let result = scan_large_files(&home, 1, Duration::ZERO, &Control::default());
        assert!(result.items.iter().all(|item| item.path != key));
    }

    #[test]
    fn disk_tree_remove_re_sorts_children() {
        let root = fresh_scratch("disk-tree-resort");
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("big.bin"), vec![b'x'; 2_000_000]).unwrap();
        fs::write(b.join("mid.bin"), vec![b'y'; 1_500_000]).unwrap();

        let mut tree = measure_tree(&root, &Control::default()).unwrap();
        let before = tree.list(&root, &root).unwrap();
        assert_eq!(before.items[0].name, "a");

        tree.remove(&a.join("big.bin"), 2_000_000);
        let top_nested = tree.nested(0, &root, 1);
        assert_eq!(top_nested[0].name, "b");
    }
}
