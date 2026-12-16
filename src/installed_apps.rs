use crate::layout::app_folders;
use crate::scanner::{plist_text, with_plist, Control};
use objc2::runtime::AnyObject;
use objc2_foundation::{ns_string, NSDictionary, NSString};
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(crate) fn app_roots(home: &Path) -> Vec<PathBuf> {
    app_folders(home)
        .into_iter()
        .chain([PathBuf::from("/Library/Application Support")])
        .collect()
}

pub(crate) fn running_bundle() -> Option<PathBuf> {
    let executable = std::env::current_exe().ok()?;
    executable
        .ancestors()
        .find(|path| path.extension().is_some_and(|extension| extension == "app"))
        .map(Path::to_path_buf)
}

#[derive(Debug, Default)]
pub(crate) struct Owners {
    ids: HashSet<String>,
    /// The first two parts of each ID, such as `com.adobe`. A name with an
    /// installed vendor counts as owned: vendors share data between apps.
    vendors: HashSet<String>,
    /// Names of bundles whose Info.plist could not be read, such as an app
    /// with its permissions removed. Any name with this part counts as owned.
    tokens: HashSet<String>,
}

impl Owners {
    fn add_id(&mut self, id: &str) {
        let id = id.to_lowercase();
        self.vendors.insert(vendor(&id));
        self.ids.insert(id);
    }

    pub(crate) fn owns(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.ids.contains(&name)
            || self.vendors.contains(&vendor(&name))
            || name.split('.').any(|part| self.tokens.contains(part))
    }
}

pub(crate) fn vendor(id: &str) -> String {
    id.split('.').take(2).collect::<Vec<_>>().join(".")
}

const BUNDLE_EXTENSIONS: [&str; 5] = ["app", "appex", "xpc", "bundle", "systemextension"];
const EMBEDDED_FOLDERS: [&str; 6] = [
    "Contents/Library/LoginItems",
    "Contents/Library/LaunchServices",
    "Contents/Library/SystemExtensions",
    "Contents/XPCServices",
    "Contents/PlugIns",
    "Contents/Helpers",
];
/// Deep enough for vendor folders such as
/// `/Applications/Utilities/Adobe Creative Cloud/ACC/Creative Cloud.app`.
const FOLDER_DEPTH: usize = 4;
const EMBED_DEPTH: usize = 2;

pub(crate) fn installed_owners(
    app_roots: &[PathBuf],
    extra_bundles: &[PathBuf],
    control: &Control,
) -> Owners {
    let mut owners = Owners::default();
    for root in app_roots {
        find_bundles(root, FOLDER_DEPTH, EMBED_DEPTH, &mut owners, control);
    }
    for bundle in extra_bundles {
        add_bundle(bundle, EMBED_DEPTH, &mut owners, control);
    }
    owners
}

fn is_bundle(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| BUNDLE_EXTENSIONS.contains(&extension))
}

fn find_bundles(folder: &Path, depth: usize, embed: usize, owners: &mut Owners, control: &Control) {
    if control.is_stopped() {
        return;
    }
    let Ok(entries) = fs::read_dir(folder) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_symlink() {
            if is_bundle(&path) && fs::metadata(&path).is_ok_and(|metadata| metadata.is_dir()) {
                add_bundle(&path, embed, owners, control);
            }
            continue;
        }
        if !file_type.is_dir() {
            continue;
        }
        if is_bundle(&path) {
            add_bundle(&path, embed, owners, control);
        } else if depth > 1 && !entry.file_name().to_string_lossy().starts_with('.') {
            find_bundles(&path, depth - 1, embed, owners, control);
        }
    }
}

fn add_bundle(bundle: &Path, embed: usize, owners: &mut Owners, control: &Control) {
    let contents_info = bundle.join("Contents/Info.plist");
    let wrapped_info = bundle.join("WrappedBundle/Info.plist");
    let info = if matches!(fs::metadata(&contents_info), Err(error) if error.kind() == ErrorKind::NotFound)
        && !matches!(fs::metadata(&wrapped_info), Err(error) if error.kind() == ErrorKind::NotFound)
    {
        wrapped_info
    } else {
        contents_info
    };
    let read = with_plist(&info, |dictionary| {
        (
            plist_text(dictionary, ns_string!("CFBundleIdentifier")),
            privileged_helpers(dictionary),
        )
    });
    match read {
        Some((id, helpers)) => {
            for id in id.iter().chain(&helpers) {
                owners.add_id(id);
            }
        }
        // A missing Info.plist means this is not a real bundle. Any other
        // failure means the bundle exists but cannot be checked.
        None if !matches!(fs::metadata(&info), Err(error) if error.kind() == ErrorKind::NotFound) =>
        {
            let token: String = bundle
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
                .to_lowercase();
            if token.len() >= 3 {
                owners.tokens.insert(token);
            }
        }
        None => {}
    }
    if embed > 0 {
        for folder in EMBEDDED_FOLDERS {
            find_bundles(&bundle.join(folder), 1, embed - 1, owners, control);
        }
    }
}

fn privileged_helpers(dictionary: &NSDictionary<NSString, AnyObject>) -> Vec<String> {
    dictionary
        .objectForKey(ns_string!("SMPrivilegedExecutables"))
        .and_then(|value| value.downcast::<NSDictionary>().ok())
        .map(|helpers| {
            helpers
                .allKeys()
                .iter()
                .filter_map(|key| key.downcast::<NSString>().ok().map(|key| key.to_string()))
                .collect()
        })
        .unwrap_or_default()
}
