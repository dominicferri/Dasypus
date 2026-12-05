use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::time::{Duration, SystemTime};

/// What a scan needs to know about one directory entry, as `lstat` reports
/// it: symlinks describe themselves and a mount point describes the volume
/// mounted on it. For a folder, `links` is always 1, and `inode` and
/// `modified` can be those of a system volume placeholder.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct EntryFacts {
    /// True when the entry is a folder.
    pub is_dir: bool,
    /// True when the entry is a regular file.
    pub is_file: bool,
    /// Device number of the volume the entry is on.
    pub device: u64,
    /// File ID of the entry on its volume.
    pub inode: u64,
    /// Number of hard links to the entry.
    pub links: u64,
    /// Space allocated to the entry, in bytes.
    pub allocated: u64,
    /// Last modification time, when it could be read.
    pub modified: Option<SystemTime>,
}

impl From<&fs::Metadata> for EntryFacts {
    fn from(metadata: &fs::Metadata) -> Self {
        Self {
            is_dir: metadata.is_dir(),
            is_file: metadata.is_file(),
            device: metadata.dev(),
            inode: metadata.ino(),
            links: metadata.nlink(),
            allocated: allocated(metadata),
            modified: metadata.modified().ok(),
        }
    }
}

pub(crate) fn allocated(metadata: &fs::Metadata) -> u64 {
    // st_blocks counts 512-byte units on macOS, whatever the volume block size.
    metadata.blocks().saturating_mul(512)
}

pub(crate) const BUFFER_BYTES: usize = 64 * 1024;

const ATTR_CMN_ERROR: u32 = 0x2000_0000;
const VREG: u32 = 1;
const VDIR: u32 = 2;

const COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS
    | ATTR_CMN_ERROR
    | libc::ATTR_CMN_NAME
    | libc::ATTR_CMN_DEVID
    | libc::ATTR_CMN_OBJTYPE
    | libc::ATTR_CMN_MODTIME
    | libc::ATTR_CMN_FILEID;
const COMMON_FACTS: u32 =
    libc::ATTR_CMN_DEVID | libc::ATTR_CMN_OBJTYPE | libc::ATTR_CMN_MODTIME | libc::ATTR_CMN_FILEID;
const DIRECTORY: u32 = libc::ATTR_DIR_MOUNTSTATUS | libc::ATTR_DIR_ALLOCSIZE;
const FILE: u32 = libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE;

/// Calls `each` for every entry of `directory` with its name and facts,
/// reading many entries per system call. An entry whose facts cannot be read
/// gets `None`. `each` returns false to stop the listing early. Fails when
/// the directory itself cannot be opened or listed; entries already passed
/// to `each` stay valid.
pub fn read_directory(
    directory: &Path,
    buffer: &mut [u8],
    mut each: impl FnMut(&OsStr, Option<EntryFacts>) -> bool,
) -> io::Result<()> {
    let lstat = |name: &OsStr| {
        fs::symlink_metadata(directory.join(name))
            .ok()
            .map(|metadata| EntryFacts::from(&metadata))
    };
    let mut delivered = false;
    let bulk = read_records(directory, buffer, |name, facts| {
        delivered = true;
        each(name, facts.or_else(|| lstat(name)))
    });
    if bulk.is_ok() || delivered {
        return bulk;
    }
    for entry in fs::read_dir(directory)? {
        let name = entry?.file_name();
        if !each(&name, lstat(&name)) {
            break;
        }
    }
    Ok(())
}

fn read_records(
    directory: &Path,
    buffer: &mut [u8],
    mut each: impl FnMut(&OsStr, Option<EntryFacts>) -> bool,
) -> io::Result<()> {
    let handle = fs::File::open(directory)?;
    let mut request = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: COMMON,
        volattr: 0,
        dirattr: DIRECTORY,
        fileattr: FILE,
        forkattr: 0,
    };
    loop {
        let count = unsafe {
            libc::getattrlistbulk(
                handle.as_raw_fd(),
                (&raw mut request).cast(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                0,
            )
        };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }
        if count == 0 {
            return Ok(());
        }
        let mut rest = &buffer[..];
        for _ in 0..count {
            let Some(length) = u32_at(rest, 0).map(|length| length as usize) else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            let Some(record) = rest.get(..length).filter(|_| length >= 4) else {
                return Err(io::ErrorKind::InvalidData.into());
            };
            rest = &rest[length..];
            let Some((name, facts)) = parse(record) else {
                continue;
            };
            if !each(OsStr::from_bytes(name), facts) {
                return Ok(());
            }
        }
    }
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_ne_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

fn i64_at(bytes: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_ne_bytes(bytes.get(at..at + 8)?.try_into().ok()?))
}

/// ADR-0001: Bulk directory reads with an lstat fallback
fn parse(record: &[u8]) -> Option<(&[u8], Option<EntryFacts>)> {
    let common = u32_at(record, 4)?;
    let directory = u32_at(record, 12)?;
    let file = u32_at(record, 16)?;
    let mut at = 24;
    let mut failed = false;
    if common & ATTR_CMN_ERROR != 0 {
        failed = u32_at(record, at)? != 0;
        at += 4;
    }
    if common & libc::ATTR_CMN_NAME == 0 {
        return None;
    }
    let offset = usize::try_from(u32_at(record, at)? as i32).ok()?;
    let length = u32_at(record, at + 4)? as usize;
    let name = record.get(at + offset..at + offset + length.checked_sub(1)?)?;
    at += 8;
    if failed || common & COMMON_FACTS != COMMON_FACTS {
        return Some((name, None));
    }
    let device = u32_at(record, at)? as i32 as u64;
    let kind = u32_at(record, at + 4)?;
    let seconds = i64_at(record, at + 8)?;
    let nanoseconds = i64_at(record, at + 16)?;
    let inode = i64_at(record, at + 24)? as u64;
    at += 32;
    let modified = u64::try_from(seconds)
        .ok()
        .zip(u32::try_from(nanoseconds).ok())
        .map(|(seconds, nanoseconds)| SystemTime::UNIX_EPOCH + Duration::new(seconds, nanoseconds));
    let facts = match kind {
        VDIR if directory & DIRECTORY == DIRECTORY && u32_at(record, at)? == 0 => {
            Some(EntryFacts {
                is_dir: true,
                is_file: false,
                device,
                inode,
                links: 1,
                allocated: u64::try_from(i64_at(record, at + 4)?).ok()?,
                modified,
            })
        }
        VREG if file & FILE == FILE => Some(EntryFacts {
            is_dir: false,
            is_file: true,
            device,
            inode,
            links: u64::from(u32_at(record, at)?),
            allocated: u64::try_from(i64_at(record, at + 4)?).ok()?,
            modified,
        }),
        _ => None,
    };
    Some((name, facts))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn listed(directory: &Path) -> io::Result<Vec<(PathBuf, Option<EntryFacts>)>> {
        let mut found = Vec::new();
        let mut buffer = vec![0; BUFFER_BYTES];
        read_directory(directory, &mut buffer, |name, facts| {
            found.push((directory.join(name), facts));
            true
        })?;
        found.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(found)
    }

    fn listed_with_lstat(directory: &Path) -> Vec<(PathBuf, Option<EntryFacts>)> {
        let mut found: Vec<_> = fs::read_dir(directory)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                let facts = fs::symlink_metadata(&path)
                    .ok()
                    .map(|metadata| EntryFacts::from(&metadata));
                (path, facts)
            })
            .collect();
        found.sort_by(|a, b| a.0.cmp(&b.0));
        found
    }

    fn comparable(mut facts: EntryFacts) -> EntryFacts {
        if facts.is_dir {
            facts.links = 1;
        }
        facts
    }

    fn differences(root: &Path, entries: &mut u64) -> Vec<String> {
        let mut differences = Vec::new();
        let mut folders = vec![root.to_path_buf()];
        while let Some(folder) = folders.pop() {
            if fs::read_dir(&folder).is_err() {
                continue;
            }
            let lstat = listed_with_lstat(&folder);
            *entries += lstat.len() as u64;
            let bulk = match listed(&folder) {
                Ok(bulk) => bulk,
                Err(error) => {
                    differences.push(format!(
                        "{}: bulk listing failed: {error}",
                        folder.display()
                    ));
                    continue;
                }
            };
            if bulk.len() != lstat.len() {
                differences.push(format!(
                    "{}: {} entries, lstat {}",
                    folder.display(),
                    bulk.len(),
                    lstat.len()
                ));
                continue;
            }
            for ((path, bulk), (lstat_path, lstat)) in bulk.into_iter().zip(lstat) {
                if path != lstat_path || bulk.map(comparable) != lstat.map(comparable) {
                    differences.push(format!("{}: {bulk:?} lstat {lstat:?}", path.display()));
                }
                if lstat.is_some_and(|facts| facts.is_dir && facts.device == device(root)) {
                    folders.push(path);
                }
            }
        }
        differences
    }

    fn device(path: &Path) -> u64 {
        fs::symlink_metadata(path).unwrap().dev()
    }

    #[test]
    fn bulk_listing_matches_lstat_for_files_folders_links_and_sparse_files() {
        let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
        let folder = manifest.join("target/test-scratch/entries");
        fs::create_dir_all(folder.join("sub/deeper")).unwrap();
        fs::write(folder.join("plain.bin"), vec![3_u8; 150_000]).unwrap();
        if fs::symlink_metadata(folder.join("hard.bin")).is_err() {
            fs::hard_link(folder.join("plain.bin"), folder.join("hard.bin")).unwrap();
        }
        if fs::symlink_metadata(folder.join("soft")).is_err() {
            std::os::unix::fs::symlink("plain.bin", folder.join("soft")).unwrap();
        }
        fs::File::create(folder.join("sparse.bin"))
            .unwrap()
            .set_len(32 * 1024 * 1024)
            .unwrap();
        fs::write(folder.join("sub/deeper/small.txt"), "x").unwrap();

        let mut entries = 0;
        assert_eq!(differences(&folder, &mut entries), Vec::<String>::new());
        assert_eq!(entries, 7);
        let mut without_lstat = Vec::new();
        let mut buffer = vec![0; BUFFER_BYTES];
        read_records(&folder, &mut buffer, |name, facts| {
            without_lstat.push((name.to_string_lossy().into_owned(), facts.is_some()));
            true
        })
        .unwrap();
        without_lstat.sort();
        assert_eq!(
            without_lstat,
            [
                ("hard.bin".to_string(), true),
                ("plain.bin".to_string(), true),
                ("soft".to_string(), false),
                ("sparse.bin".to_string(), true),
                ("sub".to_string(), true),
            ]
        );
        let mut fixture_entries = 0;
        assert_eq!(
            differences(&manifest.join("tests/fixtures/home"), &mut fixture_entries),
            Vec::<String>::new()
        );
        assert!(fixture_entries > 20);
    }

    #[test]
    fn missing_directory_is_an_error_and_calls_nothing() {
        let mut buffer = vec![0; BUFFER_BYTES];
        let mut calls = 0;
        let result = read_directory(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home/missing"),
            &mut buffer,
            |_, _| {
                calls += 1;
                true
            },
        );
        assert!(result.is_err());
        assert_eq!(calls, 0);
    }

    #[test]
    #[ignore]
    fn live_bulk_listing_matches_lstat_and_moves_nothing() {
        let roots = std::env::var_os("MACCLEANUP_BENCH_ROOTS").unwrap();
        for root in std::env::split_paths(&roots) {
            let mut entries = 0;
            let differences = differences(&root, &mut entries);
            println!(
                "{}\t{entries} entries\t{} differences",
                root.display(),
                differences.len()
            );
            for difference in differences.iter().take(20) {
                println!("difference\t{difference}");
            }
        }
    }
}
