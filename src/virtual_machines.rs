//! Virtual machines: Docker Desktop and OrbStack data, shown but never
//! moved, and virtual machine bundles and Xcode simulator devices, which
//! can move to the Trash.

use crate::drives::{Drive, DriveSearch, Reach};
use crate::model::{CleanCategory, CleanItem};
use crate::scanner::{
    finish_items, home_relative_lowercase, into_inner, is_in_searched_drive,
    is_plain_absolute_path, is_protected_disk_path, is_uuid, list_children, lock, plist_text,
    search_drive, search_home_within, sort_largest_first, with_plist, Control, Found, ScanResult,
};
use objc2_foundation::ns_string;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const VM_SEARCH_DEPTH: usize = 4;

pub(crate) const VM_EXTENSIONS: [&str; 3] = ["utm", "pvm", "vmwarevm"];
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

fn found_bundle(bundle: PathBuf) -> Found {
    let note = format!(
        "A virtual machine for {}. Moving it removes it from the app; Put Back in the Trash brings it back.",
        app_for(&bundle)
    );
    Found::new(bundle, CleanCategory::VirtualMachine).with_note(note)
}

/// Lists the virtual machine bundles anywhere on `drive`, outside hidden
/// folders, largest first. Nothing is selected.
pub fn scan_virtual_machines_on(drive: &Drive, control: &Control) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let bundles = Mutex::new(Vec::new());
    search_drive(
        &DriveSearch::new(&drive.root, Reach::Visible),
        control,
        &mut result.errors,
        &|entry| {
            let hit = entry.facts.is_dir && is_vm_bundle_name(entry.name);
            if hit {
                lock(&bundles).push(entry.path());
            }
            hit
        },
    );
    let found = into_inner(bundles).into_iter().map(found_bundle).collect();
    let mut result = finish_items(found, result, control);
    sort_largest_first(&mut result.items);
    result
}

/// True only for a virtual machine bundle that the scan of `drive` would list.
pub(crate) fn is_safe_drive_vm_path(path: &Path, drive: &Drive, home: &Path) -> bool {
    path.file_name().is_some_and(is_vm_bundle_name)
        && is_real_folder(path)
        && is_in_searched_drive(path, drive, Reach::Visible, home)
}

/// Lists Docker Desktop and OrbStack data, virtual machine bundles, and Xcode simulator devices, largest first. Nothing is selected.
pub fn scan_virtual_machines(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let mut found = Vec::new();
    let mut unreadable = Vec::new();

    let docker = home.join(DOCKER_DISK);
    match fs::symlink_metadata(&docker) {
        Ok(metadata) if metadata.is_file() => {
            found.push(
                Found::new(docker, CleanCategory::ContainerData)
                    .with_note(CONTAINER_NOTE.to_string()),
            );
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
            found.push(
                Found::new(path, CleanCategory::ContainerData)
                    .with_note(CONTAINER_NOTE.to_string()),
            );
        }
    }

    let bundles = Mutex::new(Vec::new());
    let matches = |directory: &Path, name: &OsStr, is_dir: bool| {
        let hit = is_dir && is_vm_bundle_name(name);
        if hit {
            lock(&bundles).push(directory.join(name));
        }
        hit
    };
    search_home_within(home, VM_SEARCH_DEPTH, control, &mut result.errors, &matches);
    let mut bundles = into_inner(bundles);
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
    found.extend(bundles.into_iter().map(found_bundle));

    list_children(
        &home.join(SIMULATOR_DEVICES),
        &mut result.errors,
        |device| {
            let is_device = device
                .file_name()
                .and_then(OsStr::to_str)
                .is_some_and(is_uuid)
                && is_real_folder(&device);
            if is_device {
                let name = device_name(&device);
                let note = format!(
                "Simulator device {}. Xcode makes a new one when you add a simulator again; the apps and data on this one are lost.",
                name.as_deref().unwrap_or("with no readable name")
            );
                found.push(
                    Found::new(device, CleanCategory::Simulator)
                        .with_note(note)
                        .with_name(name),
                );
            }
        },
    );

    let mut result = finish_items(found, result, control);
    for path in unreadable {
        result.items.push(CleanItem {
            note: Some(format!(
                "{CONTAINER_NOTE} macOS did not let Dasypus read its size."
            )),
            ..CleanItem::unselected(path, CleanCategory::ContainerData, "Docker.raw".to_string())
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
    if !is_plain_absolute_path(path) || !is_real_folder(path) || is_protected_disk_path(path, home)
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
            name.to_str().is_some_and(is_uuid) && same_folder(parent, &home.join(SIMULATOR_DEVICES))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scanner::item_identity;
    use crate::test_support::scratch;
    use crate::trash::trash_items;
    use std::sync::MutexGuard;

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
            items: None,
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
