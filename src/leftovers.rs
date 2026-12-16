//! Leftovers: startup items whose program is gone, and settings, data, or
//! privileged helpers named after apps that are not installed.

use crate::installed_apps::{app_roots, installed_owners, running_bundle, vendor};
use crate::model::{CleanCategory, CleanItem};
use crate::scanner::{
    finish_items, has_parent_component, is_plain_absolute_path, is_real_root, list_real_children,
    plist_text, sort_largest_first, with_plist, Control, Found, ScanResult,
};
use objc2_foundation::{ns_string, NSArray, NSString};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

/// Where the scan looks. Production values come from `for_home`; tests pass
/// fixture folders.
#[derive(Clone, Debug)]
pub struct LeftoverRoots {
    /// Library folder in the home folder, searched for startup items and app data.
    pub user_library: PathBuf,
    /// Library folder shared by all users, searched for startup items, helpers, and app data.
    pub system_library: PathBuf,
    /// Folders searched for installed apps and the helpers inside them.
    pub app_roots: Vec<PathBuf>,
    /// Bundles that count as installed wherever they are, such as the
    /// running copy of Dasypus.
    pub extra_bundles: Vec<PathBuf>,
}

impl LeftoverRoots {
    /// Returns the production roots for `home`, with the running Dasypus bundle, when found, as an extra bundle.
    pub fn for_home(home: &Path) -> Self {
        Self {
            user_library: home.join("Library"),
            system_library: PathBuf::from("/Library"),
            app_roots: app_roots(home),
            extra_bundles: running_bundle().into_iter().collect(),
        }
    }

    fn home(&self) -> &Path {
        self.user_library.parent().unwrap_or(Path::new("/"))
    }

    fn launch_folders(&self) -> [PathBuf; 3] {
        [
            self.user_library.join("LaunchAgents"),
            self.system_library.join("LaunchAgents"),
            self.system_library.join("LaunchDaemons"),
        ]
    }

    fn helper_folder(&self) -> PathBuf {
        self.system_library.join("PrivilegedHelperTools")
    }

    /// Folders whose entries are named after bundle IDs. Containers and
    /// Group Containers are left out: macOS asks for permission before
    /// another app's container can be read.
    fn data_folders(&self) -> [PathBuf; 6] {
        let user = &self.user_library;
        [
            user.join("Application Support"),
            user.join("Preferences"),
            user.join("HTTPStorages"),
            user.join("WebKit"),
            user.join("Saved Application State"),
            self.system_library.join("Application Support"),
        ]
    }
}

/// The bundle ID a Library entry is named after: at least three
/// dot-separated parts of letters, digits, `-` and `_`, and not Apple's.
/// An app group's settings (`group.com.vendor.app`) count as the app's.
fn bundle_name(file_name: &str) -> Option<&str> {
    let name = file_name
        .strip_suffix(".plist")
        .or_else(|| file_name.strip_suffix(".savedState"))
        .unwrap_or(file_name);
    let name = name.strip_prefix("group.").unwrap_or(name);
    let plain = name.split('.').count() >= 3
        && name.split('.').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
        });
    // `regid.1986-12.com.adobe` style names are software ID tags that
    // licensing tools read; they name a vendor, not an app.
    let not_an_app = NOT_APP_VENDORS.contains(&vendor(&name.to_ascii_lowercase()).as_str())
        || name.starts_with("regid.");
    (plain && !is_apple(name) && !not_an_app).then_some(name)
}

/// Also catches prefixed forms such as `systemgroup.com.apple.icloud`.
fn is_apple(id: &str) -> bool {
    let id = id.to_ascii_lowercase();
    id.starts_with("com.apple.") || id.contains(".com.apple.")
}

/// Names that belong to macOS (CUPS printing) or to code libraries that many
/// apps include and that write settings under the library's own name, so no
/// one app can be said to own them.
const NOT_APP_VENDORS: [&str; 8] = [
    "org.cups",
    "org.sparkle-project",
    "com.firebase",
    "com.amplitude",
    "com.segment",
    "com.launchdarkly",
    "com.breakpad",
    "com.install4j",
];

struct LaunchJob {
    label: String,
    /// `Program`, or else the first of `ProgramArguments`.
    target: Option<PathBuf>,
}

fn read_launch_job(plist: &Path) -> Option<LaunchJob> {
    let (label, program) = with_plist(plist, |dictionary| {
        let program = plist_text(dictionary, ns_string!("Program")).or_else(|| {
            dictionary
                .objectForKey(ns_string!("ProgramArguments"))
                .and_then(|value| value.downcast::<NSArray>().ok())
                .and_then(|arguments| arguments.firstObject())
                .and_then(|first| first.downcast::<NSString>().ok())
                .map(|first| first.to_string())
        });
        (plist_text(dictionary, ns_string!("Label")), program)
    })?;
    Some(LaunchJob {
        label: label.unwrap_or_else(|| {
            plist
                .file_stem()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        }),
        target: program.map(PathBuf::from),
    })
}

fn is_plist_file(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "plist")
        && fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_file())
}

/// The program a startup item runs, when it is certainly gone: an absolute
/// path that macOS reports as not found, on a disk that is connected. A
/// path that cannot be checked, for example inside a folder this user
/// cannot open, is not reported.
fn missing_target(job: &LaunchJob) -> Option<&Path> {
    let target = job.target.as_deref()?;
    if !target.is_absolute()
        || has_parent_component(target)
        || is_apple(&job.label)
        || on_disconnected_volume(target)
    {
        return None;
    }
    matches!(fs::symlink_metadata(target), Err(error) if error.kind() == ErrorKind::NotFound)
        .then_some(target)
}

fn on_disconnected_volume(target: &Path) -> bool {
    let mut parts = target.components();
    match (parts.next(), parts.next(), parts.next()) {
        (
            Some(Component::RootDir),
            Some(Component::Normal(volumes)),
            Some(Component::Normal(disk)),
        ) if volumes == "Volumes" => {
            fs::symlink_metadata(Path::new("/Volumes").join(disk)).is_err()
        }
        _ => false,
    }
}

/// Runs `scan_leftovers_in` with the production roots for `home`.
pub fn scan_leftovers(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    scan_leftovers_in(&LeftoverRoots::for_home(home), control)
}

/// Lists startup items whose program is gone first, then possible
/// leftovers, each group largest first. Nothing is selected.
fn scan_leftovers_in(roots: &LeftoverRoots, control: &Control) -> ScanResult<CleanItem> {
    let mut result = ScanResult::default();
    let owners = installed_owners(&roots.app_roots, &roots.extra_bundles, control);
    if control.is_stopped() {
        return result;
    }
    let helpers = roots.helper_folder();
    let home = roots.home();
    let mut found = Vec::new();
    let mut add = |path: PathBuf, category: CleanCategory, note: String| {
        found.push(Found::new(path, category).with_note(note));
    };
    let unowned = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(bundle_name)
            .filter(|name| !owners.owns(name))
            .map(str::to_string)
    };

    for folder in roots.launch_folders() {
        list_real_children(&folder, home, &mut result.errors, |plist| {
            if !is_plist_file(&plist) {
                return;
            }
            let Some(job) = read_launch_job(&plist) else {
                return;
            };
            if let Some(target) = missing_target(&job) {
                let note = format!(
                    "{} starts {}, which is no longer on this Mac.",
                    job.label,
                    target.display()
                );
                add(plist, CleanCategory::LaunchItem, note);
            } else if let Some(target) = job
                .target
                .as_deref()
                .filter(|target| target.starts_with(&helpers) && *target != helpers)
            {
                if let Some(name) = unowned(&plist) {
                    let note = format!(
                        "Starts the helper {} with administrator rights. No installed app declares {name}.",
                        target.display()
                    );
                    add(plist, CleanCategory::Leftover, note);
                }
            }
        });
    }
    list_real_children(&helpers, home, &mut result.errors, |helper| {
        if let Some(name) = unowned(&helper) {
            let note = format!(
                "A background helper that runs with administrator rights. No installed app declares {name}."
            );
            add(helper, CleanCategory::Leftover, note);
        }
    });
    for folder in roots.data_folders() {
        list_real_children(&folder, home, &mut result.errors, |entry| {
            if let Some(name) = unowned(&entry) {
                let note = format!(
                    "No installed app uses {name}. A command-line tool may still use it, so check before you move it."
                );
                add(entry, CleanCategory::Leftover, note);
            }
        });
    }

    let mut result = finish_items(found, result, control);
    sort_largest_first(&mut result.items);
    result
        .items
        .sort_by_key(|item| item.category != CleanCategory::LaunchItem);
    result
}

pub(crate) fn is_safe_leftover_path(path: &Path, category: CleanCategory, home: &Path) -> bool {
    is_safe_leftover_path_in(path, category, &LeftoverRoots::for_home(home))
}

/// True only for an entry directly inside one of the scanned folders. A
/// startup item must still name a program that is gone; a possible leftover
/// must still be named like a bundle ID that is not Apple's.
fn is_safe_leftover_path_in(path: &Path, category: CleanCategory, roots: &LeftoverRoots) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !is_plain_absolute_path(path)
        || !fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.file_type().is_symlink())
    {
        return false;
    }
    let in_folder = |folders: &[PathBuf]| {
        path.parent()
            .and_then(|parent| fs::canonicalize(parent).ok())
            .is_some_and(|parent| {
                folders.iter().any(|folder| {
                    is_real_root(folder, roots.home())
                        && fs::canonicalize(folder).is_ok_and(|folder| folder == parent)
                })
            })
    };
    let launch = roots.launch_folders();
    let helpers = roots.helper_folder();
    match category {
        CleanCategory::LaunchItem => {
            is_plist_file(path)
                && in_folder(&launch)
                && read_launch_job(path).is_some_and(|job| missing_target(&job).is_some())
        }
        CleanCategory::Leftover => {
            let Some(bundle) = bundle_name(name) else {
                return false;
            };
            let owners =
                installed_owners(&roots.app_roots, &roots.extra_bundles, &Control::default());
            if owners.owns(bundle) {
                return false;
            }
            if in_folder(&launch) {
                return is_plist_file(path)
                    && read_launch_job(path).is_some_and(|job| {
                        job.target
                            .as_deref()
                            .is_some_and(|target| target.starts_with(&helpers) && target != helpers)
                    });
            }
            let mut folders = vec![helpers];
            folders.extend(roots.data_folders());
            in_folder(&folders)
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::OperationResult;
    use crate::scanner::item_identity;
    use crate::test_support::scratch;
    use crate::trash::trash_items;
    use std::os::unix::fs::PermissionsExt;

    fn roots(base: &Path) -> LeftoverRoots {
        LeftoverRoots {
            user_library: base.join("user"),
            system_library: base.join("system"),
            app_roots: vec![base.join("apps")],
            extra_bundles: Vec::new(),
        }
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn plist(entries: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict>{entries}</dict></plist>\n"
        )
    }

    fn job(label: &str, program: &Path) -> String {
        plist(&format!(
            "<key>Label</key><string>{label}</string><key>Program</key><string>{}</string>",
            program.display()
        ))
    }

    fn info(id: &str, extra: &str) -> String {
        plist(&format!(
            "<key>CFBundleIdentifier</key><string>{id}</string>{extra}"
        ))
    }

    fn set_mode(path: &Path, mode: u32) {
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }
    }

    fn build(base: &Path) {
        let (user, system, apps) = (base.join("user"), base.join("system"), base.join("apps"));
        set_mode(&base.join("locked"), 0o755);
        set_mode(&apps.join("Locked.app/Contents"), 0o755);
        let gone = base.join("missing/bin/agent");
        if gone.exists() {
            fs::rename(&gone, base.join("missing/bin/agent.aside")).unwrap();
        }

        let agents = user.join("LaunchAgents");
        write(
            &agents.join("com.gone.agent.plist"),
            &job("com.gone.agent", &gone),
        );
        write(&base.join("bin/present"), "");
        write(
            &agents.join("com.present.agent.plist"),
            &job("com.present.agent", &base.join("bin/present")),
        );
        write(&base.join("locked/app/bin"), "");
        write(
            &agents.join("com.locked.agent.plist"),
            &plist(&format!(
                "<key>Label</key><string>x.locked</string><key>ProgramArguments</key><array><string>{}</string></array>",
                base.join("locked/app/bin").display()
            )),
        );
        write(
            &agents.join("com.shell.agent.plist"),
            &plist("<key>ProgramArguments</key><array><string>/bin/sh</string><string>-c</string><string>true</string></array>"),
        );
        write(
            &agents.join("com.bundleprog.agent.plist"),
            &plist("<key>Label</key><string>x.b</string><key>BundleProgram</key><string>Contents/MacOS/gone</string>"),
        );
        write(
            &agents.join("com.corrupt.agent.plist"),
            "not a property list",
        );
        write(
            &agents.join("com.volume.agent.plist"),
            &job(
                "com.volume.agent",
                Path::new("/Volumes/NoSuchDisk-DasypusTest/bin/agent"),
            ),
        );
        write(
            &agents.join("com.apple.fake.plist"),
            &job("com.apple.fake", &base.join("missing/bin/apple")),
        );

        let helpers = system.join("PrivilegedHelperTools");
        write(&helpers.join("com.gonevendor.helper"), "");
        write(&helpers.join("com.declared.helper"), "");
        write(&helpers.join("com.gonedir.tool/bin/tool"), "");
        write(
            &system.join("LaunchDaemons/com.gonedir.tool.plist"),
            &job(
                "com.gonedir.tool",
                &helpers.join("com.gonedir.tool/bin/tool"),
            ),
        );
        write(
            &system.join("LaunchDaemons/com.gonevendor.helper.plist"),
            &job(
                "com.gonevendor.helper",
                &helpers.join("com.gonevendor.helper"),
            ),
        );
        write(
            &system.join("LaunchDaemons/com.declared.helper.plist"),
            &job("com.declared.helper", &helpers.join("com.declared.helper")),
        );

        write(
            &apps.join("Owner.app/Contents/Info.plist"),
            &info(
                "com.owner.App",
                "<key>SMPrivilegedExecutables</key><dict><key>com.declared.helper</key><string>anchor apple</string></dict>",
            ),
        );
        write(
            &apps.join("Owner.app/Contents/Library/LoginItems/Login.app/Contents/Info.plist"),
            &info("net.loginonly.helper", ""),
        );
        write(
            &apps.join("Vendor/Nested/Deep.app/Contents/Info.plist"),
            &info("org.deep.app", ""),
        );
        fs::create_dir_all(apps.join("Locked.app/Contents")).unwrap();

        let support = user.join("Application Support");
        for name in [
            "com.gone.data",
            "com.owner.app",
            "com.owner.otherthing",
            "org.deep.app.cache",
            "net.loginonly.helper",
            "com.locked.data",
            "com.apple.something",
            "regid.1986-12.com.gonetags",
            "Some Folder",
        ] {
            fs::create_dir_all(support.join(name)).unwrap();
        }
        write(&user.join("Preferences/com.gone.prefs.plist"), "");
        for name in [
            "com.owner.app.plist",
            "group.com.owner.app.plist",
            "group.com.apple.mail.plist",
            "systemgroup.com.apple.icloud.shared.plist",
            "org.cups.PrintingPrefs.plist",
            "org.sparkle-project.Sparkle.Autoupdate.plist",
            "group.com.goneshared.app.plist",
        ] {
            write(&user.join("Preferences").join(name), "");
        }
        fs::create_dir_all(user.join("Saved Application State/com.gone.state.savedState")).unwrap();

        set_mode(&base.join("locked"), 0o000);
        set_mode(&apps.join("Locked.app/Contents"), 0o000);
    }

    fn unlock(base: &Path) {
        set_mode(&base.join("locked"), 0o755);
        set_mode(&base.join("apps/Locked.app/Contents"), 0o755);
    }

    fn relative(items: &[CleanItem], base: &Path, category: CleanCategory) -> Vec<String> {
        let mut paths: Vec<String> = items
            .iter()
            .filter(|item| item.category == category)
            .map(|item| item.path.strip_prefix(base).unwrap().display().to_string())
            .collect();
        paths.sort();
        paths
    }

    #[test]
    fn scan_lists_gone_programs_and_unowned_names_only() {
        let base = scratch("leftovers-scan");
        build(&base);
        let result = scan_leftovers_in(&roots(&base), &Control::default());
        unlock(&base);

        assert_eq!(
            relative(&result.items, &base, CleanCategory::LaunchItem),
            ["user/LaunchAgents/com.gone.agent.plist"],
            "only a program that is not found counts as gone: present, unreadable, shell, BundleProgram, corrupt, disconnected-disk and Apple items stay out"
        );
        assert_eq!(
            relative(&result.items, &base, CleanCategory::Leftover),
            [
                "system/LaunchDaemons/com.gonedir.tool.plist",
                "system/LaunchDaemons/com.gonevendor.helper.plist",
                "system/PrivilegedHelperTools/com.gonedir.tool",
                "system/PrivilegedHelperTools/com.gonevendor.helper",
                "user/Application Support/com.gone.data",
                "user/Preferences/com.gone.prefs.plist",
                "user/Preferences/group.com.goneshared.app.plist",
                "user/Saved Application State/com.gone.state.savedState",
            ],
            "exact IDs, app groups, vendor siblings, nested and embedded bundles, declared helpers and unreadable bundles count as owners; Apple, CUPS and library names are never listed"
        );
        assert_eq!(result.items[0].category, CleanCategory::LaunchItem);
        assert!(result.items.iter().all(|item| !item.selected));
        assert!(result.items.iter().all(|item| item.note.is_some()));
        assert!(result.items[0]
            .note
            .as_deref()
            .unwrap()
            .contains("missing/bin/agent"));
    }

    #[test]
    fn symlinked_library_folders_are_not_scanned_or_trusted() {
        let base = scratch("leftovers-symlink-root");
        let outside = base.join("outside");
        fs::create_dir_all(outside.join("com.victim.data")).unwrap();
        fs::create_dir_all(base.join("user")).unwrap();
        fs::create_dir_all(base.join("system")).unwrap();
        fs::create_dir_all(base.join("apps")).unwrap();
        let preferences = base.join("user/Preferences");
        if fs::symlink_metadata(&preferences).is_err() {
            std::os::unix::fs::symlink(&outside, &preferences).unwrap();
        }
        let roots = roots(&base);

        let result = scan_leftovers_in(&roots, &Control::default());
        assert!(result.items.is_empty(), "{:?}", result.items);
        assert!(!is_safe_leftover_path_in(
            &preferences.join("com.victim.data"),
            CleanCategory::Leftover,
            &roots
        ));
    }

    #[test]
    fn guard_refuses_anything_the_scan_would_not_list() {
        let base = scratch("leftovers-guard");
        build(&base);
        unlock(&base);
        let roots = roots(&base);
        let support = base.join("user/Application Support");
        let agent = base.join("user/LaunchAgents/com.gone.agent.plist");

        assert!(is_safe_leftover_path_in(
            &agent,
            CleanCategory::LaunchItem,
            &roots
        ));
        assert!(is_safe_leftover_path_in(
            &support.join("com.gone.data"),
            CleanCategory::Leftover,
            &roots
        ));
        assert!(is_safe_leftover_path_in(
            &base.join("system/PrivilegedHelperTools/com.gonevendor.helper"),
            CleanCategory::Leftover,
            &roots
        ));

        fs::create_dir_all(base.join("elsewhere/com.gone.data")).unwrap();
        let link = support.join("link");
        if fs::symlink_metadata(&link).is_err() {
            std::os::unix::fs::symlink(base.join("elsewhere"), &link).unwrap();
        }
        for (path, category) in [
            (support.join("com.apple.something"), CleanCategory::Leftover),
            (support.join("Some Folder"), CleanCategory::Leftover),
            (
                base.join("elsewhere/com.gone.data"),
                CleanCategory::Leftover,
            ),
            (link.join("com.gone.data"), CleanCategory::Leftover),
            (
                support.join("../Application Support/com.gone.data"),
                CleanCategory::Leftover,
            ),
            (support.join("com.gone.data"), CleanCategory::LaunchItem),
            (support.join("com.gone.data"), CleanCategory::Cache),
            (
                base.join("user/LaunchAgents/com.present.agent.plist"),
                CleanCategory::LaunchItem,
            ),
            (
                base.join("user/LaunchAgents/com.apple.fake.plist"),
                CleanCategory::LaunchItem,
            ),
        ] {
            assert!(
                !is_safe_leftover_path_in(&path, category, &roots),
                "{} as {category:?}",
                path.display()
            );
        }

        let program = base.join("missing/bin/agent");
        write(&program, "");
        assert!(!is_safe_leftover_path_in(
            &agent,
            CleanCategory::LaunchItem,
            &roots
        ));
        fs::rename(&program, base.join("missing/bin/agent.aside")).unwrap();
        assert!(is_safe_leftover_path_in(
            &agent,
            CleanCategory::LaunchItem,
            &roots
        ));
    }

    #[test]
    fn fixture_leftovers_outside_the_real_library_never_move() {
        let base = scratch("leftovers-guard-move");
        build(&base);
        unlock(&base);
        let path = base.join("user/Application Support/com.gone.data");
        let items = vec![CleanItem {
            id: path.to_string_lossy().into_owned(),
            category: CleanCategory::Leftover,
            name: "com.gone.data".to_string(),
            identity: item_identity(&path),
            path: path.clone(),
            bytes: 0,
            selected: true,
            complete: true,
            items: None,
            modified: None,
            note: None,
        }];
        let home = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home");
        let result = trash_items(&items, &home);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), 1);
        assert_ne!(result, OperationResult::default());
        assert!(path.exists());
    }

    #[test]
    fn stopped_scan_returns_no_false_positives_and_guard_rechecks_owners() {
        let base = crate::test_support::fresh_scratch("leftovers-stopped-and-guard");
        let home = base.join("home");
        let apps = base.join("Applications");
        let app_plist = apps.join("Live.app/Contents/Info.plist");
        fs::create_dir_all(app_plist.parent().unwrap()).unwrap();
        fs::write(
            &app_plist,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>com.example.live</string>\
             </dict></plist>",
        )
        .unwrap();
        let data = home.join("Library/Application Support/com.example.live");
        fs::create_dir_all(&data).unwrap();
        fs::write(data.join("state.bin"), "x").unwrap();

        let roots = LeftoverRoots {
            user_library: home.join("Library"),
            system_library: base.join("Library"),
            app_roots: vec![apps.clone()],
            extra_bundles: Vec::new(),
        };

        let stopped = Control::default();
        stopped.stop();
        assert!(scan_leftovers_in(&roots, &stopped).items.is_empty());

        assert!(!is_safe_leftover_path_in(
            &data,
            CleanCategory::Leftover,
            &roots
        ));

        let linked_target = base.join("Outside.app");
        let linked_plist = linked_target.join("WrappedBundle/Info.plist");
        fs::create_dir_all(linked_plist.parent().unwrap()).unwrap();
        fs::write(
            &linked_plist,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <plist version=\"1.0\"><dict>\
             <key>CFBundleIdentifier</key><string>com.example.ioslink</string>\
             </dict></plist>",
        )
        .unwrap();
        std::os::unix::fs::symlink(&linked_target, apps.join("Outside.app")).unwrap();
        let ios_data = home.join("Library/Application Support/com.example.ioslink");
        fs::create_dir_all(&ios_data).unwrap();
        assert!(!is_safe_leftover_path_in(
            &ios_data,
            CleanCategory::Leftover,
            &roots
        ));

        let launch_dir = home.join("Library/LaunchAgents");
        fs::create_dir_all(&launch_dir).unwrap();
        let non_helper_plist = launch_dir.join("com.example.agent.plist");
        fs::write(
            &non_helper_plist,
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
             <plist version=\"1.0\"><dict>\
             <key>Label</key><string>com.example.agent</string>\
             <key>Program</key><string>/bin/sh</string>\
             </dict></plist>",
        )
        .unwrap();
        assert!(!is_safe_leftover_path_in(
            &non_helper_plist,
            CleanCategory::Leftover,
            &roots
        ));

        let symlink_data = home.join("Library/Application Support/com.example.link");
        std::os::unix::fs::symlink(&data, &symlink_data).unwrap();
        assert!(!is_safe_leftover_path_in(
            &symlink_data,
            CleanCategory::Leftover,
            &roots
        ));
    }

    /// Reads this Mac's real folders and prints what the scan lists. Moves
    /// nothing. Run with `cargo test live_leftovers -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_leftovers_scan_prints_and_moves_nothing() {
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let started = std::time::Instant::now();
        let result = scan_leftovers(&home, &Control::default());
        for item in &result.items {
            println!(
                "{:?}\t{}\t{}\t{}",
                item.category,
                item.bytes,
                item.path.display(),
                item.note.as_deref().unwrap_or_default()
            );
        }
        println!(
            "{} items, {} errors, {:?}",
            result.items.len(),
            result.errors.len(),
            started.elapsed()
        );
        for error in &result.errors {
            println!("error\t{error}");
        }
    }
}
