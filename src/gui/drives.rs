//! How the window shows mounted drives: the "Look in" menu, the list of
//! drives, and the drive buttons of the disk map.

use super::state::{drive_root, tilde_path, Section, State};
use super::theme::{condensed, medium, CHALK, ORE, SEAM, STRATA};
use super::{elide, ratio, silt, Dasypus};
use dasypus::drives::{Drive, DriveLock};
use dasypus::model::format_bytes;
use eframe::egui::{self, Align, CornerRadius, Layout, Rect, RichText, Sense, Ui, Vec2};
use std::path::Path;

const HOME_FOLDER: &str = "Home folder";
const MENU_WIDTH: f32 = 190.0;
const MISSING_MENU_WIDTH: f32 = 340.0;
const FREE_SPACE_WIDTH: f32 = 100.0;
const BUTTON_NAME_WIDTH: f32 = 180.0;

impl Dasypus {
    /// The menu that chooses between the home folder and a drive.
    pub(super) fn look_in_menu(&mut self, ui: &mut Ui, section: Section) {
        let state = &self.state;
        let place = state.place(section);
        let (selected, menu_width) = match place {
            None => (HOME_FOLDER.to_string(), MENU_WIDTH),
            Some(drive) if state.is_connected(drive) => (drive.name.clone(), MENU_WIDTH),
            Some(drive) => {
                let name = elide(&drive.name, BUTTON_NAME_WIDTH, 7.5);
                (format!("{name} (not connected)"), MISSING_MENU_WIDTH)
            }
        };
        let is_used = state
            .busy
            .as_ref()
            .is_some_and(|busy| busy.sections.contains(&section));
        let mut chosen: Option<Option<Drive>> = None;
        ui.horizontal(|ui| {
            let label = ui.label(RichText::new("Look in").color(silt(ui)));
            ui.add_enabled_ui(!is_used, |ui| {
                ui.set_max_width(menu_width);
                egui::ComboBox::from_id_salt(("look-in", section.index()))
                    .selected_text(selected)
                    .width(MENU_WIDTH)
                    .truncate()
                    .show_ui(ui, |ui| {
                        if ui.selectable_label(place.is_none(), HOME_FOLDER).clicked() {
                            chosen = Some(None);
                        }
                        for drive in &state.drives {
                            let is_chosen = place.is_some_and(|place| {
                                place.is_same_volume(drive) && place.root == drive.root
                            });
                            if ui.selectable_label(is_chosen, &drive.name).clicked() {
                                chosen = Some(Some(drive.clone()));
                            }
                        }
                    })
                    .response
                    .labelled_by(label.id);
            });
            if let Some(facts) = drive_facts(state, section) {
                ui.add(egui::Label::new(RichText::new(facts).small().color(silt(ui))).truncate());
            }
        });
        if let Some(reason) = state.lock_text(section) {
            ui.label(RichText::new(reason).color(ORE));
        }
        ui.add_space(8.0);
        if let Some(place) = chosen {
            self.state.look_in(section, place);
        }
    }

    /// One button for each drive. Returns the drive that was clicked.
    pub(super) fn drive_buttons(&self, ui: &mut Ui, is_enabled: bool) -> Option<Drive> {
        let mut clicked = None;
        for drive in &self.state.drives {
            let name = elide(&drive.name, BUTTON_NAME_WIDTH, 7.5);
            let hint = format!(
                "Measure {}. Large drives take a while, and macOS may ask for access.",
                drive.name
            );
            if ui
                .add_enabled(is_enabled, egui::Button::new(name))
                .on_hover_text(hint)
                .clicked()
            {
                clicked = Some(drive.clone());
            }
        }
        clicked
    }
}

/// Free space and Trash size of the drive a view looks in.
pub(super) fn drive_facts(state: &State, section: Section) -> Option<String> {
    let place = state.place(section)?;
    let drive = state
        .drives
        .iter()
        .find(|drive| drive.is_same_volume(place) && drive.root == place.root)?;
    let space = format!(
        "{} free of {}",
        format_bytes(drive.available),
        format_bytes(drive.total)
    );
    Some(match trash_text(state, drive) {
        Some(text) => format!("{space} · {text}"),
        None => space,
    })
}

fn trash_text(state: &State, drive: &Drive) -> Option<String> {
    Some(match state.drive_trash.get(&drive.root)? {
        Some(size) if size.complete => format!("{} in its Trash", format_bytes(size.bytes)),
        Some(size) => format!("at least {} in its Trash", format_bytes(size.bytes)),
        None => "its Trash cannot be read".to_string(),
    })
}

/// Lists every mounted drive with its used and free space.
pub(super) fn drive_list(ui: &mut Ui, state: &State) {
    ui.label(RichText::new("Drives").font(condensed(20.0)).color(CHALK));
    ui.add_space(4.0);
    for drive in &state.drives {
        let mut detail = format!(
            "{} used of {}",
            format_bytes(drive.used()),
            format_bytes(drive.total)
        );
        let kind = match drive.lock {
            Some(DriveLock::TimeMachine) => Some("Time Machine"),
            Some(DriveLock::ReadOnly) => Some("read-only"),
            Some(DriveLock::Unchecked) => Some("not checked for backups"),
            None => drive.is_network.then_some("network share"),
        };
        for fact in kind
            .map(str::to_string)
            .into_iter()
            .chain(trash_text(state, drive))
        {
            detail.push_str(" · ");
            detail.push_str(&fact);
        }
        ui.separator();
        ui.horizontal(|ui| {
            ui.set_min_height(44.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let free = RichText::new(format!("{} free", format_bytes(drive.available)));
                ui.allocate_ui_with_layout(
                    Vec2::new(FREE_SPACE_WIDTH, ui.available_height()),
                    Layout::right_to_left(Align::Center),
                    |ui| {
                        ui.set_min_width(FREE_SPACE_WIDTH);
                        ui.label(free.font(medium(14.0)));
                    },
                );
                ui.add_space(8.0);
                use_bar(ui, ratio(drive.used(), drive.total));
                ui.add_space(8.0);
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    ui.add_space(4.0);
                    ui.add(
                        egui::Label::new(RichText::new(&drive.name).font(medium(15.0))).truncate(),
                    );
                    ui.add(
                        egui::Label::new(RichText::new(detail).small().color(silt(ui))).truncate(),
                    );
                });
            });
        });
    }
}

fn use_bar(ui: &mut Ui, share: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(120.0, 8.0), Sense::hover());
    let used = Rect::from_min_size(
        rect.min,
        Vec2::new(rect.width() * share.clamp(0.0, 1.0), rect.height()),
    );
    ui.painter().rect_filled(rect, CornerRadius::same(4), SEAM);
    ui.painter()
        .rect_filled(used, CornerRadius::same(4), STRATA[3]);
}

/// " on Work" for a view that looks in the drive Work, or nothing.
pub(super) fn on_place(state: &State, section: Section) -> String {
    state
        .place(section)
        .map_or_else(String::new, |drive| format!(" on {}", drive.name))
}

/// The folder of a listed item: below the drive that the view looks in, or
/// with `~` for the home folder.
pub(super) fn folder_text(state: &State, folder: &Path) -> String {
    match state.place(state.section) {
        Some(drive) if folder == drive.root => drive.name.clone(),
        Some(drive) => folder
            .strip_prefix(&drive.root)
            .unwrap_or(folder)
            .display()
            .to_string(),
        None => tilde_path(folder, &state.home),
    }
}

/// False at the top of the startup disk and of a drive.
pub(super) fn has_enclosing_folder(state: &State) -> bool {
    state.disk_root.parent().is_some()
        && drive_root(&state.disk_root).as_ref() != Some(&state.disk_root)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{
        assert_page_shows_in_full, fixture_home, harness, nav, settle, shot,
    };
    use super::*;
    use crate::test_drive::TestDrive;
    use dasypus::scanner::Size;
    use egui_kittest::kittest::{NodeT, Queryable};
    use egui_kittest::Harness;
    use std::path::Path;

    fn sample(name: &str, total: u64, available: u64) -> Drive {
        Drive {
            name: name.to_string(),
            root: Path::new("/Volumes").join(name),
            source: format!("/dev/{name}"),
            uuid: Some(name.to_string()),
            is_network: false,
            lock: None,
            total,
            available,
        }
    }

    fn three_drives() -> Vec<Drive> {
        let mut share = sample("Team Share", 8_000_000_000_000, 5_000_000_000_000);
        share.is_network = true;
        let mut backup = sample("Backup", 2_000_000_000_000, 300_000_000_000);
        backup.lock = Some(DriveLock::TimeMachine);
        vec![
            backup,
            share,
            sample("Work", 1_000_000_000_000, 250_000_000_000),
        ]
    }

    fn harness_with(drives: Vec<Drive>) -> Harness<'static, Dasypus> {
        let mut harness = harness(fixture_home());
        settle(&mut harness);
        harness.state_mut().state.drives = drives;
        harness.run_steps(2);
        harness
    }

    #[test]
    fn overview_opens_a_view_that_looks_in_a_drive_without_scanning_it() {
        let mut harness = harness_with(vec![sample("Work", 1_000, 400)]);
        let state = &mut harness.state_mut().state;
        state.look_in(Section::Installers, Some(sample("Work", 1_000, 400)));
        harness.get_by_label("Find installers").click();
        harness.run_steps(3);
        let state = &harness.state().state;
        assert_eq!(state.section, Section::Installers);
        assert!(state.busy.is_none() && !state.is_loaded(Section::Installers));
        assert!(
            !state.message.is_error(),
            "a scan would have found the sample drive gone"
        );
    }

    fn choose(harness: &mut Harness<'static, Dasypus>, name: &str) {
        harness
            .get_by_role_and_label(egui::Role::ComboBox, "Look in")
            .click();
        harness.run_steps(2);
        harness
            .get_by_role_and_label(egui::Role::Button, name)
            .click();
        harness.run_steps(2);
    }

    #[test]
    fn overview_and_system_list_each_drive_with_used_and_free_space() {
        let mut harness = harness_with(three_drives());
        shot(&mut harness, "drives-overview");
        for title in ["Overview", "System"] {
            nav(&mut harness, title);
            settle(&mut harness);
            harness.get_by_label("Drives");
            for text in [
                "Work",
                "750 GB used of 1.00 TB",
                "250 GB free",
                "Team Share",
                "3.00 TB used of 8.00 TB · network share",
                "1.70 TB used of 2.00 TB · Time Machine",
            ] {
                harness.get_by_label(text);
            }
        }
        shot(&mut harness, "drives-system");
        let trash = Size {
            bytes: 12_000_000,
            complete: true,
            items: None,
        };
        let state = &mut harness.state_mut().state;
        state
            .drive_trash
            .insert("/Volumes/Work".into(), Some(trash));
        state.drive_trash.insert("/Volumes/Team Share".into(), None);
        harness.run_steps(2);
        harness.get_by_label("750 GB used of 1.00 TB · 12.0 MB in its Trash");
        harness.get_by_label("3.00 TB used of 8.00 TB · network share · its Trash cannot be read");
        harness.state_mut().state.drives.clear();
        harness.run_steps(2);
        assert!(harness.query_by_label("Drives").is_none());
    }

    #[test]
    fn five_views_have_a_look_in_menu_with_home_and_every_drive() {
        let mut harness = harness_with(three_drives());
        for title in [
            "Installer files",
            "Large old files",
            "Duplicate files",
            "Build folders",
            "Virtual machines",
        ] {
            nav(&mut harness, title);
            let section = harness.state().state.section;
            choose(&mut harness, "Work");
            assert_eq!(
                harness
                    .state()
                    .state
                    .place(section)
                    .map(|drive| &*drive.name),
                Some("Work"),
                "{title}"
            );
            harness.get_by_label("250 GB free of 1.00 TB");
            harness.get_by_label_contains("on this drive");
            harness.get_by_label("Not scanned yet");
            choose(&mut harness, HOME_FOLDER);
            assert_eq!(harness.state().state.place(section), None, "{title}");
            assert!(harness.query_by_label_contains("on this drive").is_none());
        }
        for title in [
            "Caches and logs",
            "Leftovers",
            "AI leftovers",
            "Applications",
        ] {
            nav(&mut harness, title);
            settle(&mut harness);
            assert!(harness.query_by_label("Look in").is_none(), "{title}");
        }
    }

    #[test]
    fn an_empty_view_of_a_missing_drive_asks_to_connect_it() {
        let work = sample("Work", 1_000, 400);
        let mut harness = harness_with(vec![work.clone()]);
        for title in ["Installer files", "Duplicate files"] {
            nav(&mut harness, title);
            choose(&mut harness, "Work");
            harness.get_by_label_contains("Scan looks through the whole drive");
            harness.state_mut().state.drives.clear();
            harness.run_steps(2);
            harness.get_by_label(&work.gone());
            assert!(harness
                .query_by_label_contains("Scan looks through the whole drive")
                .is_none());
            harness.state_mut().state.drives = vec![work.clone()];
            harness.run_steps(2);
        }
    }

    #[test]
    fn a_long_drive_name_leaves_room_for_its_facts_and_the_buttons() {
        let long = "Photography Archive 2019 to 2026 with every raw file and the edited copies";
        for size in [Vec2::new(1240.0, 800.0), Vec2::new(980.0, 620.0)] {
            let mut harness = harness_with(vec![sample(long, 4_000_000_000_000, 12_000_000_000)]);
            harness.set_size(size);
            nav(&mut harness, "Installer files");
            let move_button = |harness: &Harness<'static, Dasypus>| {
                harness.get_by_label("Move to Trash…").rect().right()
            };
            let right_edge = move_button(&harness);
            choose(&mut harness, long);
            assert_page_shows_in_full(&harness, &["12.0 GB free of 4.00 TB"]);
            assert_eq!(move_button(&harness), right_edge);
            shot(&mut harness, "drives-long-name");

            harness.state_mut().state.drives.clear();
            harness.run_steps(2);
            let menu = harness.get_by_role_and_label(egui::Role::ComboBox, "Look in");
            let shown = menu.accesskit_node().value().unwrap_or_default();
            assert!(shown.ends_with("… (not connected)"), "{shown}");
            assert_page_shows_in_full(&harness, &[&shown]);
            assert_eq!(move_button(&harness), right_edge);
        }
    }

    #[test]
    fn the_bars_of_all_drives_start_at_the_same_place() {
        let mut drives = three_drives();
        drives.push(sample("Full", 600_000_000, 0));
        drives.push(sample("Card", 31_400_000, 27_700_000));
        let count = drives.len();
        let mut harness = harness_with(drives);
        nav(&mut harness, "System");
        let mut bars = Vec::new();
        for clipped in &harness.output().shapes {
            if let egui::Shape::Rect(bar) = &clipped.shape {
                if bar.fill == SEAM && bar.rect.size() == Vec2::new(120.0, 8.0) {
                    bars.push(bar.rect.left());
                }
            }
        }
        assert_eq!(bars.len(), count);
        assert!(bars.iter().all(|left| *left == bars[0]), "{bars:?}");
    }

    #[test]
    fn a_locked_or_missing_drive_says_so_beside_the_menu() {
        let mut harness = harness_with(three_drives());
        nav(&mut harness, "Installer files");
        choose(&mut harness, "Backup");
        harness.get_by_label_contains("Backup holds Time Machine backups");
        shot(&mut harness, "drives-locked");
        harness.state_mut().state.drives.clear();
        harness.run_steps(2);
        let menu = harness.get_by_role_and_label(egui::Role::ComboBox, "Look in");
        assert_eq!(
            menu.accesskit_node().value().as_deref(),
            Some("Backup (not connected)")
        );
    }

    #[test]
    fn a_drive_scan_fills_the_view_and_overview_names_the_place() {
        let test = TestDrive::new("APFS");
        test.plant("Setup/Tool.dmg", 50_000);
        test.plant("Top.dmg", 50_000);
        let drive = Drive::holding(&test.root).unwrap();
        let mut harness = harness_with(vec![drive.clone()]);
        nav(&mut harness, "Installer files");
        choose(&mut harness, &drive.name);
        harness.get_by_label("Scan").click();
        harness.run_steps(2);
        settle(&mut harness);
        harness.get_by_label("Select Tool.dmg").click();
        harness.run_steps(2);
        harness.get_by_label("Setup");
        assert_eq!(harness.query_all_by_label(&drive.name).count(), 1);
        shot(&mut harness, "drives-installers");
        harness.get_by_label("Move 1 item to Trash…").click();
        harness.run_steps(2);
        harness.get_by_label_contains("returns only after you empty the Trash in Finder");
        shot(&mut harness, "drives-review");
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        nav(&mut harness, "Overview");
        harness.get_by_label_contains(&format!("2 files found on {}, ", drive.name));
        assert!(
            harness
                .query_by_label_contains("Installer files 5")
                .is_none(),
            "a drive's files are no part of the startup disk bar"
        );
        assert!(test.root.join("Setup/Tool.dmg").exists());
    }

    #[test]
    fn one_click_measures_a_drive_in_the_disk_map() {
        let test = TestDrive::new("APFS");
        test.plant("Big/video.mov", 3_000_000);
        test.plant("notes.txt", 5_000);
        let drive = Drive::holding(&test.root).unwrap();
        let mut harness = harness_with(vec![drive.clone()]);
        nav(&mut harness, "Disk map");
        harness
            .get_by_role_and_label(egui::Role::Button, &drive.name)
            .click();
        harness.run_steps(2);
        settle(&mut harness);
        shot(&mut harness, "drives-disk-map");
        let state = &harness.state().state;
        assert_eq!(state.disk_root, drive.root);
        assert_eq!(state.disk_items[0].name, "Big");
        assert!(!has_enclosing_folder(state));
        harness.get_by_label_contains("0 B in its Trash");
        assert!(harness.query_by_label("Volumes").is_none());
        harness
            .state_mut()
            .state
            .open_folder(drive.root.join("Big"));
        settle(&mut harness);
        assert!(has_enclosing_folder(&harness.state().state));
        harness.get_by_label("Up").click();
        harness.run_steps(2);
        settle(&mut harness);
        assert_eq!(harness.state().state.disk_root, drive.root);
    }

    #[test]
    fn a_read_only_drive_in_the_disk_map_names_the_reason() {
        let test = TestDrive::read_only("HFS+", &[("Big/video.mov", 3_000_000)]);
        let drive = Drive::holding(&test.root).unwrap();
        let mut harness = harness_with(vec![drive.clone()]);
        nav(&mut harness, "Disk map");
        harness.state_mut().state.open_folder(drive.root.clone());
        settle(&mut harness);
        let reason = format!("{} is read-only", drive.name);
        assert!(harness.query_all_by_label_contains(&reason).count() >= 1);
        assert!(harness
            .state()
            .state
            .disk_items
            .iter()
            .all(|item| item.protected));
    }
}
