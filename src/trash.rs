use crate::ai_leftovers::is_safe_ai_leftover_path;
use crate::drives::{has_trash, kept_inside, Drive};
use crate::duplicates::{is_safe_drive_duplicate, is_safe_duplicate};
use crate::leftovers::is_safe_leftover_path;
use crate::model::{AppItem, CleanCategory, CleanItem, DiskItem, OperationResult, RelatedPath};
use crate::scanner::{
    has_safe_path_text, identity_matches, is_idle_tool_cache, is_protected_disk_path,
    is_safe_app_data_path, is_safe_app_path, is_safe_build_folder_path, is_safe_cleanup_path,
    is_safe_drive_path, is_safe_installer_path, is_safe_large_file_path, item_identity,
};
use crate::terminal_chats::{is_safe_chat_path, Conversation};
use crate::virtual_machines::{is_safe_drive_vm_path, is_safe_vm_path};
use objc2_foundation::{NSFileManager, NSString, NSURL};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

fn passes_guard(item: &CleanItem, items: &[CleanItem], home: &Path) -> bool {
    match item.category {
        CleanCategory::Cache
        | CleanCategory::Log
        | CleanCategory::Temporary
        | CleanCategory::Developer => is_safe_cleanup_path(&item.path, home),
        CleanCategory::ToolCache => is_idle_tool_cache(
            &item.path,
            home,
            crate::system::running_processes().as_deref(),
        ),
        CleanCategory::Installer => is_safe_installer_path(&item.path, home),
        CleanCategory::LargeFile => {
            is_safe_large_file_path(&item.path, home) && is_unchanged_since_scan(item)
        }
        CleanCategory::BuildFolder => is_safe_build_folder_path(&item.path, home),
        CleanCategory::LaunchItem | CleanCategory::Leftover => {
            is_safe_leftover_path(&item.path, item.category, home)
        }
        CleanCategory::AiCache | CleanCategory::AiAppData => {
            is_safe_ai_leftover_path(&item.path, item.category, home)
        }
        CleanCategory::TerminalChat => is_safe_chat_path(&item.path, home),
        CleanCategory::VirtualMachine | CleanCategory::Simulator => {
            is_safe_vm_path(&item.path, item.category, home)
        }
        CleanCategory::Duplicate => is_safe_duplicate(item, items, home),
        CleanCategory::ContainerData | CleanCategory::KeptCopy | CleanCategory::AiCacheInUse => {
            false
        }
    }
}

fn is_unchanged_since_scan(item: &CleanItem) -> bool {
    let now = fs::symlink_metadata(&item.path).and_then(|metadata| metadata.modified());
    item.modified.is_some() && now.ok() == item.modified
}

/// Moves the selected list items to Trash. Each item must still pass its
/// category's guard and match the identity recorded by the scan.
pub fn trash_items(items: &[CleanItem], home: &Path) -> OperationResult {
    trash_items_with(items, home, &mut MacOs)
}

fn trash_items_with(items: &[CleanItem], home: &Path, mover: &mut impl Mover) -> OperationResult {
    trash_admitted(
        items,
        |item| passes_guard(item, items, home),
        mover,
        || None,
    )
}

/// Moves the selected items of a list that was scanned on `drive` to that
/// drive's Trash. Each item must still pass the guard for a drive and match
/// its identity, and the same drive must still be connected.
pub fn trash_drive_items(items: &[CleanItem], drive: &Drive, home: &Path) -> OperationResult {
    trash_drive_items_with(items, drive, home, &mut MacOs)
}

fn trash_drive_items_with(
    items: &[CleanItem],
    drive: &Drive,
    home: &Path,
    mover: &mut impl Mover,
) -> OperationResult {
    trash_admitted(
        items,
        |item| passes_drive_guard(item, items, drive, home),
        mover,
        || drive.refusal(),
    )
}

fn passes_drive_guard(item: &CleanItem, items: &[CleanItem], drive: &Drive, home: &Path) -> bool {
    match item.category {
        CleanCategory::Duplicate => is_safe_drive_duplicate(item, items, drive, home),
        CleanCategory::VirtualMachine => is_safe_drive_vm_path(&item.path, drive, home),
        CleanCategory::LargeFile if !is_unchanged_since_scan(item) => false,
        category => is_safe_drive_path(&item.path, category, drive, home),
    }
}

fn trash_admitted(
    items: &[CleanItem],
    passes: impl Fn(&CleanItem) -> bool,
    mover: &mut impl Mover,
    refusal: impl Fn() -> Option<String>,
) -> OperationResult {
    let admitted = |item: &CleanItem| {
        refusal().is_none() && passes(item) && identity_matches(&item.path, item.identity)
    };
    let changed = |item: &CleanItem| {
        let reason = refusal().unwrap_or_else(|| "path changed or failed protection".to_string());
        format!("{}: {reason}", item.path.display())
    };
    let mut result = OperationResult::default();
    let mut held = Vec::new();
    for item in items.iter().filter(|item| item.selected) {
        if !admitted(item) {
            result.failures.push(changed(item));
            continue;
        }
        if let Direct::Refused(refusal) = move_directly(&item.path, item.bytes, mover, &mut result)
        {
            held.push(Held::of(item, &item.path, item.bytes, refusal));
        }
    }
    send_to_finder(
        held,
        |item, result| {
            let again = admitted(item);
            if !again {
                result.failures.push(changed(item));
            }
            again
        },
        &refusal,
        mover,
        &mut result,
    );
    result
}

/// Moves every path of each ticked, movable conversation to the Trash
/// through the reviewed move path, side paths first and the main path last.
pub fn trash_conversations(conversations: &[Conversation], home: &Path) -> OperationResult {
    let items: Vec<CleanItem> = conversations
        .iter()
        .filter(|conversation| conversation.selected && conversation.can_move())
        .flat_map(|conversation| conversation.paths.iter().cloned())
        .map(|mut item| {
            item.selected = true;
            item
        })
        .collect();
    trash_items(&items, home)
}

/// Moves the selected apps to Trash, each with the paths `related_app_data` lists for it.
/// An app that changed since the scan, or Dasypus itself, stays.
pub fn trash_apps(apps: &[AppItem], home: &Path) -> OperationResult {
    trash_apps_with(apps, home, std::env::current_exe().ok(), &mut MacOs)
}

fn is_running_bundle(executable: &Path, bundle: &Path) -> bool {
    let exe = fs::canonicalize(executable).unwrap_or_else(|_| executable.to_path_buf());
    let app = fs::canonicalize(bundle).unwrap_or_else(|_| bundle.to_path_buf());
    match (exe.to_str(), app.to_str()) {
        (Some(exe), Some(app)) => {
            Path::new(&exe.to_lowercase()).starts_with(Path::new(&app.to_lowercase()))
        }
        _ => exe.starts_with(&app),
    }
}

fn trash_apps_with(
    apps: &[AppItem],
    home: &Path,
    current_executable: Option<PathBuf>,
    mover: &mut impl Mover,
) -> OperationResult {
    let admitted = |app: &AppItem| {
        is_safe_app_path(&app.path, home) && identity_matches(&app.path, app.identity)
    };
    let changed =
        |app: &AppItem| format!("{}: path changed or failed protection", app.path.display());
    let mut result = OperationResult::default();
    let mut held_apps = Vec::new();
    let mut moved_apps = Vec::new();
    for app in apps.iter().filter(|app| app.selected) {
        if !admitted(app) {
            result.failures.push(changed(app));
            continue;
        }
        if current_executable
            .as_ref()
            .is_some_and(|executable| is_running_bundle(executable, &app.path))
        {
            result
                .failures
                .push(format!("{}: Dasypus cannot uninstall itself", app.name));
            continue;
        }

        match move_directly(&app.path, app.bytes, mover, &mut result) {
            Direct::Moved => moved_apps.push(app),
            Direct::Refused(refusal) => {
                held_apps.push(Held::of(app, &app.path, app.bytes, refusal));
            }
            Direct::Failed => {}
        }
    }
    let moved_by_finder = send_to_finder(
        held_apps,
        |app, result| {
            let again = admitted(app);
            if !again {
                result.failures.push(changed(app));
            }
            again
        },
        &|| None,
        mover,
        &mut result,
    );
    moved_apps.extend(moved_by_finder);
    let moved: HashSet<_> = moved_apps.iter().map(|app| &app.path).collect();
    let retained: HashSet<_> = apps
        .iter()
        .filter(|app| !moved.contains(&app.path))
        .filter_map(data_owner)
        .collect();
    let mut held_related = Vec::new();
    let mut scheduled = HashSet::new();
    for app in moved_apps {
        let Some(bundle_id) = app.bundle_id.as_deref() else {
            continue;
        };
        if data_owner(app).is_some_and(|owner| retained.contains(&owner)) {
            result.notes.push(format!(
                "Kept caches and app data for {bundle_id}: another installed copy uses them."
            ));
            continue;
        }
        for entry in app_data_paths(app) {
            if scheduled.insert(&entry.path) {
                move_related(
                    entry,
                    bundle_id,
                    home,
                    mover,
                    &mut result,
                    &mut held_related,
                );
            }
        }
    }
    send_to_finder(
        held_related,
        |(entry, bundle_id), result| match related_step(entry, home, bundle_id) {
            RelatedStep::Gone => false,
            RelatedStep::Refused => {
                result.failures.push(related_changed(entry));
                false
            }
            RelatedStep::Move => true,
        },
        &|| None,
        mover,
        &mut result,
    );
    result
}

fn move_related<'a>(
    entry: &RelatedPath,
    bundle_id: &'a str,
    home: &Path,
    mover: &mut impl Mover,
    result: &mut OperationResult,
    held: &mut Vec<Held<(RelatedPath, &'a str)>>,
) {
    match related_step(entry, home, bundle_id) {
        RelatedStep::Gone => {}
        RelatedStep::Refused => result.failures.push(related_changed(entry)),
        RelatedStep::Move => {
            if let Direct::Refused(refusal) = move_directly(&entry.path, entry.bytes, mover, result)
            {
                held.push(Held {
                    path: entry.path.clone(),
                    bytes: entry.bytes,
                    refusal,
                    key: (entry.clone(), bundle_id),
                });
            }
        }
    }
}

fn related_changed(entry: &RelatedPath) -> String {
    format!(
        "{}: changed since the scan, so it stays",
        entry.path.display()
    )
}

#[derive(Debug, Eq, PartialEq)]
enum RelatedStep {
    Gone,
    Refused,
    Move,
}

fn related_step(entry: &RelatedPath, home: &Path, bundle_id: &str) -> RelatedStep {
    if fs::symlink_metadata(&entry.path).is_err() {
        return RelatedStep::Gone;
    }
    let guarded = is_safe_cleanup_path(&entry.path, home)
        || is_safe_app_data_path(&entry.path, home, bundle_id);
    if guarded && identity_matches(&entry.path, entry.identity) {
        RelatedStep::Move
    } else {
        RelatedStep::Refused
    }
}

/// What uninstalling an app would also move.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RelatedData {
    /// Scanned caches and logs, then app data when `include_data` is ticked.
    pub paths: Vec<RelatedPath>,
    /// True when another installed copy that is not selected uses the same
    /// bundle ID, so its caches and data stay.
    pub kept_shared: bool,
}

/// Lists exactly what `trash_apps` moves with `app`, so a preview and the
/// operation cannot disagree: the scanned caches and logs, plus the app data
/// when `include_data` is ticked. `apps` supplies the current selection.
/// Reads nothing from disk, so drawing code may call it every frame.
pub fn related_app_data(apps: &[AppItem], app: &AppItem) -> RelatedData {
    if app.bundle_id.is_none() {
        return RelatedData::default();
    }
    if has_unselected_sibling(apps, app) {
        return RelatedData {
            paths: Vec::new(),
            kept_shared: true,
        };
    }
    RelatedData {
        paths: app_data_paths(app).cloned().collect(),
        kept_shared: false,
    }
}

fn app_data_paths(app: &AppItem) -> impl Iterator<Item = &RelatedPath> {
    let data: &[RelatedPath] = if app.include_data { &app.data } else { &[] };
    app.related.iter().chain(data)
}

/// Moves each of `items` to Trash. An item must sit directly in `analyzed_root`, not be protected, and match its scanned identity.
/// `drive` is the drive that held the folder when it was opened; it must still be connected.
pub fn trash_disk_items(
    items: &[DiskItem],
    analyzed_root: &Path,
    drive: Option<&Drive>,
    home: &Path,
) -> OperationResult {
    trash_disk_items_with(items, analyzed_root, drive, home, &mut MacOs)
}

fn trash_disk_items_with(
    items: &[DiskItem],
    analyzed_root: &Path,
    drive: Option<&Drive>,
    home: &Path,
    mover: &mut impl Mover,
) -> OperationResult {
    let mut result = OperationResult::default();
    let mut held = Vec::new();
    for item in items {
        if let Some(refusal) = disk_refusal(item, analyzed_root, drive, home) {
            result.failures.push(refusal);
            continue;
        }
        if let Direct::Refused(refusal) = move_directly(&item.path, item.bytes, mover, &mut result)
        {
            held.push(Held::of(item, &item.path, item.bytes, refusal));
        }
    }
    send_to_finder(
        held,
        |item, result| match disk_refusal(item, analyzed_root, drive, home) {
            Some(refusal) => {
                result.failures.push(refusal);
                false
            }
            None => true,
        },
        &|| drive.and_then(Drive::refusal),
        mover,
        &mut result,
    );
    result
}

fn disk_refusal(
    item: &DiskItem,
    analyzed_root: &Path,
    drive: Option<&Drive>,
    home: &Path,
) -> Option<String> {
    if let Some(reason) = drive.and_then(Drive::refusal) {
        return Some(format!("{}: {reason}", item.path.display()));
    }
    if is_protected_disk_path(&item.path, home) {
        return Some(format!(
            "{}: protected; Dasypus does not move it",
            item.path.display()
        ));
    }
    if let Some(kept) = kept_inside(&item.path).filter(|_| item.is_directory) {
        return Some(format!("{}: {kept}", item.path.display()));
    }
    let valid = item.path.parent() == Some(analyzed_root)
        && item.path.file_name().is_some()
        && analyzed_root.is_absolute()
        && item.path.is_absolute()
        && identity_matches(&item.path, item.identity)
        && has_safe_path_text(&item.path);
    (!valid).then(|| {
        format!(
            "{}: path changed or is outside the analyzed folder",
            item.path.display()
        )
    })
}

fn has_unselected_sibling(apps: &[AppItem], app: &AppItem) -> bool {
    apps.iter().any(|other| {
        !other.selected && other.path != app.path && data_owner(other) == data_owner(app)
    })
}

fn data_owner(app: &AppItem) -> Option<String> {
    app.bundle_id.as_deref().map(str::to_lowercase)
}

trait Mover {
    fn trash_directly(&mut self, path: &Path) -> Result<(), (isize, String)>;
    fn has_trash(&self, path: &Path) -> bool;
    fn ask_finder(&mut self, paths: &[PathBuf]) -> String;
}

struct MacOs;

impl Mover for MacOs {
    fn has_trash(&self, path: &Path) -> bool {
        has_trash(path)
    }

    fn trash_directly(&mut self, path: &Path) -> Result<(), (isize, String)> {
        trash_directly(path)
    }

    fn ask_finder(&mut self, paths: &[PathBuf]) -> String {
        trash_with_finder(paths)
    }
}

enum Direct {
    Moved,
    Refused(String),
    Failed,
}

struct Held<T> {
    key: T,
    path: PathBuf,
    bytes: u64,
    refusal: String,
}

impl<T> Held<T> {
    fn of(key: T, path: &Path, bytes: u64, refusal: String) -> Self {
        Held {
            key,
            path: path.to_path_buf(),
            bytes,
            refusal,
        }
    }
}

fn record_moved(path: &Path, bytes: u64, result: &mut OperationResult) {
    result.moved += 1;
    result.moved_paths.push(path.to_path_buf());
    result.bytes = result.bytes.saturating_add(bytes);
}

fn move_directly(
    path: &Path,
    bytes: u64,
    mover: &mut impl Mover,
    result: &mut OperationResult,
) -> Direct {
    match mover.trash_directly(path) {
        Ok(()) => {
            record_moved(path, bytes, result);
            Direct::Moved
        }
        Err((NO_PERMISSION, message)) => Direct::Refused(message),
        Err((_, message)) => {
            result
                .failures
                .push(format!("{}: {message}", path.display()));
            Direct::Failed
        }
    }
}

fn send_to_finder<T>(
    held: Vec<Held<T>>,
    mut admitted_again: impl FnMut(&T, &mut OperationResult) -> bool,
    refusal: &dyn Fn() -> Option<String>,
    mover: &mut impl Mover,
    result: &mut OperationResult,
) -> Vec<T> {
    let held: Vec<Held<T>> = held
        .into_iter()
        .filter(|entry| {
            let is_link = fs::symlink_metadata(&entry.path)
                .is_ok_and(|metadata| metadata.file_type().is_symlink());
            if is_link {
                result.failures.push(format!(
                    "{}: {} Finder is not asked to move a link.",
                    entry.path.display(),
                    entry.refusal
                ));
            }
            if is_link || !admitted_again(&entry.key, result) {
                return false;
            }
            let has_trash = mover.has_trash(&entry.path);
            if !has_trash {
                result.failures.push(format!(
                    "{}: {} This drive has no Trash that Finder can use, so the item stays.",
                    entry.path.display(),
                    entry.refusal
                ));
            }
            has_trash
        })
        .collect();
    if held.is_empty() {
        return Vec::new();
    }
    let paths: Vec<PathBuf> = held.iter().map(|entry| entry.path.clone()).collect();
    let reason = mover.ask_finder(&paths);
    let reason = if reason.is_empty() {
        "the item is still in place".to_string()
    } else {
        reason
    };
    let mut moved = Vec::new();
    if let Some(refusal) = refusal() {
        result.failures.extend(held.iter().map(|entry| {
            format!(
                "{}: {refusal} Dasypus cannot tell whether Finder moved it.",
                entry.path.display()
            )
        }));
        return moved;
    }
    for entry in held {
        if fs::symlink_metadata(&entry.path)
            .is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound)
        {
            record_moved(&entry.path, entry.bytes, result);
            moved.push(entry.key);
        } else {
            result.failures.push(format!(
                "{}: {} Finder could not move it either: {reason}",
                entry.path.display(),
                entry.refusal
            ));
        }
    }
    moved
}

/// `NSFileWriteNoPermissionError`: macOS refused this app the move.
const NO_PERMISSION: isize = 513;

fn trash_directly(path: &Path) -> Result<(), (isize, String)> {
    let target = direct_target(path).map_err(|message| (0, message))?;
    objc2::rc::autoreleasepool(|_| {
        let path_string = NSString::from_str(&target.to_string_lossy());
        let url = NSURL::fileURLWithPath(&path_string);
        let manager = NSFileManager::defaultManager();
        manager
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| (error.code(), error.localizedDescription().to_string()))
    })
}

fn canonical_form(path: &Path) -> Option<PathBuf> {
    let parent = fs::canonicalize(path.parent()?).ok()?;
    Some(parent.join(path.file_name()?))
}

fn direct_target(path: &Path) -> Result<PathBuf, String> {
    let moved = || format!("{}: the path changed before the move", path.display());
    let canonical = canonical_form(path).ok_or_else(moved)?;
    match item_identity(path) {
        Some(identity) if item_identity(&canonical) == Some(identity) => Ok(canonical),
        _ => Err(moved()),
    }
}

fn finder_argument(path: &Path) -> Option<PathBuf> {
    canonical_form(path)
}

const FINDER_FILTER: [&str; 16] = [
    "on run argv",
    // Not "target": inside a Finder tell block that word is Finder's
    // own property, and the delete fails with -1728.
    "set reviewedItems to {}",
    "set keptPaths to {}",
    "repeat with argumentIndex from 1 to count of argv",
    "set argumentPath to item argumentIndex of argv",
    "try",
    "set reviewedAlias to (POSIX file argumentPath as alias)",
    "set aliasPath to POSIX path of reviewedAlias",
    "considering case",
    "if aliasPath is argumentPath or aliasPath is (argumentPath & \"/\") then",
    "set end of reviewedItems to reviewedAlias",
    "set end of keptPaths to argumentPath",
    "end if",
    "end considering",
    "end try",
    "end repeat",
];

const FINDER_DELETE: [&str; 2] = [
    "if reviewedItems is not {} then tell application \"Finder\" to delete reviewedItems",
    "end run",
];

/// Finder can move some items that macOS refuses Dasypus, such as files
/// in a folder that cloud sync manages, and it may ask for an administrator
/// password for items you do not own. All the items of one request go to
/// Finder in one `delete`, so that password is asked for once. Put Back still
/// works. The paths are arguments to the script, never part of its text. A
/// path that is already gone is skipped. macOS asks once whether Dasypus may
/// control Finder. Returns what the script wrote to standard error, or why
/// it could not start.
fn trash_with_finder(paths: &[PathBuf]) -> String {
    let arguments: Vec<PathBuf> = paths
        .iter()
        .filter_map(|path| finder_argument(path))
        .collect();
    if arguments.is_empty() {
        return String::new();
    }
    let output = std::process::Command::new("/usr/bin/osascript")
        .args(
            FINDER_FILTER
                .iter()
                .chain(FINDER_DELETE.iter())
                .flat_map(|line| ["-e", line]),
        )
        .args(&arguments)
        .output();
    finder_reason(output)
}

fn finder_reason(output: std::io::Result<std::process::Output>) -> String {
    match output {
        Ok(output) => String::from_utf8_lossy(&output.stderr).trim().to_string(),
        Err(error) => format!(
            "/usr/bin/osascript did not start ({error}), so Finder was not asked. Move the item to Trash in Finder yourself."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::item_identity;
    use crate::test_support::{fixture_home, fresh_scratch};
    use std::path::PathBuf;

    const REFUSAL: &str = "You don't have permission.";

    #[test]
    fn osascript_that_cannot_start_is_named_with_what_to_do() {
        let missing = std::process::Command::new("/nonexistent/osascript").output();
        let reason = finder_reason(missing);
        assert!(
            reason.starts_with("/usr/bin/osascript did not start (")
                && reason.ends_with("Move the item to Trash in Finder yourself."),
            "{reason}"
        );
    }

    #[derive(Default)]
    struct FakeMover {
        trash: PathBuf,
        refused: Vec<PathBuf>,
        replaced_when_refused: Vec<PathBuf>,
        finder_moves: Vec<PathBuf>,
        finder_reason: String,
        requests: Vec<Vec<PathBuf>>,
        thrown: usize,
        volume_has_no_trash: bool,
    }

    impl FakeMover {
        fn new(home: &Path) -> Self {
            let trash = home.join("FakeTrash");
            fs::create_dir_all(&trash).unwrap();
            FakeMover {
                trash,
                ..FakeMover::default()
            }
        }

        fn throw_away(&mut self, path: &Path) {
            self.thrown += 1;
            fs::rename(path, self.trash.join(self.thrown.to_string())).unwrap();
        }
    }

    impl Mover for FakeMover {
        fn has_trash(&self, _: &Path) -> bool {
            !self.volume_has_no_trash
        }

        fn trash_directly(&mut self, path: &Path) -> Result<(), (isize, String)> {
            if self.refused.iter().any(|refused| refused == path) {
                if self.replaced_when_refused.iter().any(|item| item == path) {
                    let replacement = path.with_extension("replacement");
                    fs::write(&replacement, "new").unwrap();
                    fs::rename(&replacement, path).unwrap();
                }
                return Err((NO_PERMISSION, REFUSAL.to_string()));
            }
            self.throw_away(path);
            Ok(())
        }

        fn ask_finder(&mut self, paths: &[PathBuf]) -> String {
            self.requests.push(paths.to_vec());
            for path in paths {
                if self.finder_moves.contains(path) {
                    self.throw_away(path);
                }
            }
            self.finder_reason.clone()
        }
    }

    fn cache_items(home: &Path, names: &[&str]) -> Vec<CleanItem> {
        let caches = home.join("Library/Caches");
        fs::create_dir_all(&caches).unwrap();
        names
            .iter()
            .map(|name| {
                let path = caches.join(name);
                fs::write(&path, name).unwrap();
                item(path, CleanCategory::Cache, true)
            })
            .collect()
    }

    fn paths(items: &[CleanItem]) -> Vec<PathBuf> {
        items.iter().map(|item| item.path.clone()).collect()
    }

    #[test]
    fn refused_items_go_to_finder_in_one_request() {
        let home = fresh_scratch("finder-one-request");
        let items = cache_items(&home, &["a", "b", "c"]);
        let mut mover = FakeMover::new(&home);
        mover.refused = paths(&items);
        mover.finder_moves = paths(&items);
        let result = trash_items_with(&items, &home, &mut mover);
        assert_eq!(mover.requests, vec![paths(&items)]);
        assert_eq!(result.moved, 3, "{:?}", result.failures);
        assert_eq!(result.moved_paths, paths(&items));
        assert_eq!(result.bytes, 30);
        assert!(result.failures.is_empty());
    }

    #[test]
    fn finder_results_follow_direct_moves_and_each_path_is_read_from_disk() {
        let home = fresh_scratch("finder-mixed");
        let items = cache_items(&home, &["direct1", "refused1", "direct2", "refused2"]);
        let mut mover = FakeMover::new(&home);
        mover.refused = vec![items[1].path.clone(), items[3].path.clone()];
        mover.finder_moves = vec![items[1].path.clone()];
        mover.finder_reason = "Finder got an error.".to_string();
        let result = trash_items_with(&items, &home, &mut mover);
        assert_eq!(mover.requests, vec![mover.refused.clone()]);
        assert_eq!(result.moved, 3);
        assert_eq!(
            result.moved_paths,
            vec![
                items[0].path.clone(),
                items[2].path.clone(),
                items[1].path.clone()
            ]
        );
        assert_eq!(result.bytes, 30);
        assert_eq!(
            result.failures,
            vec![format!(
                "{}: {REFUSAL} Finder could not move it either: Finder got an error.",
                items[3].path.display()
            )]
        );
        assert!(items[3].path.exists());
    }

    #[test]
    fn a_held_item_that_changed_is_not_sent_to_finder() {
        let home = fresh_scratch("finder-changed");
        let items = cache_items(&home, &["replaced", "kept"]);
        let mut mover = FakeMover::new(&home);
        mover.refused = paths(&items);
        mover.replaced_when_refused = vec![items[0].path.clone()];
        mover.finder_moves = paths(&items);
        let result = trash_items_with(&items, &home, &mut mover);
        assert_eq!(mover.requests, vec![vec![items[1].path.clone()]]);
        assert_eq!(result.moved_paths, vec![items[1].path.clone()]);
        assert_eq!(
            result.failures,
            vec![format!(
                "{}: path changed or failed protection",
                items[0].path.display()
            )]
        );
        assert_eq!(fs::read_to_string(&items[0].path).unwrap(), "new");
    }

    #[test]
    fn no_refusal_means_no_finder_request() {
        let home = fresh_scratch("finder-none");
        let items = cache_items(&home, &["a", "b"]);
        let mut mover = FakeMover::new(&home);
        let result = trash_items_with(&items, &home, &mut mover);
        assert!(mover.requests.is_empty());
        assert_eq!(result.moved_paths, paths(&items));
        assert!(result.failures.is_empty());
    }

    #[test]
    fn a_single_refused_item_keeps_the_old_result_shape() {
        let home = fresh_scratch("finder-single");
        let items = cache_items(&home, &["stuck", "moved"]);
        let mut mover = FakeMover::new(&home);
        mover.refused = vec![items[0].path.clone()];
        let result = trash_items_with(&items[..1], &home, &mut mover);
        assert_eq!(mover.requests, vec![vec![items[0].path.clone()]]);
        assert_eq!(result.moved, 0);
        assert_eq!(
            result.failures,
            vec![format!(
                "{}: {REFUSAL} Finder could not move it either: the item is still in place",
                items[0].path.display()
            )]
        );
        assert!(items[0].path.exists());

        let mut mover = FakeMover::new(&home);
        mover.refused = vec![items[1].path.clone()];
        mover.finder_moves = vec![items[1].path.clone()];
        let result = trash_items_with(&items[1..], &home, &mut mover);
        assert_eq!(mover.requests, vec![vec![items[1].path.clone()]]);
        assert_eq!(
            result,
            OperationResult {
                moved: 1,
                moved_paths: vec![items[1].path.clone()],
                bytes: 10,
                failures: Vec::new(),
                notes: Vec::new(),
            }
        );
    }

    #[test]
    fn app_data_moves_only_after_finder_moved_the_app() {
        let home = fresh_scratch("finder-apps");
        fs::create_dir_all(home.join("Applications")).unwrap();
        fs::create_dir_all(home.join("Library/Caches")).unwrap();
        let app = |name: &str, bundle_id: &str| {
            let path = home.join("Applications").join(format!("{name}.app"));
            fs::create_dir(&path).unwrap();
            let cache = home.join("Library/Caches").join(bundle_id);
            fs::write(&cache, bundle_id).unwrap();
            AppItem {
                name: name.to_string(),
                bundle_id: Some(bundle_id.to_string()),
                identity: item_identity(&path),
                path,
                bytes: 100,
                selected: true,
                related: vec![RelatedPath {
                    identity: item_identity(&cache),
                    path: cache,
                    bytes: 1,
                }],
                ..AppItem::default()
            }
        };
        let apps = [
            app("Alpha", "com.example.alpha"),
            app("Beta", "com.example.beta"),
        ];
        let (alpha_cache, beta_cache) = (
            apps[0].related[0].path.clone(),
            apps[1].related[0].path.clone(),
        );
        let mut mover = FakeMover::new(&home);
        mover.refused = vec![
            apps[0].path.clone(),
            apps[1].path.clone(),
            alpha_cache.clone(),
        ];
        mover.finder_moves = vec![apps[0].path.clone(), alpha_cache.clone()];
        let result = trash_apps_with(&apps, &home, None, &mut mover);
        assert_eq!(
            mover.requests,
            vec![
                vec![apps[0].path.clone(), apps[1].path.clone()],
                vec![alpha_cache.clone()],
            ]
        );
        assert_eq!(result.moved_paths, vec![apps[0].path.clone(), alpha_cache]);
        assert_eq!(result.bytes, 101);
        assert_eq!(result.failures.len(), 1, "{:?}", result.failures);
        assert!(result.failures[0].starts_with(&format!("{}: ", apps[1].path.display())));
        assert!(apps[1].path.exists());
        assert!(
            beta_cache.exists(),
            "data of an app that stayed is untouched"
        );
    }

    #[test]
    fn data_stays_while_a_copy_with_other_letter_case_in_its_bundle_id_is_installed() {
        let home = fresh_scratch("bundle-id-case");
        fs::create_dir_all(home.join("Applications/Copy")).unwrap();
        fs::create_dir_all(home.join("Library/Caches")).unwrap();
        let cache = home.join("Library/Caches/com.example.alpha");
        fs::write(&cache, "shared").unwrap();
        let app = |folder: &str, bundle_id: &str, selected: bool| {
            let path = home.join(folder).join("Alpha.app");
            fs::create_dir(&path).unwrap();
            AppItem {
                name: "Alpha".to_string(),
                bundle_id: Some(bundle_id.to_string()),
                identity: item_identity(&path),
                path,
                selected,
                related: vec![RelatedPath {
                    identity: item_identity(&cache),
                    path: cache.clone(),
                    bytes: 6,
                }],
                ..AppItem::default()
            }
        };
        let apps = [
            app("Applications", "com.example.alpha", true),
            app("Applications/Copy", "com.Example.Alpha", false),
        ];
        let mut mover = FakeMover::new(&home);
        let result = trash_apps_with(&apps, &home, None, &mut mover);
        assert_eq!(result.moved_paths, [apps[0].path.clone()]);
        assert_eq!(
            result.notes,
            ["Kept caches and app data for com.example.alpha: another installed copy uses them."]
        );
        assert!(cache.exists());
    }

    #[test]
    fn refused_disk_items_go_to_finder_together() {
        let home = fresh_scratch("finder-disk");
        let folder = home.join("analyzed");
        fs::create_dir(&folder).unwrap();
        let items: Vec<DiskItem> = ["one.bin", "two.bin"]
            .iter()
            .map(|name| {
                let path = folder.join(name);
                fs::write(&path, name).unwrap();
                DiskItem {
                    name: name.to_string(),
                    identity: item_identity(&path),
                    path,
                    bytes: 1,
                    is_directory: false,
                    complete: true,
                    modified: None,
                    selected: true,
                    protected: false,
                    nested: Vec::new(),
                }
            })
            .collect();
        let all: Vec<PathBuf> = items.iter().map(|item| item.path.clone()).collect();
        let mut mover = FakeMover::new(&home);
        mover.refused = all.clone();
        mover.finder_moves = all.clone();
        let result = trash_disk_items_with(&items, &folder, None, &home, &mut mover);
        assert_eq!(mover.requests, vec![all.clone()]);
        assert_eq!(result.moved_paths, all);
        assert!(result.failures.is_empty(), "{:?}", result.failures);
    }

    #[test]
    fn finder_never_gets_an_item_from_a_volume_without_a_trash() {
        let home = fresh_scratch("no-volume-trash");
        let path = home.join("Tool.dmg");
        fs::write(&path, "tool").unwrap();
        let mut mover = FakeMover::new(&home);
        mover.refused = vec![path.clone()];
        mover.finder_moves = vec![path.clone()];
        mover.volume_has_no_trash = true;
        let items = [item(path.clone(), CleanCategory::Installer, true)];
        let result = trash_admitted(&items, |_| true, &mut mover, || None);
        assert_eq!(mover.requests, Vec::<Vec<PathBuf>>::new());
        assert_eq!(result.moved, 0);
        assert!(
            result.failures[0].contains("has no Trash that Finder can use"),
            "{:?}",
            result.failures
        );
        assert!(path.exists());
    }

    #[test]
    fn nothing_counts_as_moved_when_the_drive_leaves_while_finder_works() {
        let home = fresh_scratch("drive-leaves-finder");
        let path = home.join("Tool.dmg");
        fs::write(&path, "tool").unwrap();
        let mut mover = FakeMover::new(&home);
        mover.refused = vec![path.clone()];
        mover.finder_moves = vec![path.clone()];
        let items = [item(path.clone(), CleanCategory::Installer, true)];
        let refusal = || (!path.exists()).then(|| "Work is gone.".to_string());
        let result = trash_admitted(&items, |_| true, &mut mover, refusal);
        assert_eq!(mover.requests.len(), 1);
        assert_eq!((result.moved, result.bytes), (0, 0));
        assert!(
            result.failures[0].contains("Work is gone. Dasypus cannot tell"),
            "{:?}",
            result.failures
        );
    }

    #[test]
    fn a_drive_that_left_before_finder_was_asked_is_the_reason() {
        let home = fresh_scratch("drive-left-before-finder");
        let path = home.join("Tool.dmg");
        fs::write(&path, "tool").unwrap();
        let mut mover = FakeMover::new(&home);
        mover.refused = vec![path.clone()];
        mover.volume_has_no_trash = true;
        let items = [item(path, CleanCategory::Installer, true)];
        let checks = std::cell::Cell::new(0);
        let refusal = || {
            checks.set(checks.get() + 1);
            (checks.get() > 1).then(|| "Work is gone.".to_string())
        };
        let result = trash_admitted(&items, |_| true, &mut mover, refusal);
        assert_eq!(result.failures.len(), 1);
        assert!(
            result.failures[0].ends_with("Work is gone."),
            "{:?}",
            result.failures
        );
    }

    fn item(path: PathBuf, category: CleanCategory, selected: bool) -> CleanItem {
        CleanItem {
            id: path.to_string_lossy().into_owned(),
            category,
            name: "item".to_string(),
            identity: item_identity(&path),
            modified: fs::symlink_metadata(&path)
                .and_then(|metadata| metadata.modified())
                .ok(),
            path,
            bytes: 10,
            selected,
            complete: true,
            items: None,
            note: None,
        }
    }

    #[test]
    fn unselected_cleanup_items_do_nothing() {
        let home = fixture_home();
        let items = vec![item(
            home.join("Library/Caches/com.example.alpha"),
            CleanCategory::Cache,
            false,
        )];
        let result = trash_items(&items, &home);
        assert_eq!(result, OperationResult::default());
        assert!(items[0].path.exists());
    }

    #[test]
    fn missing_identity_blocks_selected_cleanup_item() {
        let home = fixture_home();
        let mut cache = item(
            home.join("Library/Caches/com.example.alpha"),
            CleanCategory::Cache,
            true,
        );
        cache.identity = None;
        let result = trash_items(&[cache.clone()], &home);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), 1);
        assert!(cache.path.exists());
    }

    #[test]
    fn each_category_uses_its_own_guard() {
        // Real fixture paths under the wrong category fail the guard. The
        // guard is called directly, so a regression cannot move a fixture.
        let home = fixture_home();
        let cases = [
            ("Downloads/Setup.dmg", CleanCategory::Cache),
            ("Library/Caches/com.example.alpha", CleanCategory::Installer),
            ("Library/Caches/com.example.alpha", CleanCategory::LargeFile),
            ("Documents/fake/target", CleanCategory::BuildFolder),
            ("Documents/proj", CleanCategory::BuildFolder),
            ("Library/Logs/example.log", CleanCategory::LargeFile),
        ];
        for (path, category) in cases {
            let selected = item(home.join(path), category, true);
            assert!(selected.path.exists(), "{path}");
            assert!(!passes_guard(&selected, &[], &home), "{path}");
        }
        for (path, category) in [
            ("Library/Caches/com.example.alpha", CleanCategory::Cache),
            ("Downloads/Setup.dmg", CleanCategory::Installer),
            ("Downloads/Setup.dmg", CleanCategory::LargeFile),
            ("Documents/proj/target", CleanCategory::BuildFolder),
        ] {
            assert!(
                passes_guard(&item(home.join(path), category, false), &[], &home),
                "{path}"
            );
        }
    }

    #[test]
    fn related_paths_move_only_with_a_matching_scan_identity() {
        let home = fixture_home();
        let id = "com.example.alpha";
        let entry = |path: &str| {
            let path = home.join(path);
            RelatedPath {
                identity: item_identity(&path),
                path,
                bytes: 1,
            }
        };
        let cache = entry("Library/Caches/com.example.alpha");
        let prefs = entry("Library/Preferences/com.example.alpha.plist");
        assert_eq!(related_step(&cache, &home, id), RelatedStep::Move);
        assert_eq!(related_step(&prefs, &home, id), RelatedStep::Move);
        assert_eq!(
            related_step(&entry("Library/Caches/com.example.gone"), &home, id),
            RelatedStep::Gone
        );
        let mut swapped = cache.clone();
        swapped.identity = item_identity(&home.join("Library/Caches/com.example.beta"));
        assert_eq!(related_step(&swapped, &home, id), RelatedStep::Refused);
        let mut unknown = cache;
        unknown.identity = None;
        assert_eq!(related_step(&unknown, &home, id), RelatedStep::Refused);
        assert_eq!(
            related_step(&entry("Downloads/Setup.dmg"), &home, id),
            RelatedStep::Refused
        );
        assert_eq!(
            related_step(&prefs, &home, "com.example.beta"),
            RelatedStep::Refused
        );
    }

    #[test]
    fn shared_data_waits_for_both_copies_and_moves_only_once() {
        for second_moves in [false, true] {
            let home = fresh_scratch("shared-apps");
            let prefs = home.join("Library/Preferences/com.example.shared.plist");
            fs::create_dir_all(prefs.parent().unwrap()).unwrap();
            fs::write(&prefs, "settings").unwrap();
            let apps = ["First.app", "Second.app"].map(|name| {
                let path = home.join("Applications").join(name);
                fs::create_dir_all(&path).unwrap();
                AppItem {
                    bundle_id: Some("com.example.shared".into()),
                    identity: item_identity(&path),
                    path,
                    selected: true,
                    include_data: true,
                    data: vec![RelatedPath {
                        identity: item_identity(&prefs),
                        path: prefs.clone(),
                        bytes: 8,
                    }],
                    ..AppItem::default()
                }
            });
            let mut mover = FakeMover::new(&home);
            mover.refused = vec![apps[1].path.clone(), prefs.clone()];
            mover.finder_moves.push(prefs.clone());
            if second_moves {
                mover.finder_moves.push(apps[1].path.clone());
            }
            let result = trash_apps_with(&apps, &home, None, &mut mover);
            assert_eq!(mover.requests[0], [apps[1].path.clone()]);
            if second_moves {
                assert!(result.failures.is_empty());
                assert_eq!(mover.requests[1], [prefs]);
                assert_eq!(result.moved, 3);
                assert_eq!(result.bytes, 8);
            } else {
                assert_eq!(result.failures.len(), 1);
                assert_eq!(result.moved_paths, [apps[0].path.clone()]);
                assert_eq!(mover.requests.len(), 1);
                assert!(apps[1].path.exists() && prefs.exists());
            }
        }
    }

    #[test]
    fn shared_bundle_cache_is_kept_only_for_unselected_siblings() {
        let make_app = |path: &str, selected: bool| AppItem {
            name: "Example".to_string(),
            bundle_id: Some("com.example.shared".to_string()),
            path: PathBuf::from(path),
            selected,
            ..AppItem::default()
        };
        let selected = make_app("/Applications/Example.app", true);
        let mut apps = vec![
            selected.clone(),
            make_app("/Applications/Other/Example.app", false),
        ];
        assert!(has_unselected_sibling(&apps, &selected));
        apps[1].selected = true;
        assert!(!has_unselected_sibling(&apps, &selected));
    }

    #[test]
    fn uninstall_preview_lists_scanned_caches_data_only_when_ticked_and_respects_shared_copies() {
        let home = fixture_home();
        let cache = RelatedPath {
            path: home.join("Library/Caches/com.example.alpha"),
            bytes: 10,
            identity: None,
        };
        let data = RelatedPath {
            path: home.join("Library/Preferences/com.example.alpha.plist"),
            bytes: 4,
            identity: None,
        };
        let mut app = AppItem {
            name: "Example".to_string(),
            bundle_id: Some("com.example.alpha".to_string()),
            path: home.join("Applications/Example.app"),
            related: vec![cache.clone()],
            data: vec![data.clone()],
            ..AppItem::default()
        };
        let related = related_app_data(std::slice::from_ref(&app), &app);
        assert!(!related.kept_shared);
        assert_eq!(related.paths, vec![cache.clone()]);

        app.include_data = true;
        let related = related_app_data(std::slice::from_ref(&app), &app);
        assert_eq!(related.paths, vec![cache, data]);

        let mut copy = app.clone();
        copy.path = home.join("Applications/Copy/Example.app");
        let related = related_app_data(&[app.clone(), copy.clone()], &app);
        assert!(related.kept_shared);
        assert!(related.paths.is_empty());

        copy.bundle_id = Some("com.Example.Alpha".to_string());
        let related = related_app_data(&[app.clone(), copy], &app);
        assert!(related.kept_shared, "~/Library ignores letter case");
        assert!(related.paths.is_empty());
    }

    #[test]
    fn analyzer_refuses_non_child_paths() {
        let home = fresh_scratch("disk-non-child");
        let folder = home.join("analyzed");
        fs::create_dir(&folder).unwrap();
        let path = home.join("elsewhere.bin");
        fs::write(&path, "kept").unwrap();
        let item = DiskItem {
            name: "elsewhere.bin".to_string(),
            identity: item_identity(&path),
            path,
            bytes: 4,
            is_directory: false,
            complete: true,
            modified: None,
            selected: true,
            protected: false,
            nested: Vec::new(),
        };
        let mut mover = FakeMover::new(&home);
        let result = trash_disk_items_with(
            std::slice::from_ref(&item),
            &folder,
            None,
            &home,
            &mut mover,
        );
        assert_eq!(
            result.failures,
            [format!(
                "{}: path changed or is outside the analyzed folder",
                item.path.display()
            )]
        );
        assert_eq!((result.moved, mover.thrown), (0, 0));
        assert!(mover.requests.is_empty());
        assert!(item.path.exists());
    }

    #[test]
    #[ignore]
    fn disk_items_move_together_and_a_changed_one_is_refused() {
        let folder =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch/disk-move");
        std::fs::create_dir_all(&folder).unwrap();
        let folder = std::fs::canonicalize(folder).unwrap();
        let home = folder.parent().unwrap().to_path_buf();
        let item = |name: &str| {
            let path = folder.join(name);
            std::fs::write(&path, name).unwrap();
            DiskItem {
                name: name.to_string(),
                identity: item_identity(&path),
                path,
                bytes: 1,
                is_directory: false,
                complete: true,
                modified: None,
                selected: true,
                protected: false,
                nested: Vec::new(),
            }
        };
        let (first, second, mut replaced) =
            (item("first.bin"), item("second.bin"), item("third.bin"));
        replaced.identity = first.identity;
        let items = [first, second, replaced];
        let result = trash_disk_items(&items, &folder, None, &home);
        assert_eq!(result.moved, 2, "{:?}", result.failures);
        assert_eq!(result.failures.len(), 1);
        assert!(!items[0].path.exists() && !items[1].path.exists());
        assert!(items[2].path.exists(), "identity mismatch stays in place");
    }

    /// System items in /Library sit in root-owned folders. Make a scratch
    /// copy of that situation first:
    /// `sudo mkdir -p target/test-scratch/root-owned && sudo touch target/test-scratch/root-owned/com.example.helper.plist`
    /// then run `cargo test root_owned -- --ignored --nocapture`. The direct
    /// move must be refused with the code that sends the item to Finder.
    #[test]
    #[ignore]
    fn root_owned_items_are_refused_with_the_finder_code() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch/root-owned/com.example.helper.plist");
        let result = trash_directly(&path);
        println!("{result:?}");
        assert!(matches!(result, Err((NO_PERMISSION, _))), "{result:?}");
        assert!(path.exists());
    }

    fn scratch_tree(name: &str) -> PathBuf {
        let root = fresh_scratch(name);
        fs::create_dir_all(root.join("real/inner")).unwrap();
        fs::write(root.join("real/inner/file.txt"), "x").unwrap();
        std::os::unix::fs::symlink(root.join("real"), root.join("link")).unwrap();
        root
    }

    #[test]
    fn finder_gets_the_canonical_path_when_a_parent_is_a_symlink() {
        let root = scratch_tree("finder-canonical");
        let sent = finder_argument(&root.join("link/inner/file.txt"));
        assert_eq!(sent, Some(root.join("real/inner/file.txt")));
    }

    #[test]
    fn direct_move_targets_the_canonical_path() {
        let root = scratch_tree("direct-canonical");
        let target = direct_target(&root.join("link/inner/file.txt"));
        assert_eq!(target, Ok(root.join("real/inner/file.txt")));
    }

    #[test]
    fn direct_move_refuses_a_missing_item() {
        let root = scratch_tree("direct-missing");
        assert!(direct_target(&root.join("link/inner/gone.txt")).is_err());
    }

    #[test]
    fn a_symlink_item_is_never_sent_to_finder() {
        let home = fresh_scratch("finder-symlink-item");
        let caches = home.join("Library/Caches");
        fs::create_dir_all(&caches).unwrap();
        let target = caches.join("target.txt");
        fs::write(&target, "keep").unwrap();
        let link = caches.join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let items = vec![item(link.clone(), CleanCategory::Cache, true)];
        let mut mover = FakeMover::new(&home);
        mover.refused = vec![link.clone()];
        mover.finder_moves = vec![link.clone(), target.clone()];
        let result = trash_items_with(&items, &home, &mut mover);
        assert!(mover.requests.is_empty(), "{:?}", mover.requests);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), 1, "{:?}", result.failures);
        assert!(target.exists());
    }

    fn kept_by_script(arguments: &[&Path]) -> Vec<String> {
        let lines = FINDER_FILTER.iter().chain([
            &"set AppleScript's text item delimiters to linefeed",
            &"return keptPaths as text",
            &"end run",
        ]);
        let output = std::process::Command::new("/usr/bin/osascript")
            .args(lines.flat_map(|line| ["-e", line]))
            .args(arguments)
            .output()
            .unwrap();
        assert!(output.status.success(), "{:?}", output);
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    #[test]
    fn the_script_skips_any_path_whose_alias_resolves_elsewhere() {
        let root = scratch_tree("script-compare");
        let file = root.join("real/inner/file.txt");
        let folder = root.join("real/inner");
        let through_link = root.join("link/inner/file.txt");
        let link_to_file = root.join("real/file-link");
        std::os::unix::fs::symlink(&file, &link_to_file).unwrap();
        let kept = kept_by_script(&[&file, &through_link, &link_to_file, &folder]);
        assert_eq!(
            kept,
            vec![
                file.to_string_lossy().into_owned(),
                folder.to_string_lossy().into_owned()
            ]
        );
    }

    #[test]
    fn the_script_compares_letter_case_and_keeps_accents() {
        let root = fresh_scratch("script-case");
        let composed = root.join("R\u{e9}sum\u{e9}.txt");
        let decomposed = root.join("Cafe\u{301}.txt");
        for file in [&composed, &decomposed] {
            fs::write(file, "x").unwrap();
        }
        let other_case = root.join("r\u{e9}sum\u{e9}.TXT");
        assert!(other_case.exists(), "the test disk ignores letter case");
        let kept = kept_by_script(&[&other_case, &composed, &decomposed]);
        assert_eq!(
            kept,
            [&composed, &decomposed].map(|file| file.to_string_lossy().into_owned())
        );
    }

    #[test]
    fn a_large_file_that_changed_after_the_scan_stays() {
        let home = fixture_home();
        let path = home.join("Downloads/Setup.dmg");
        let mut listed = item(path.clone(), CleanCategory::LargeFile, true);
        assert!(passes_guard(&listed, &[], &home), "known-good control");
        listed.modified = listed
            .modified
            .map(|when| when - std::time::Duration::from_secs(60));
        assert!(!passes_guard(&listed, &[], &home), "written again");
        listed.modified = None;
        assert!(!passes_guard(&listed, &[], &home), "no time at the scan");
    }

    #[test]
    fn self_uninstall_guard_matches_case_and_canonical_paths() {
        let root = scratch_tree("self-uninstall-case");
        let bundle = root.join("real/Dasypus.app");
        let exe = bundle.join("Contents/MacOS/Dasypus");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::write(&exe, "bin").unwrap();

        assert!(is_running_bundle(&exe, &root.join("link/dasypus.app")));
    }
}
