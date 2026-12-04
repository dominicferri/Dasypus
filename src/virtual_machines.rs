//! Virtual machines: Docker Desktop and OrbStack data, shown but never
//! moved, and virtual machine bundles and Xcode simulator devices, which
//! can move to the Trash.

use crate::model::{CleanCategory, CleanItem};
use crate::scanner::{
    finish_items, has_parent_component, has_safe_path_text, home_relative_lowercase,
    is_protected_disk_path, list_children, plist_text, search_home_within, sort_largest_first,
    with_plist, Control, ScanResult,
};
use objc2_foundation::ns_string;
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Mutex;

/// How many levels below the home folder the bundle search reads.
pub const VM_SEARCH_DEPTH: usize = 4;

const VM_EXTENSIONS: [&str; 3] = ["utm", "pvm", "vmwarevm"];
const DOCKER_DISK: &str = "Library/Containers/com.docker.docker/Data/vms/0/data/Docker.raw";
const ORBSTACK_DATA: [&str; 2] = [
    ".orbstack",
    "Library/Group Containers/HUAQ24HBR6.dev.orbstack",
];
const UTM_CONTAINER: &str = "Library/Containers/com.utmapp.UTM";
const UTM_DOCUMENTS: &str = "Library/Containers/com.utmapp.UTM/Data/Documents";
const SIMULATOR_DEVICES: &str = "Library/Developer/CoreSimulator/Devices";
const CONTAINER_NOTE: &str =
    "Moving this breaks Docker/OrbStack. Remove images inside the app, or uninstall it.";

fn is_vm_bundle_name(name: &OsStr) -> bool {
    Path::new(name)
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| {
            VM_EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

fn is_device_id(name: &str) -> bool {
    name.len() == 36
        && name.char_indices().all(|(index, character)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                character == '-'
            } else {
                character.is_ascii_hexdigit()
            }
        })
}

fn is_real_folder(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir())
}

fn same_folder(path: &Path, folder: &Path) -> bool {
    fs::canonicalize(path)
        .ok()
        .zip(fs::canonicalize(folder).ok())
        .is_some_and(|(path, folder)| path == folder)
}

fn app_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(OsStr::to_str)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("utm") => "UTM",
        Some("pvm") => "Parallels Desktop",
        _ => "VMware Fusion",
    }
}

fn device_name(device: &Path) -> Option<String> {
    let (name, runtime) = with_plist(&device.join("device.plist"), |dictionary| {
        (
            plist_text(dictionary, ns_string!("name")),
            plist_text(dictionary, ns_string!("runtime")),
        )
    })?;
    let name = name?;
    let runtime = runtime
        .as_deref()
        .and_then(|runtime| runtime.rsplit('.').next())
        .and_then(|version| version.split_once('-'))
        .map(|(platform, version)| format!("{platform} {}", version.replace('-', ".")));
    Some(match runtime {
        Some(runtime) => format!("{name} ({runtime})"),
        None => name,
    })
}

/// Lists Docker Desktop and OrbStack data, virtual machine bundles, and Xcode simulator devices, largest first. Nothing is selected.
pub fn scan_virtual_machines(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let mut found = Vec::new();
    let mut notes = HashMap::new();
    let mut names = HashMap::new();
    let mut unreadable = Vec::new();

    let docker = home.join(DOCKER_DISK);
    match fs::symlink_metadata(&docker) {
        Ok(metadata) if metadata.is_file() => {
            notes.insert(docker.clone(), CONTAINER_NOTE.to_string());
            found.push((docker, CleanCategory::ContainerData));
        }
        Ok(_) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => {
            result.errors.push(format!("{}: {error}", docker.display()));
            unreadable.push(docker);
        }
    }
    for data in ORBSTACK_DATA {
        let path = home.join(data);
        if is_real_folder(&path) {
            notes.insert(path.clone(), CONTAINER_NOTE.to_string());
            found.push((path, CleanCategory::ContainerData));
        }
    }

    let bundles = Mutex::new(Vec::new());
    let matches = |directory: &Path, name: &OsStr, is_dir: bool| {
        let hit = is_dir && is_vm_bundle_name(name);
        if hit {
            bundles
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(directory.join(name));
        }
        hit
    };
    if search_home_within(home, VM_SEARCH_DEPTH, control, &matches).is_none() {
        result
            .errors
            .push(format!("{}: cannot be read", home.display()));
    }
    let mut bundles = bundles
        .into_inner()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if is_real_folder(&home.join(UTM_CONTAINER)) {
        if let Ok(entries) = fs::read_dir(home.join(UTM_DOCUMENTS)) {
            bundles.extend(
                entries
                    .flatten()
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .filter(|entry| is_vm_bundle_name(&entry.file_name()))
                    .map(|entry| entry.path()),
            );
        }
    }
    for bundle in bundles {
        let note = format!(
            "A virtual machine for {}. Moving it removes it from the app; Put Back in the Trash brings it back.",
            app_for(&bundle)
        );
        notes.insert(bundle.clone(), note);
        found.push((bundle, CleanCategory::VirtualMachine));
    }

    list_children(
        &home.join(SIMULATOR_DEVICES),
        &mut result.errors,
        |device| {
            let is_device = device
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(is_device_id)
                && is_real_folder(&device);
            if is_device {
                let name = device_name(&device);
                let note = format!(
                "Simulator device {}. Xcode makes a new one when you add a simulator again; the apps and data on this one are lost.",
                name.as_deref().unwrap_or("with no readable name")
            );
                notes.insert(device.clone(), note);
                if let Some(name) = name {
                    names.insert(device.clone(), name);
                }
                found.push((device, CleanCategory::Simulator));
            }
        },
    );

    let mut result = finish_items(found, result, control);
    for item in &mut result.items {
        item.note = notes.remove(&item.path);
        if let Some(name) = names.remove(&item.path) {
            item.name = name;
        }
    }
    for path in unreadable {
        result.items.push(CleanItem {
            id: path.to_string_lossy().into_owned(),
            category: CleanCategory::ContainerData,
            name: "Docker.raw".to_string(),
            path,
            bytes: 0,
            selected: false,
            complete: false,
            identity: None,
            modified: None,
            note: Some(format!(
                "{CONTAINER_NOTE} macOS did not let MacCleanUp read its size."
            )),
        });
    }
    sort_largest_first(&mut result.items);
    result
}

/// True only for a virtual machine bundle or simulator device the scan
/// would list: a real folder, not a symlink, inside the home folder and not
/// protected there. A bundle must have a virtual machine extension and sit
/// at most four levels below the home folder, outside Library and hidden
/// folders, or directly in UTM's documents folder. A simulator device must
/// sit directly in CoreSimulator's Devices folder and be named by a device
/// ID. Docker and OrbStack data is never movable.
pub fn is_safe_vm_path(path: &Path, category: CleanCategory, home: &Path) -> bool {
    if !has_safe_path_text(path)
        || !path.is_absolute()
        || has_parent_component(path)
        || !is_real_folder(path)
        || is_protected_disk_path(path, home)
    {
        return false;
    }
    let Some(relative) = home_relative_lowercase(path, home) else {
        return false;
    };
    let Some(name) = path.file_name() else {
        return false;
    };
    let parent = path.parent().unwrap_or(path);
    match category {
        CleanCategory::VirtualMachine => {
            let searched = relative.components().count() <= VM_SEARCH_DEPTH
                && relative
                    .components()
                    .all(|part| !part.as_os_str().to_string_lossy().starts_with('.'))
                && relative
                    .components()
                    .next()
                    .is_some_and(|first| first.as_os_str() != "library");
            is_vm_bundle_name(name) && (searched || same_folder(parent, &home.join(UTM_DOCUMENTS)))
        }
        CleanCategory::Simulator => {
            name.to_str().is_some_and(is_device_id)
                && same_folder(parent, &home.join(SIMULATOR_DEVICES))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::item_identity;
    use crate::trash::trash_items;
    use std::path::PathBuf;
    use std::sync::MutexGuard;

    fn scratch(name: &str) -> PathBuf {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(name);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![3_u8; bytes]).unwrap();
    }

    const DEVICE: &str = "0A1B2C3D-4E5F-6071-8293-A4B5C6D7E8F9";
    const NAMELESS_DEVICE: &str = "FFFFFFFF-0000-1111-2222-333333333333";

    static FIXTURE: Mutex<()> = Mutex::new(());

    fn build_home() -> (MutexGuard<'static, ()>, PathBuf) {
        let fixture = FIXTURE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let home = scratch("vm-home");
        write(&home.join(DOCKER_DISK), 50_000);
        write(&home.join(".orbstack/data/disk.img"), 40_000);
        write(&home.join("VMs/Linux.utm/Data/disk.qcow2"), 30_000);
        write(&home.join("Parallels/Windows 11.pvm/disk.hdd"), 20_000);
        write(&home.join("a/b/c/Deep.vmwarevm/disk.vmdk"), 10_000);
        write(&home.join("a/b/c/d/TooDeep.utm/disk"), 10_000);
        write(&home.join(".hidden/Hidden.utm/disk"), 10_000);
        write(&home.join("Library/Stray.utm/disk"), 10_000);
        write(&home.join("VMs/NotAVm.txt"), 10);
        write(
            &home.join(format!("{UTM_DOCUMENTS}/Contained.utm/config.plist")),
            5_000,
        );
        let devices = home.join(SIMULATOR_DEVICES);
        fs::create_dir_all(devices.join(DEVICE)).unwrap();
        fs::write(
            devices.join(DEVICE).join("device.plist"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>name</key><string>iPhone 16</string><key>runtime</key><string>com.apple.CoreSimulator.SimRuntime.iOS-18-2</string></dict></plist>\n",
        )
        .unwrap();
        write(&devices.join(NAMELESS_DEVICE).join("data/x"), 1_000);
        write(&devices.join("device_set.plist"), 100);
        fs::create_dir_all(devices.join("not-a-device")).unwrap();
        (fixture, home)
    }

    fn listed(items: &[CleanItem], home: &Path, category: CleanCategory) -> Vec<String> {
        let mut paths: Vec<String> = items
            .iter()
            .filter(|item| item.category == category)
            .map(|item| item.path.strip_prefix(home).unwrap().display().to_string())
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn scan_finds_each_kind_and_bounds_the_search() {
        let (_fixture, home) = build_home();
        let result = scan_virtual_machines(&home, &Control::default());
        assert_eq!(
            listed(&result.items, &home, CleanCategory::ContainerData),
            [".orbstack", DOCKER_DISK]
        );
        assert_eq!(
            listed(&result.items, &home, CleanCategory::VirtualMachine),
            [
                format!("{UTM_DOCUMENTS}/Contained.utm"),
                "Parallels/Windows 11.pvm".to_string(),
                "VMs/Linux.utm".to_string(),
                "a/b/c/Deep.vmwarevm".to_string(),
            ],
            "Library, hidden folders and anything deeper than four levels stay unread"
        );
        assert_eq!(
            listed(&result.items, &home, CleanCategory::Simulator),
            [
                format!("{SIMULATOR_DEVICES}/{DEVICE}"),
                format!("{SIMULATOR_DEVICES}/{NAMELESS_DEVICE}"),
            ]
        );
        let named = result
            .items
            .iter()
            .find(|item| item.path.ends_with(DEVICE))
            .unwrap();
        assert_eq!(named.name, "iPhone 16 (iOS 18.2)");
        let docker = result
            .items
            .iter()
            .find(|item| item.path.ends_with("Docker.raw"))
            .unwrap();
        assert!(docker.complete && docker.bytes >= 50_000);
        assert!(result.items.iter().all(|item| !item.selected));
        assert!(result.items.iter().all(|item| item.note.is_some()));
        assert!(result
            .items
            .iter()
            .filter(|item| item.category == CleanCategory::ContainerData)
            .all(|item| !item.category.can_move()
                && item
                    .note
                    .as_deref()
                    .unwrap()
                    .starts_with("Moving this breaks Docker/OrbStack.")));
    }

    #[test]
    fn guard_accepts_listed_bundles_and_devices_and_refuses_the_rest() {
        let (_fixture, home) = build_home();
        let devices = home.join(SIMULATOR_DEVICES);
        for (path, category) in [
            (home.join("VMs/Linux.utm"), CleanCategory::VirtualMachine),
            (
                home.join("a/b/c/Deep.vmwarevm"),
                CleanCategory::VirtualMachine,
            ),
            (
                home.join(UTM_DOCUMENTS).join("Contained.utm"),
                CleanCategory::VirtualMachine,
            ),
            (devices.join(DEVICE), CleanCategory::Simulator),
        ] {
            assert!(
                is_safe_vm_path(&path, category, &home),
                "{}",
                path.display()
            );
        }
        let link = home.join("VMs/Link.utm");
        if fs::symlink_metadata(&link).is_err() {
            std::os::unix::fs::symlink(home.join("VMs/Linux.utm"), &link).unwrap();
        }
        for (path, category) in [
            (home.join(DOCKER_DISK), CleanCategory::ContainerData),
            (home.join(".orbstack"), CleanCategory::ContainerData),
            (home.join(".orbstack"), CleanCategory::VirtualMachine),
            (home.join("VMs"), CleanCategory::VirtualMachine),
            (home.join("VMs/NotAVm.txt"), CleanCategory::VirtualMachine),
            (
                home.join("a/b/c/d/TooDeep.utm"),
                CleanCategory::VirtualMachine,
            ),
            (
                home.join(".hidden/Hidden.utm"),
                CleanCategory::VirtualMachine,
            ),
            (
                home.join("Library/Stray.utm"),
                CleanCategory::VirtualMachine,
            ),
            (link, CleanCategory::VirtualMachine),
            (
                home.join("VMs/../VMs/Linux.utm"),
                CleanCategory::VirtualMachine,
            ),
            (home.join("VMs/Linux.utm"), CleanCategory::Simulator),
            (home.join("VMs/Linux.utm"), CleanCategory::Cache),
            (devices.join("not-a-device"), CleanCategory::Simulator),
            (devices.join(DEVICE), CleanCategory::VirtualMachine),
            (devices.clone(), CleanCategory::Simulator),
            (home.clone(), CleanCategory::VirtualMachine),
            (
                scratch("vm-outside/Outside.utm"),
                CleanCategory::VirtualMachine,
            ),
        ] {
            assert!(
                !is_safe_vm_path(&path, category, &home),
                "{} as {category:?}",
                path.display()
            );
        }
    }

    #[test]
    fn docker_data_and_non_vm_paths_never_move() {
        let (_fixture, home) = build_home();
        let item = |path: PathBuf, category| CleanItem {
            id: path.to_string_lossy().into_owned(),
            category,
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            identity: item_identity(&path),
            path,
            bytes: 0,
            selected: true,
            complete: true,
            modified: None,
            note: None,
        };
        let items = vec![
            item(home.join(DOCKER_DISK), CleanCategory::ContainerData),
            item(home.join(".orbstack"), CleanCategory::ContainerData),
            item(home.join("VMs/NotAVm.txt"), CleanCategory::VirtualMachine),
            item(
                home.join("Library/Stray.utm"),
                CleanCategory::VirtualMachine,
            ),
        ];
        let result = trash_items(&items, &home);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), 4);
        for item in &items {
            assert!(item.path.exists());
        }
    }
}
