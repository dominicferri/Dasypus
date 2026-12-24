use crate::drives::{Drive, DriveSearch, Reach};
use crate::model::{CleanCategory, CleanItem};
use crate::scanner::{
    identity_matches, into_inner, is_build_folder, is_in_searched_drive, is_plain_absolute_path,
    is_protected_disk_path, item_identity, lock, search_drive, search_enters, walk, Control, Entry,
    ScanResult, Visit,
};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::os::macos::fs::MetadataExt as _;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

const DUPLICATE_MIN_BYTES: u64 = 1_000_000;
const PREFIX_BYTES: u64 = 64 * 1024;
const READ_BUFFER_BYTES: usize = 1 << 20;
const GIT_FOLDER: &str = ".git";
const TOOL_FOLDER_MARKERS: [&str; 3] = ["CACHEDIR.TAG", ".rustc_info.json", "pyvenv.cfg"];
const SITE_PACKAGES_FOLDER: &str = "site-packages";
const SWIFT_BUILD_FOLDER: &str = ".build";
const SWIFT_MANIFEST: &str = "Package.swift";
// ADR-0008: Duplicate files
const SF_DATALESS: u32 = 0x4000_0000;
const SF_COMPRESSED: u32 = 0x20;
const SPARSE_MIN_BYTES: u64 = 64 * 1024 * 1024;
const SPARSE_RATIO: u64 = 16;

fn duplicate_roots(home: &Path) -> [PathBuf; 3] {
    ["Desktop", "Documents", "Downloads"].map(|name| home.join(name))
}

#[derive(Debug)]
struct Candidate {
    path: PathBuf,
    device: u64,
    inode: u64,
    bytes: u64,
    modified: SystemTime,
}

// ADR-0008: Duplicate files
pub(crate) fn is_tool_folder(path: &Path) -> bool {
    let is_file = |path: PathBuf| fs::symlink_metadata(path).is_ok_and(|m| m.is_file());
    let named = |name: &str| path.file_name().is_some_and(|own| own == name);
    named(GIT_FOLDER)
        || named(SITE_PACKAGES_FOLDER)
        || fs::symlink_metadata(path.join(GIT_FOLDER)).is_ok()
        || is_build_folder(path)
        || TOOL_FOLDER_MARKERS
            .iter()
            .any(|marker| is_file(path.join(marker)))
        || (named(SWIFT_BUILD_FOLDER)
            && path
                .parent()
                .is_some_and(|parent| is_file(parent.join(SWIFT_MANIFEST))))
}

fn path_order(a: &Path, b: &Path) -> Ordering {
    a.as_os_str()
        .len()
        .cmp(&b.as_os_str().len())
        .then_with(|| a.cmp(b))
}

// ADR-0008: Duplicate files
fn kept_order(a: &Candidate, b: &Candidate) -> Ordering {
    a.modified
        .cmp(&b.modified)
        .then_with(|| path_order(&a.path, &b.path))
}

/// Groups of files with identical contents in Desktop, Documents and
/// Downloads, largest reclaimable space first. Each group starts with the
/// copy it keeps, which cannot be ticked. See ADR-0008.
pub fn scan_duplicates(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let Ok(device) = fs::symlink_metadata(home).map(|metadata| metadata.dev()) else {
        result
            .errors
            .push(format!("{}: cannot be read", home.display()));
        return result;
    };
    let starts: Vec<(usize, PathBuf)> = duplicate_roots(home)
        .into_iter()
        .filter(|root| match fs::symlink_metadata(root) {
            Ok(metadata) => metadata.is_dir() && metadata.dev() == device && !is_tool_folder(root),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => {
                result.errors.push(format!("{}: {error}", root.display()));
                false
            }
        })
        .enumerate()
        .collect();
    control.started(starts.len());
    let found = Mutex::new(Vec::new());
    let visit = |_: usize, _: usize, entry: &Entry| {
        if is_large_enough(entry) {
            lock(&found).push(entry.path());
        }
        Visit {
            bytes: 0,
            items: 0,
            descend: search_enters(entry, home, device) && !is_tool_folder(&entry.path()),
            complete: true,
        }
    };
    walk(starts, control, Some(&mut result.errors), &visit);
    group_identical(into_inner(found), result, control)
}

/// Groups of files with identical contents anywhere on `drive`, outside
/// hidden folders and the folders that belong to tools. Compares nothing
/// with the startup disk. See ADR-0014.
pub fn scan_duplicates_on(drive: &Drive, control: &Control) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let found = Mutex::new(Vec::new());
    search_drive(
        &DriveSearch::new(&drive.root, Reach::OutsideTools),
        control,
        &mut result.errors,
        &|entry| {
            if is_large_enough(entry) {
                lock(&found).push(entry.path());
            }
            false
        },
    );
    group_identical(into_inner(found), result, control)
}

fn is_large_enough(entry: &Entry) -> bool {
    entry.facts.is_file && entry.facts.allocated >= DUPLICATE_MIN_BYTES
}

fn group_identical(
    found: Vec<PathBuf>,
    mut result: ScanResult<CleanItem>,
    control: &Control,
) -> ScanResult<CleanItem> {
    if control.is_stopped() {
        return ScanResult::default();
    }
    let mut by_size: HashMap<u64, Vec<Candidate>> = HashMap::new();
    for candidate in unique_files(found, &mut result.errors) {
        by_size.entry(candidate.bytes).or_default().push(candidate);
    }
    let mut buffer = vec![0; READ_BUFFER_BYTES];
    let mut groups = Vec::new();
    for (_, same_size) in by_size.into_iter().filter(|(_, group)| group.len() > 1) {
        let Some(by_prefix) = split_by_hash(
            same_size,
            PREFIX_BYTES,
            control,
            &mut buffer,
            &mut result.errors,
        ) else {
            return ScanResult::default();
        };
        for (_, same_prefix) in by_prefix {
            let Some(by_content) = split_by_hash(
                same_prefix,
                u64::MAX,
                control,
                &mut buffer,
                &mut result.errors,
            ) else {
                return ScanResult::default();
            };
            groups.extend(by_content);
        }
    }
    for (_, group) in &mut groups {
        group.sort_by(kept_order);
    }
    let reclaimable = |group: &[Candidate]| group[0].bytes * (group.len() as u64 - 1);
    groups.sort_by(|(a_hash, a), (b_hash, b)| {
        reclaimable(b)
            .cmp(&reclaimable(a))
            .then_with(|| a_hash.as_bytes().cmp(b_hash.as_bytes()))
    });
    for (hash, group) in groups {
        let id = hash.to_hex().to_string();
        for (position, candidate) in group.into_iter().enumerate() {
            result.items.push(CleanItem {
                id: id.clone(),
                category: if position == 0 {
                    CleanCategory::KeptCopy
                } else {
                    CleanCategory::Duplicate
                },
                name: candidate
                    .path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                identity: item_identity(&candidate.path),
                bytes: candidate.bytes,
                path: candidate.path,
                selected: false,
                complete: true,
                items: None,
                modified: Some(candidate.modified),
                note: None,
            });
        }
    }
    result
}

fn is_sparse(metadata: &fs::Metadata) -> bool {
    metadata.len() > SPARSE_MIN_BYTES
        && metadata.st_flags() & SF_COMPRESSED == 0
        && metadata.blocks().saturating_mul(512) < metadata.len() / SPARSE_RATIO
}

fn unique_files(paths: Vec<PathBuf>, errors: &mut Vec<String>) -> Vec<Candidate> {
    let mut by_inode: HashMap<(u64, u64), Candidate> = HashMap::new();
    for path in paths {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) => {
                if error.kind() != std::io::ErrorKind::NotFound {
                    errors.push(format!("{}: {error}", path.display()));
                }
                continue;
            }
        };
        if !metadata.is_file()
            || metadata.len() < DUPLICATE_MIN_BYTES
            || metadata.st_flags() & SF_DATALESS != 0
            || is_sparse(&metadata)
        {
            continue;
        }
        let Ok(modified) = metadata.modified() else {
            continue;
        };
        let candidate = Candidate {
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
            bytes: metadata.len(),
            modified,
        };
        let key = (candidate.device, candidate.inode);
        match by_inode.get(&key) {
            Some(known) if path_order(&known.path, &candidate.path).is_le() => {}
            _ => {
                by_inode.insert(key, candidate);
            }
        }
    }
    by_inode.into_values().collect()
}

fn split_by_hash(
    files: Vec<Candidate>,
    limit: u64,
    control: &Control,
    buffer: &mut [u8],
    errors: &mut Vec<String>,
) -> Option<Vec<(blake3::Hash, Vec<Candidate>)>> {
    control.started(files.len());
    let mut by_hash: HashMap<blake3::Hash, Vec<Candidate>> = HashMap::new();
    for file in files {
        match hash_file(&file.path, limit, control, buffer) {
            Ok(Some(hash)) => by_hash.entry(hash).or_default().push(file),
            Ok(None) => return None,
            Err(error) => errors.push(format!("{}: {error}", file.path.display())),
        }
        control.finished(1);
    }
    Some(
        by_hash
            .into_iter()
            .filter(|(_, group)| group.len() > 1)
            .collect(),
    )
}

fn hash_file(
    path: &Path,
    limit: u64,
    control: &Control,
    buffer: &mut [u8],
) -> std::io::Result<Option<blake3::Hash>> {
    let mut file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?
        .take(limit);
    let mut hasher = blake3::Hasher::new();
    loop {
        if control.is_stopped() {
            return Ok(None);
        }
        let read = file.read(buffer)?;
        if read == 0 {
            return Ok(Some(hasher.finalize()));
        }
        hasher.update(&buffer[..read]);
    }
}

fn is_in_duplicate_roots(path: &Path, home: &Path) -> bool {
    if !is_plain_absolute_path(path)
        || path.file_name().is_none()
        || path
            .ancestors()
            .skip(1)
            .take_while(|folder| *folder != home)
            .any(is_tool_folder)
    {
        return false;
    }
    let Some(parent) = path
        .parent()
        .and_then(|parent| fs::canonicalize(parent).ok())
    else {
        return false;
    };
    let canonical_home = fs::canonicalize(home).ok();
    if parent
        .ancestors()
        .take_while(|folder| canonical_home.as_deref() != Some(*folder) && *folder != home)
        .any(is_tool_folder)
    {
        return false;
    }
    duplicate_roots(home).iter().any(|root| {
        fs::symlink_metadata(root).is_ok_and(|metadata| metadata.is_dir())
            && fs::canonicalize(root).is_ok_and(|root| parent.starts_with(root))
    })
}

/// The move-time guard for one duplicate copy. `items` is the whole list
/// from the scan, so the group's kept copy can be found. The copy must still
/// be the same regular file, with the length and modified time the scan
/// read, inside the searched folders; and the kept copy must still be a
/// regular file there, of the same length, and a different file. See
/// ADR-0008.
pub fn is_safe_duplicate(item: &CleanItem, items: &[CleanItem], home: &Path) -> bool {
    is_unchanged_duplicate(item, items, home, |path| is_in_duplicate_roots(path, home))
}

/// The same guard for a copy that `scan_duplicates_on` listed on `drive`.
pub(crate) fn is_safe_drive_duplicate(
    item: &CleanItem,
    items: &[CleanItem],
    drive: &Drive,
    home: &Path,
) -> bool {
    is_unchanged_duplicate(item, items, home, |path| {
        is_in_searched_drive(path, drive, Reach::OutsideTools, home)
    })
}

fn is_unchanged_duplicate(
    item: &CleanItem,
    items: &[CleanItem],
    home: &Path,
    is_searched: impl Fn(&Path) -> bool,
) -> bool {
    if item.category != CleanCategory::Duplicate
        || item.modified.is_none()
        || !is_searched(&item.path)
        || is_protected_disk_path(&item.path, home)
        || !identity_matches(&item.path, item.identity)
    {
        return false;
    }
    let Ok(copy) = fs::symlink_metadata(&item.path) else {
        return false;
    };
    if !copy.is_file() || copy.len() != item.bytes || copy.modified().ok() != item.modified {
        return false;
    }
    let Some(kept) = items.iter().find(|other| {
        other.category == CleanCategory::KeptCopy && other.id == item.id && other.path != item.path
    }) else {
        return false;
    };
    if kept.bytes != item.bytes
        || kept.modified.is_none()
        || !is_searched(&kept.path)
        || !identity_matches(&kept.path, kept.identity)
    {
        return false;
    }
    fs::symlink_metadata(&kept.path).is_ok_and(|metadata| {
        metadata.is_file()
            && metadata.len() == item.bytes
            && metadata.modified().ok() == kept.modified
            && (metadata.dev(), metadata.ino()) != (copy.dev(), copy.ino())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{fresh_scratch, go};
    use crate::trash::trash_items;
    use std::time::Duration;

    const SIZE: usize = 1_200_000;

    fn content(seed: u8) -> Vec<u8> {
        (0..SIZE).map(|index| (index % 251) as u8 ^ seed).collect()
    }

    fn plant(home: &Path, relative: &str, bytes: &[u8], days_old: u64) -> PathBuf {
        let path = home.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(days_old * 86_400))
            .unwrap();
        path
    }

    fn scan(home: &Path) -> Vec<CleanItem> {
        let result = scan_duplicates(home, &go());
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        result.items
    }

    fn names(items: &[CleanItem]) -> Vec<(&str, CleanCategory)> {
        items
            .iter()
            .map(|item| (item.name.as_str(), item.category))
            .collect()
    }

    #[test]
    fn true_duplicates_form_one_group_that_keeps_the_oldest_copy() {
        let home = fresh_scratch("dupes-true");
        let data = content(1);
        plant(&home, "Desktop/newer.bin", &data, 3);
        plant(&home, "Documents/deep/er/oldest.bin", &data, 30);
        plant(&home, "Downloads/newest.bin", &data, 1);
        plant(&home, "Downloads/pair-a.bin", &content(2)[..SIZE - 7], 5);
        plant(&home, "Downloads/pair-b.bin", &content(2)[..SIZE - 7], 9);
        let items = scan(&home);
        assert_eq!(
            names(&items),
            [
                ("oldest.bin", CleanCategory::KeptCopy),
                ("newer.bin", CleanCategory::Duplicate),
                ("newest.bin", CleanCategory::Duplicate),
                ("pair-b.bin", CleanCategory::KeptCopy),
                ("pair-a.bin", CleanCategory::Duplicate),
            ],
            "the group with more reclaimable space comes first"
        );
        assert!(items[..3].iter().all(|item| item.id == items[0].id));
        assert_ne!(items[0].id, items[3].id);
        assert!(items.iter().all(|item| !item.selected && item.complete));
        assert!(items.iter().all(|item| item.identity.is_some()));
        assert_eq!(items[0].bytes, SIZE as u64);
        assert!(!items[0].category.can_move());
        assert!(items[1].category.can_move());
    }

    #[test]
    fn a_tie_in_age_keeps_the_shortest_path_then_the_first_in_order() {
        let home = fresh_scratch("dupes-tie");
        let data = content(3);
        let paths = [
            plant(&home, "Documents/long-name.bin", &data, 4),
            plant(&home, "Documents/b.bin", &data, 4),
            plant(&home, "Desktop/aa.bin", &data, 4),
        ];
        let when = fs::metadata(&paths[0]).unwrap().modified().unwrap();
        for path in &paths {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(when)
                .unwrap();
        }
        let items = scan(&home);
        assert_eq!(items[0].path, paths[2], "{:?}", names(&items));
        assert_eq!(items[0].category, CleanCategory::KeptCopy);
        assert_eq!(items.len(), 3);
    }

    #[test]
    fn same_size_with_different_contents_is_not_a_duplicate() {
        let home = fresh_scratch("dupes-differ");
        plant(&home, "Desktop/first.bin", &content(4), 2);
        plant(&home, "Downloads/second.bin", &content(5), 2);
        let base = content(6);
        let mut late = base.clone();
        late[1_000_000] ^= 0xFF;
        assert_eq!(base[..PREFIX_BYTES as usize], late[..PREFIX_BYTES as usize]);
        plant(&home, "Documents/base.bin", &base, 2);
        plant(&home, "Documents/late.bin", &late, 2);
        assert!(scan(&home).is_empty());
    }

    #[test]
    fn hard_links_count_as_one_file() {
        let home = fresh_scratch("dupes-links");
        let original = plant(&home, "Documents/original.bin", &content(7), 2);
        fs::create_dir_all(home.join("Downloads")).unwrap();
        fs::hard_link(&original, home.join("Downloads/link.bin")).unwrap();
        assert!(scan(&home).is_empty(), "two names of one file");

        plant(&home, "Desktop/copy.bin", &content(7), 1);
        let items = scan(&home);
        assert_eq!(items.len(), 2, "{:?}", names(&items));
        assert_eq!(items[0].category, CleanCategory::KeptCopy);
        assert_eq!(items[1].name, "copy.bin");
    }

    #[test]
    fn small_files_symlinks_bundles_and_other_folders_are_ignored() {
        let home = fresh_scratch("dupes-ignored");
        let small = vec![9; DUPLICATE_MIN_BYTES as usize - 1];
        plant(&home, "Desktop/small-a.bin", &small, 2);
        plant(&home, "Downloads/small-b.bin", &small, 2);
        let target = plant(&home, "Documents/target.bin", &content(8), 2);
        std::os::unix::fs::symlink(&target, home.join("Documents/link.bin")).unwrap();
        plant(&home, "Music/outside.bin", &content(8), 2);
        plant(
            &home,
            "Downloads/Tool.app/Contents/inside.bin",
            &content(8),
            2,
        );
        assert!(scan(&home).is_empty());

        let control = plant(&home, "Desktop/control.bin", &content(8), 1);
        let items = scan(&home);
        assert_eq!(
            names(&items),
            [
                ("target.bin", CleanCategory::KeptCopy),
                ("control.bin", CleanCategory::Duplicate),
            ]
        );
        assert_eq!(items[1].path, control);
    }

    #[test]
    fn git_and_build_folders_are_not_searched_and_the_guard_refuses_them() {
        let home = fresh_scratch("dupes-tooling");
        let data = content(12);
        plant(&home, "Documents/repo/.git/objects/pack/a.pack", &data, 9);
        plant(&home, "Documents/repo/target/debug/app", &data, 8);
        fs::write(home.join("Documents/repo/target/CACHEDIR.TAG"), "tag").unwrap();
        assert!(scan(&home).is_empty());

        plant(&home, "Documents/kept.bin", &data, 20);
        let copy = plant(&home, "Downloads/copy.bin", &data, 2);
        let mut items = scan(&home);
        assert_eq!(
            names(&items),
            [
                ("kept.bin", CleanCategory::KeptCopy),
                ("copy.bin", CleanCategory::Duplicate),
            ]
        );
        assert!(is_safe_duplicate(&items[1], &items, &home));

        for hidden in [
            "Documents/repo/.git/objects/pack/a.pack",
            "Documents/repo/target/debug/app",
        ] {
            let path = home.join(hidden);
            items[1].path = path.clone();
            items[1].identity = item_identity(&path);
            items[1].modified = fs::symlink_metadata(&path).unwrap().modified().ok();
            assert!(!is_safe_duplicate(&items[1], &items, &home), "{hidden}");
        }
        assert!(copy.exists());
    }

    #[test]
    fn cargo_swift_python_and_tagged_cache_folders_are_not_searched_and_the_guard_refuses_them() {
        let home = fresh_scratch("dupes-tool-folders");
        let data = content(14);
        let hidden = [
            "Documents/rust/target.nosync/debug/deps/libdep.rlib",
            "Documents/rust/out/guest/debug/app",
            "Documents/swift/.build/out/Module.swiftmodule",
            "Documents/python/.venv/lib/site-packages/lib.dylib",
            "Downloads/cache/blob.bin",
            "Documents/checkout/assets/demo.gif",
            "Documents/linked-worktree/data.bin",
            "Desktop/deps/site-packages/lib.so",
        ];
        fs::create_dir_all(home.join("Documents/checkout/.git")).unwrap();
        fs::create_dir_all(home.join("Documents/linked-worktree")).unwrap();
        fs::write(home.join("Documents/linked-worktree/.git"), "gitdir: x").unwrap();
        for (age, relative) in hidden.iter().enumerate() {
            plant(&home, relative, &data, 9 + age as u64);
        }
        for marker in [
            "Documents/rust/target.nosync/.rustc_info.json",
            "Documents/rust/out/guest/.rustc_info.json",
            "Documents/swift/Package.swift",
            "Documents/python/.venv/pyvenv.cfg",
            "Downloads/cache/CACHEDIR.TAG",
        ] {
            fs::write(home.join(marker), "marker").unwrap();
        }
        assert!(scan(&home).is_empty());

        plant(&home, "Documents/plain/.build/kept.bin", &data, 20);
        plant(&home, "Downloads/copy.bin", &data, 2);
        let mut items = scan(&home);
        assert_eq!(
            names(&items),
            [
                ("kept.bin", CleanCategory::KeptCopy),
                ("copy.bin", CleanCategory::Duplicate),
            ],
            "a .build folder with no Package.swift beside it is searched"
        );
        assert!(is_safe_duplicate(&items[1], &items, &home), "control");
        fs::create_dir_all(home.join("Downloads/.git")).unwrap();
        assert_eq!(
            scan(&home).len(),
            0,
            "a searched folder that is itself a Git working tree is not searched"
        );
        assert!(!is_safe_duplicate(&items[1], &items, &home));
        fs::rename(home.join("Downloads/.git"), home.join("git.aside")).unwrap();
        assert!(is_safe_duplicate(&items[1], &items, &home), "control");
        for relative in hidden {
            let path = home.join(relative);
            items[1].path = path.clone();
            items[1].identity = item_identity(&path);
            items[1].modified = fs::symlink_metadata(&path).unwrap().modified().ok();
            assert!(!is_safe_duplicate(&items[1], &items, &home), "{relative}");
        }
    }

    #[test]
    fn a_home_inside_a_build_folder_is_still_searched_and_guarded() {
        let outer = fresh_scratch("dupes-home-in-build").join("target");
        let home = outer.join("home");
        fs::create_dir_all(&home).unwrap();
        fs::write(outer.join("CACHEDIR.TAG"), "tag").unwrap();
        let data = content(13);
        plant(&home, "Documents/kept.bin", &data, 20);
        plant(&home, "Downloads/copy.bin", &data, 2);
        let items = scan(&home);
        assert_eq!(items.len(), 2);
        assert!(is_safe_duplicate(&items[1], &items, &home));
    }

    #[test]
    fn a_stopped_scan_lists_nothing() {
        let home = fresh_scratch("dupes-stopped");
        plant(&home, "Desktop/a.bin", &content(10), 2);
        plant(&home, "Desktop/b.bin", &content(10), 1);
        let control = go();
        control.stop();
        assert!(scan_duplicates(&home, &control).items.is_empty());
    }

    #[test]
    fn guard_refuses_changed_copies_a_missing_kept_copy_and_other_folders() {
        let home = fresh_scratch("dupes-guard");
        let data = content(11);
        let kept_path = plant(&home, "Documents/kept.bin", &data, 20);
        let copy_path = plant(&home, "Downloads/copy.bin", &data, 2);
        let items = scan(&home);
        assert_eq!(items.len(), 2);
        let (kept, mut copy) = (items[0].clone(), items[1].clone());
        assert_eq!(kept.path, kept_path);
        assert_eq!(copy.path, copy_path);
        assert!(
            is_safe_duplicate(&copy, &items, &home),
            "known-good control"
        );
        assert!(!is_safe_duplicate(&kept, &items, &home), "the kept copy");
        assert!(!is_safe_duplicate(&copy, &items[1..], &home), "no kept row");

        let moved_kept = home.join("Documents/kept-renamed.bin");
        fs::rename(&kept_path, &moved_kept).unwrap();
        assert!(!is_safe_duplicate(&copy, &items, &home), "kept copy gone");
        fs::rename(&moved_kept, &kept_path).unwrap();
        assert!(is_safe_duplicate(&copy, &items, &home), "kept copy back");

        let mut same_file = items.clone();
        let link = home.join("Desktop/kept-link.bin");
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        fs::hard_link(&copy_path, &link).unwrap();
        same_file[0].identity = item_identity(&link);
        same_file[0].modified = copy.modified;
        same_file[0].path = link;
        assert!(
            !is_safe_duplicate(&copy, &same_file, &home),
            "the kept row names the copy itself"
        );

        let when = fs::metadata(&copy_path).unwrap().modified().unwrap();
        fs::File::options()
            .write(true)
            .open(&copy_path)
            .unwrap()
            .set_modified(when + Duration::from_secs(60))
            .unwrap();
        assert!(!is_safe_duplicate(&copy, &items, &home), "modified time");
        fs::File::options()
            .write(true)
            .open(&copy_path)
            .unwrap()
            .set_modified(when)
            .unwrap();
        assert!(is_safe_duplicate(&copy, &items, &home), "time restored");

        let mut grown = data.clone();
        grown.push(0);
        fs::write(&copy_path, &grown).unwrap();
        fs::File::options()
            .write(true)
            .open(&copy_path)
            .unwrap()
            .set_modified(when)
            .unwrap();
        assert!(!is_safe_duplicate(&copy, &items, &home), "length");

        copy.selected = true;
        let selected = [kept.clone(), copy.clone()];
        let result = trash_items(&selected, &home);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), 1);
        assert!(copy_path.exists() && kept_path.exists());

        let outside = plant(&home, "Music/copy.bin", &data, 2);
        let mut elsewhere = copy.clone();
        elsewhere.identity = item_identity(&outside);
        elsewhere.modified = fs::metadata(&outside).unwrap().modified().ok();
        elsewhere.path = outside;
        assert!(!is_safe_duplicate(&elsewhere, &items, &home), "Music");

        let mut kept_selected = kept.clone();
        kept_selected.selected = true;
        let result = trash_items(&[kept_selected], &home);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), 1);
        assert!(kept_path.exists());
    }

    #[test]
    fn the_guard_refuses_when_the_kept_copy_changed_since_the_scan() {
        let home = fresh_scratch("dupes-kept-changed");
        let data = content(21);
        let kept_path = plant(&home, "Documents/kept.bin", &data, 20);
        plant(&home, "Downloads/copy.bin", &data, 2);
        let items = scan(&home);
        let copy = items[1].clone();
        assert!(is_safe_duplicate(&copy, &items, &home), "control");

        let when = fs::metadata(&kept_path).unwrap().modified().unwrap();
        let handle = || fs::File::options().write(true).open(&kept_path).unwrap();
        handle()
            .set_modified(when + Duration::from_secs(60))
            .unwrap();
        assert!(!is_safe_duplicate(&copy, &items, &home), "kept time moved");
        handle().set_modified(when).unwrap();
        assert!(
            is_safe_duplicate(&copy, &items, &home),
            "kept time restored"
        );

        let replacement = home.join("Documents/kept.tmp");
        fs::write(&replacement, content(22)).unwrap();
        fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_modified(when)
            .unwrap();
        fs::rename(&replacement, &kept_path).unwrap();
        assert!(
            !is_safe_duplicate(&copy, &items, &home),
            "kept replaced by rename"
        );

        let mut unknown = items.clone();
        unknown[0].modified = None;
        assert!(!is_safe_duplicate(&copy, &unknown, &home), "no kept time");
    }

    #[test]
    fn sparse_files_are_not_hashed_and_normal_files_are() {
        let home = fresh_scratch("dupes-sparse");
        let head = content(23);
        for relative in ["Desktop/sparse-a.bin", "Downloads/sparse-b.bin"] {
            let path = plant(&home, relative, &head, 2);
            fs::File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(256 * 1024 * 1024)
                .unwrap();
        }
        assert!(scan(&home).is_empty(), "sparse pair listed");

        plant(&home, "Desktop/real-a.bin", &head, 2);
        plant(&home, "Downloads/real-b.bin", &head, 1);
        let items = scan(&home);
        assert_eq!(
            names(&items),
            [
                ("real-a.bin", CleanCategory::KeptCopy),
                ("real-b.bin", CleanCategory::Duplicate),
            ]
        );
    }

    /// Scans the real home folder read-only and prints counts and sizes:
    /// `cargo test live_duplicates -- --ignored --nocapture`.
    #[test]
    fn guard_refuses_symlink_into_tool_folder() {
        let home = crate::test_support::fresh_scratch("duplicates-symlink-tool");
        let docs = home.join("Documents");
        let git_objects = docs.join("repo/.git/objects");
        fs::create_dir_all(&git_objects).unwrap();
        fs::write(git_objects.join("blob.bin"), "data").unwrap();
        let link = docs.join("link");
        std::os::unix::fs::symlink(&git_objects, &link).unwrap();
        assert!(!is_in_duplicate_roots(&link.join("blob.bin"), &home));
    }

    #[test]
    #[ignore]
    fn live_duplicates_prints_counts_and_moves_nothing() {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let started = std::time::Instant::now();
        let control = go();
        let result = scan_duplicates(&home, &control);
        let elapsed = started.elapsed();
        let groups = result
            .items
            .iter()
            .filter(|item| item.category == CleanCategory::KeptCopy)
            .count();
        let copies = result
            .items
            .iter()
            .filter(|item| item.category == CleanCategory::Duplicate)
            .count();
        let reclaimable: u64 = result
            .items
            .iter()
            .filter(|item| item.category == CleanCategory::Duplicate)
            .map(|item| item.bytes)
            .sum();
        println!(
            "groups {groups}, files {}, duplicate copies {copies}, reclaimable {reclaimable} bytes, entries read {}, read errors {}, {:.2} s",
            result.items.len(),
            control.progress().checked,
            result.errors.len(),
            elapsed.as_secs_f64()
        );
    }
}
