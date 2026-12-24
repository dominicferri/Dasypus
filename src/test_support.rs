use crate::drives::Drive;
use crate::scanner::Control;
pub(crate) use crate::test_drive::TestDrive;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::SystemTime;

pub(crate) fn fixture_home() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home")
}

pub(crate) fn go() -> Control {
    Control::default()
}

/// Independent size oracle: `du -sk` reports allocated KiB and counts
/// each hard-linked file once.
pub(crate) fn du_bytes(path: &Path) -> u64 {
    let output = std::process::Command::new("/usr/bin/du")
        .arg("-sk")
        .arg(path)
        .output()
        .expect("run du");
    let text = String::from_utf8(output.stdout).unwrap();
    text.split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024
}

pub(crate) fn scratch(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-scratch")
        .join(name);
    fs::create_dir_all(&path).unwrap();
    path
}

pub(crate) fn unique_scratch(name: &str) -> PathBuf {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let parent = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/test-scratch");
    fs::create_dir_all(&parent).unwrap();
    let stamp = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let path = parent.join(format!(
        "{name}-{}-{stamp}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&path).unwrap();
    path
}

pub(crate) fn fresh_scratch(name: &str) -> PathBuf {
    fs::canonicalize(unique_scratch(name)).unwrap()
}

impl TestDrive {
    pub(crate) fn drive(&self) -> Drive {
        Drive::holding(&self.root).expect("the test drive is mounted")
    }
}
