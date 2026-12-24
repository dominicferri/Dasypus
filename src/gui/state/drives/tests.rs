use super::super::tests::wait_idle;
use super::*;
use crate::test_drive::TestDrive;
use std::sync::mpsc::Sender;
use std::sync::Mutex;
use std::time::Duration;

fn fixture_home() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/home")
}

fn sample(name: &str) -> Drive {
    Drive {
        name: name.to_string(),
        root: Path::new("/Volumes").join(name),
        source: format!("/dev/{name}"),
        uuid: Some(name.to_string()),
        is_network: false,
        lock: None,
        total: 1_000,
        available: 400,
    }
}

fn mounted(test: &TestDrive) -> Drive {
    Drive::holding(&test.root).expect("the test drive is mounted")
}

fn looks_in(state: &State, drive: &Drive) -> bool {
    state
        .place(state.section)
        .is_some_and(|place| place.is_same_volume(drive) && place.root == drive.root)
}

fn state_with(drives: &[Drive], section: Section) -> State {
    let mut state = State::new(fixture_home(), None);
    state.drives = drives.to_vec();
    state.section = section;
    state
}

fn scanned(test: &TestDrive, section: Section) -> State {
    let drive = mounted(test);
    let mut state = state_with(std::slice::from_ref(&drive), section);
    state.look_in(section, Some(drive));
    state.scan(section);
    wait_idle(&mut state);
    state
}

fn names(state: &State, section: Section) -> Vec<&str> {
    let items = state.items(section).expect("a list section");
    items.iter().map(|item| item.name.as_str()).collect()
}

fn move_all(state: &mut State) {
    let all: Vec<usize> = (0..state.len(state.section)).collect();
    state.toggle_all(&all);
    state.review();
    assert!(state.confirmation.is_some(), "{}", state.message.text());
    state.accept_confirmation();
    wait_idle(state);
}

fn blocked_reader() -> (Sender<Vec<Drive>>, DriveReader) {
    let (sender, answers) = mpsc::channel();
    let answers = Mutex::new(answers);
    let reader = move || answers.lock().unwrap().recv().unwrap_or_default();
    (sender, Arc::new(reader))
}

fn update_until(state: &mut State, done: impl Fn(&State) -> bool) {
    for _ in 0..2_000 {
        state.update();
        if done(state) {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the state did not change");
}

#[test]
fn a_slow_drive_never_holds_up_the_window() {
    let (answer, reader) = blocked_reader();
    let mut state = state_with(&[], Section::Disk);
    state.watch_drives(reader);
    let started = Instant::now();
    assert_eq!(state.update(), Some(STATUS_REFRESH));
    state.update();
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(state.drives.is_empty());
    answer.send(vec![sample("Work")]).unwrap();
    update_until(&mut state, |state| !state.drives.is_empty());
    assert_eq!(state.drives, [sample("Work")]);
}

#[test]
fn only_views_with_drives_read_the_list_again() {
    let (_answer, reader) = blocked_reader();
    let mut state = state_with(&[], Section::Activity);
    state.watch_drives(reader);
    assert_eq!(state.update(), None);
    assert!(state.drives_reading.is_none());
    for section in [
        Section::Overview,
        Section::Status,
        Section::Disk,
        Section::Installers,
        Section::LargeFiles,
        Section::Duplicates,
        Section::BuildFolders,
        Section::VirtualMachines,
    ] {
        state.section = section;
        state.drives_reading = None;
        state.drives_read_at = None;
        assert!(state.refresh_drives(), "{section:?}");
        assert!(state.drives_reading.is_some(), "{section:?}");
    }
}

#[test]
fn a_view_lists_only_the_chosen_place() {
    let test = TestDrive::new("APFS");
    test.plant("Setup/OnDrive.dmg", 5_000);
    let section = Section::Installers;
    let mut state = state_with(&[mounted(&test)], section);
    state.scan(section);
    wait_idle(&mut state);
    let at_home = state.installer_items.clone();
    assert_eq!(at_home.len(), 4);

    state.look_in(section, Some(mounted(&test)));
    assert!(state.installer_items.is_empty() && !state.is_loaded(section));
    assert!(state.busy.is_none(), "the new place waits for a scan");
    state.scan(section);
    assert!(state
        .busy
        .as_ref()
        .is_some_and(|busy| busy.label.ends_with(&mounted(&test).name)));
    wait_idle(&mut state);
    assert_eq!(names(&state, section), ["OnDrive.dmg"]);

    state.look_in(section, None);
    state.scan(section);
    wait_idle(&mut state);
    let again: Vec<_> = state
        .installer_items
        .iter()
        .map(|item| &item.path)
        .collect();
    let before: Vec<_> = at_home.iter().map(|item| &item.path).collect();
    assert_eq!(again, before);
}

#[test]
fn the_place_stays_while_its_scan_runs() {
    let mut state = state_with(&[sample("Work")], Section::Installers);
    let scan = state.begin_job("Scanning".to_string(), false, vec![Section::Installers]);
    state.look_in(Section::Installers, Some(sample("Work")));
    assert_eq!(state.place(Section::Installers), None);
    state.look_in(Section::BuildFolders, Some(sample("Work")));
    assert_eq!(state.place(Section::BuildFolders), Some(&sample("Work")));
    drop(scan);
}

#[test]
fn reviewed_items_go_to_the_trash_of_their_drive() {
    let test = TestDrive::new("APFS");
    let planted = test.plant("Setup/Tool.dmg", 50_000);
    let drive = mounted(&test);
    let mut state = scanned(&test, Section::Installers);
    assert_eq!(state.drive_trash[&drive.root].unwrap().bytes, 0);
    state.toggle(0);
    state.review();
    let notes = state.confirmation.as_ref().unwrap().notes.join(" ");
    assert!(
        notes.contains(&format!(
            "The space on {} returns only after you empty the Trash in Finder.",
            drive.name
        )),
        "{notes}"
    );
    assert!(!notes.contains("belong to the whole Mac"), "{notes}");
    state.accept_confirmation();
    wait_idle(&mut state);
    assert!(state.message.text().starts_with("Moved 1 item"));
    assert!(!planted.exists());
    assert!(drive.trash_folder().join("Tool.dmg").exists());
    assert!(state.installer_items.is_empty(), "the list was read again");
    assert!(state.drive_trash[&drive.root].unwrap().bytes >= 50_000);
}

#[test]
fn a_drive_removed_before_the_move_fails_by_name_and_empties_the_list() {
    let test = TestDrive::new("APFS");
    test.plant("Setup/A.dmg", 5_000);
    test.plant("Setup/B.dmg", 5_000);
    let gone = mounted(&test).gone();
    let mut state = scanned(&test, Section::Installers);
    test.eject();
    move_all(&mut state);
    let notice = state.notice.as_ref().expect("the failures are listed");
    assert_eq!(notice.lines.len(), 2);
    assert!(notice.lines.iter().all(|line| line.contains(&gone)));
    assert!(state.message.is_error());
    assert!(
        state.message.text().ends_with(&gone),
        "{}",
        state.message.text()
    );
    assert!(state.installer_items.is_empty());
    assert!(!state.is_loaded(Section::Installers));
}

#[test]
fn a_scan_of_a_removed_drive_names_the_drive() {
    let test = TestDrive::new("APFS");
    let gone = mounted(&test).gone();
    let mut state = scanned(&test, Section::BuildFolders);
    test.eject();
    state.scan(Section::BuildFolders);
    wait_idle(&mut state);
    assert_eq!(state.message.text(), gone);
    assert!(state.message.is_error());
    assert!(!state.is_loaded(Section::BuildFolders));
}

#[test]
fn a_drive_that_leaves_the_list_stops_its_scan_at_once() {
    let section = Section::LargeFiles;
    let work = sample("Work");
    let mut state = state_with(&[work.clone(), sample("Other")], section);
    state.look_in(section, Some(work.clone()));
    let scan = state.begin_job("Scanning".to_string(), false, vec![section]);
    state.scan(Section::Applications);
    let control = Arc::clone(&state.control);
    state.keep_drives(vec![sample("Other")]);
    assert!(state.busy.is_none());
    assert!(control.is_stopped());
    assert_eq!(state.message.text(), work.gone());
    assert!(state.is_waiting(Section::Applications));
    assert_eq!(state.place(section), Some(&work), "the choice stays");
    assert!(!state.is_connected(&work));
    drop(scan);

    let mut back = work;
    back.source = "/dev/disk99".to_string();
    state.keep_drives(vec![back.clone()]);
    assert_eq!(state.place(section), Some(&back), "it can be scanned again");
}

#[test]
fn a_drive_that_leaves_closes_its_review_and_no_other() {
    let test = TestDrive::new("APFS");
    test.plant("Setup/A.dmg", 5_000);
    let mut state = scanned(&test, Section::Installers);
    state.drives.push(sample("Other"));
    state.look_in(Section::LargeFiles, Some(sample("Other")));
    state.toggle(0);
    state.review();
    let own = mounted(&test);
    state.keep_drives(vec![own.clone()]);
    assert!(state.confirmation.is_some());
    assert_eq!(state.installer_items.len(), 1);
    state.keep_drives(Vec::new());
    assert!(state.confirmation.is_none());
    assert!(state.installer_items.is_empty());
    assert_eq!(state.message.text(), own.gone());
}

#[test]
fn free_space_changes_keep_the_list_and_the_choice() {
    let test = TestDrive::new("APFS");
    test.plant("Setup/A.dmg", 5_000);
    let mut state = scanned(&test, Section::Installers);
    state.toggle(0);
    let mut fuller = mounted(&test);
    fuller.available -= 4_096;
    state.keep_drives(vec![fuller.clone()]);
    assert_eq!(state.selected_total(Section::Installers).0, 1);
    assert_eq!(state.place(Section::Installers), Some(&fuller));
}

#[test]
fn nothing_on_a_locked_drive_can_be_ticked() {
    let test = TestDrive::read_only("HFS+", &[("Setup/A.dmg", 5_000)]);
    let mut state = scanned(&test, Section::Installers);
    assert_eq!(state.installer_items.len(), 1);
    assert!(!state.can_tick(0));
    state.toggle(0);
    state.toggle_all(&[0]);
    assert_eq!(state.selected_total(Section::Installers).0, 0);
    let reason = state.lock_text(Section::Installers).unwrap();
    assert!(reason.contains("is read-only"), "{reason}");
}

#[test]
fn a_backup_drive_found_by_its_scan_stays_locked() {
    let test = TestDrive::new("HFS+");
    test.plant("Setup/A.dmg", 5_000);
    let unmarked = mounted(&test);
    test.plant("Backups.backupdb/Mac/x", 10);
    let mut state = state_with(std::slice::from_ref(&unmarked), Section::Installers);
    state.look_in(Section::Installers, Some(unmarked.clone()));
    assert_eq!(state.lock_text(Section::Installers), None);
    state.scan(Section::Installers);
    wait_idle(&mut state);
    assert!(!state.can_tick(0));
    state.keep_drives(vec![unmarked]);
    assert_eq!(state.drives[0].lock, Some(DriveLock::TimeMachine));
    assert!(!state.can_tick(0));
}

#[test]
fn the_disk_map_moves_an_item_to_the_trash_of_its_drive() {
    let test = TestDrive::new("APFS");
    test.plant("Old/video.mov", 200_000);
    test.plant("Keep/notes.txt", 5_000);
    let drive = mounted(&test);
    let mut state = state_with(std::slice::from_ref(&drive), Section::Disk);
    state.open_folder(test.root.clone());
    wait_idle(&mut state);
    assert!(looks_in(&state, &drive));
    assert_eq!(state.drive_trash[&drive.root].unwrap().bytes, 0);
    let old = state
        .disk_items
        .iter()
        .position(|item| item.name == "Old")
        .unwrap();
    state.toggle(old);
    state.review();
    let notes = state.confirmation.as_ref().unwrap().notes.join(" ");
    assert!(notes.contains(&drive.name), "{notes}");
    assert!(!notes.contains("belong to the whole Mac"), "{notes}");
    state.accept_confirmation();
    wait_idle(&mut state);
    assert!(!test.root.join("Old").exists());
    assert!(drive.trash_folder().join("Old/video.mov").exists());
    assert!(!state.disk_items.iter().any(|item| item.name == "Old"));
    assert!(state.drive_trash[&drive.root].unwrap().bytes >= 200_000);

    state.open_folder(test.root.join("Keep"));
    wait_idle(&mut state);
    assert_eq!(state.disk_items.len(), 1);
    state.keep_drives(Vec::new());
    assert!(state.disk_items.is_empty() && state.disk_tree.is_none());
    assert_eq!(state.message.text(), drive.gone());
    state.open_home();
    wait_idle(&mut state);
    assert_eq!(state.place(Section::Disk), None);
}

#[test]
fn a_typed_path_is_checked_away_from_the_window() {
    for typed in [
        "/Volumes/NoSuchDisk-DasypusTest/folder",
        "/volumes/NoSuchDisk-DasypusTest",
        "~/no-such-folder",
    ] {
        let mut state = state_with(&[], Section::Disk);
        state.path_draft = typed.to_string();
        state.open_typed_folder();
        assert!(state.busy.is_some(), "the worker reads {typed}");
        wait_idle(&mut state);
        assert!(state.message.is_error());
        let text = state.message.text();
        assert!(text.starts_with(&format!("Cannot open {typed}")), "{text}");
    }
}

#[test]
fn a_drive_typed_in_other_letter_case_opens_as_that_drive() {
    let test = TestDrive::new("APFS");
    test.plant("Keep/movie.mov", 5_000);
    test.plant("Keep/old-home/Library/Preferences/a.plist", 5_000);
    let drive = mounted(&test);
    let mut state = state_with(std::slice::from_ref(&drive), Section::Disk);
    let typed = test.root.join("Keep").display().to_string();
    state.path_draft = typed.replacen("/Volumes", "/volumes", 1);
    state.open_typed_folder();
    wait_idle(&mut state);
    assert_eq!(state.disk_root, test.root.join("Keep"));
    let rows: Vec<(&str, bool, bool)> = state
        .disk_items
        .iter()
        .map(|item| (&*item.name, item.complete && item.bytes > 0, item.protected))
        .collect();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(rows.contains(&("movie.mov", true, false)), "{rows:?}");
    assert!(rows.contains(&("old-home", true, true)), "{rows:?}");
    assert!(looks_in(&state, &drive));
    state.keep_drives(Vec::new());
    assert_eq!(state.message.text(), drive.gone());
    assert!(state.disk_items.is_empty());
}

#[test]
fn a_volume_mounted_in_another_folder_opens_as_a_drive() {
    let point = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/test-scratch/mounts")
        .join(std::process::id().to_string());
    let test = TestDrive::mounted_on(&point, &[("folder/a.txt", 5_000)], true);
    let mut state = state_with(&[], Section::Disk);
    state.open_folder(test.root.clone());
    wait_idle(&mut state);
    assert!(!state.disk_items.is_empty());
    let reason = state.lock_text(Section::Disk).unwrap();
    assert!(reason.contains("is read-only"), "{reason}");
}

#[test]
fn a_drive_removed_before_a_disk_map_move_is_named_and_leaves_no_list() {
    let test = TestDrive::new("APFS");
    test.plant("Old/video.mov", 50_000);
    let drive = mounted(&test);
    let mut state = state_with(std::slice::from_ref(&drive), Section::Disk);
    state.open_folder(test.root.clone());
    wait_idle(&mut state);
    let old = state.disk_items.iter().position(|item| item.name == "Old");
    state.toggle(old.unwrap());
    state.review();
    test.eject();
    state.accept_confirmation();
    wait_idle(&mut state);
    let expected = format!("Moved 0 items to Trash; 1 failed. {}", drive.gone());
    assert_eq!(state.message.text(), expected);
    assert!(state.message.is_error());
    assert!(state.disk_items.is_empty() && state.disk_tree.is_none());
    assert_eq!(state.place(Section::Disk), None);
    state.keep_drives(Vec::new());
    assert_eq!(state.message.text(), expected, "the result stays readable");
}

#[test]
fn two_drives_with_the_same_id_are_two_places() {
    let section = Section::Installers;
    let card = sample("Card");
    let twin = Drive {
        uuid: card.uuid.clone(),
        ..sample("Card 1")
    };
    let mut state = state_with(&[card.clone(), twin.clone()], section);
    state.look_in(section, Some(twin.clone()));
    state.keep_drives(vec![card.clone(), twin.clone()]);
    assert_eq!(state.place(section), Some(&twin));
    state.keep_drives(vec![twin.clone()]);
    assert_eq!(state.place(section), Some(&twin));
    assert!(!state.message.is_error(), "the twin did not leave");
    state.keep_drives(vec![card.clone(), twin.clone()]);
    state.look_in(section, Some(card.clone()));
    assert_eq!(state.place(section), Some(&card));
}

#[test]
fn another_place_takes_back_the_scan_that_waits() {
    let mut state = state_with(&[sample("Work")], Section::Installers);
    let running = state.begin_job("Scanning".to_string(), false, vec![Section::Clean]);
    state.scan(Section::Installers);
    assert!(state.is_waiting(Section::Installers));
    state.look_in(Section::BuildFolders, Some(sample("Work")));
    assert!(state.is_waiting(Section::Installers));
    state.look_in(Section::Installers, Some(sample("Work")));
    assert!(!state.is_waiting(Section::Installers));
    drop(running);
}

#[test]
fn a_network_share_review_says_that_items_can_stay() {
    let mut share = sample("Share");
    assert_eq!(State::drive_notes(&share).len(), 1);
    share.is_network = true;
    let notes = State::drive_notes(&share);
    assert!(notes[1].contains("stays in place"), "{notes:?}");
}

#[test]
fn the_drive_of_a_path_is_its_folder_in_volumes() {
    let root = |path: &str| drive_root(Path::new(path));
    assert_eq!(root("/Volumes/Work/a/b"), Some("/Volumes/Work".into()));
    assert_eq!(root("/Volumes/Work"), Some("/Volumes/Work".into()));
    assert_eq!(root("/Volumes"), None);
    assert_eq!(root("/Users/me"), None);
}
