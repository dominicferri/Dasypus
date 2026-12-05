use std::path::{Path, PathBuf};

pub(crate) const SYSTEM_APPLICATIONS: &str = "/Applications";

pub(crate) const DATA_VOLUME: &str = "/System/Volumes/Data";

pub(crate) const PHOTOS_LIBRARY_EXTENSION: &str = "photoslibrary";

pub(crate) fn user_applications(home: &Path) -> PathBuf {
    home.join("Applications")
}

pub(crate) fn app_folders(home: &Path) -> [PathBuf; 2] {
    [PathBuf::from(SYSTEM_APPLICATIONS), user_applications(home)]
}
