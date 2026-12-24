//! A disk image for the tests of the library and of the window.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

/// A small disk image, mounted under `/Volumes` and hidden from Finder.
/// It is ejected when the test ends, and the next run writes over it.
pub(crate) struct TestDrive {
    pub(crate) root: PathBuf,
    device: String,
}

impl TestDrive {
    pub(crate) fn new(file_system: &str) -> Self {
        Self::with_files(file_system, &[], false, None)
    }

    pub(crate) fn read_only(file_system: &str, files: &[(&str, usize)]) -> Self {
        Self::with_files(file_system, files, true, None)
    }

    /// The same image, mounted on `folder` instead of in `/Volumes`.
    pub(crate) fn mounted_on(folder: &Path, files: &[(&str, usize)], read_only: bool) -> Self {
        fs::create_dir_all(folder).unwrap();
        Self::with_files("HFS+", files, read_only, Some(folder))
    }

    fn with_files(
        file_system: &str,
        files: &[(&str, usize)],
        read_only: bool,
        mount_point: Option<&Path>,
    ) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("DT{}N{number}", std::process::id() % 100_000);
        let program = std::env::current_exe().unwrap();
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch/drive-images")
            .join(program.file_name().unwrap());
        fs::create_dir_all(&folder).unwrap();
        let image = folder.join(format!("{number}.sparseimage"));
        hdiutil(&[
            "create",
            "-quiet",
            "-ov",
            "-type",
            "SPARSE",
            "-size",
            "40m",
            "-fs",
            file_system,
            "-volname",
            &name,
            &image.to_string_lossy(),
        ]);
        let root = mount_point.map_or_else(|| Path::new("/Volumes").join(name), Path::to_path_buf);
        assert!(
            mount_point.is_some() || fs::symlink_metadata(&root).is_err(),
            "{} belongs to another volume",
            root.display()
        );
        let attach = |mode: &str| {
            hdiutil(&[
                "attach",
                "-nobrowse",
                mode,
                "-mountpoint",
                &root.to_string_lossy(),
                &image.to_string_lossy(),
            ])
            .split_whitespace()
            .next()
            .expect("hdiutil names the device")
            .to_string()
        };
        let mut drive = Self {
            device: attach("-readwrite"),
            root: root.clone(),
        };
        for (path, bytes) in files {
            drive.plant(path, *bytes);
        }
        if read_only {
            drive.eject();
            drive.device = attach("-readonly");
        }
        drive
    }

    pub(crate) fn plant(&self, relative: &str, bytes: usize) -> PathBuf {
        let path = self.root.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![7_u8; bytes]).unwrap();
        path
    }

    pub(crate) fn eject(&self) {
        let detach = ["detach", "-force", &self.device];
        for _ in 0..20 {
            if try_hdiutil(&detach).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        hdiutil(&detach);
    }
}

impl Drop for TestDrive {
    fn drop(&mut self) {
        let device = |path: &Path| fs::metadata(path).map(|metadata| metadata.dev()).ok();
        let is_mounted = device(&self.root).is_some_and(|own| {
            let parent = self.root.parent().and_then(device);
            parent.is_some_and(|parent| parent != own)
        });
        if is_mounted {
            self.eject();
        }
    }
}

fn hdiutil(args: &[&str]) -> String {
    try_hdiutil(args).unwrap_or_else(|error| panic!("hdiutil {args:?}: {error}"))
}

fn try_hdiutil(args: &[&str]) -> Result<String, String> {
    let output = std::process::Command::new("/usr/bin/hdiutil")
        .args(args)
        .output()
        .expect("run hdiutil");
    let text = |bytes: &[u8]| String::from_utf8_lossy(bytes).into_owned();
    if output.status.success() {
        Ok(text(&output.stdout))
    } else {
        Err(text(&output.stderr))
    }
}
