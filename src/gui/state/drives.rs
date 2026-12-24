//! The mounted drives in the app's state: the list, the place each view
//! looks in, and what happens when a drive goes away. See ADR-0014.

use super::{MessageKind, PendingAction, Section, State, WorkerMessage, STATUS_REFRESH};
use dasypus::drives::{Drive, DriveLock};
use dasypus::model::CleanItem;
use dasypus::scanner::{Control, ScanResult, Size};
use dasypus::system::drive_trash_size;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, TryRecvError};
use std::sync::Arc;
use std::time::Instant;

/// Lists the mounted drives.
pub type DriveReader = Arc<dyn Fn() -> Vec<Drive> + Send + Sync>;

type DriveScan = fn(&Drive, &Path, &Control) -> ScanResult<CleanItem>;

/// How a view looks in a drive instead of the home folder.
pub struct DriveSpec {
    pub description: &'static str,
    pub nothing_found: &'static str,
    pub scan: DriveScan,
}

const DRIVE_NOT_SCANNED: &str = "Scan looks through the whole drive, so it takes a while. macOS may ask Dasypus for access to the drive the first time.";

/// What a finished job says about the drive it worked on.
#[derive(Debug)]
pub(super) struct DriveVisit {
    pub(super) drive: Drive,
    /// Size of the drive's Trash. None when the job did not read it, and
    /// `Some(None)` when it could not be read.
    pub(super) trash: Option<Option<Size>>,
}

impl DriveVisit {
    pub(super) fn with_trash(drive: Drive, control: &Control) -> Self {
        let trash = Some(drive_trash_size(&drive, control));
        Self { drive, trash }
    }
}

impl State {
    /// Keeps the list of mounted drives up to date from now on.
    pub fn watch_drives(&mut self, reader: DriveReader) {
        self.drive_reader = Some(reader);
    }

    /// Reads the drives away from the window's thread when a view shows them.
    /// Returns true when the list needs another look soon.
    pub(super) fn refresh_drives(&mut self) -> bool {
        if let Some(reading) = &self.drives_reading {
            match reading.try_recv() {
                Ok(drives) => {
                    self.drives_reading = None;
                    self.keep_drives(drives);
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.drives_reading = None,
            }
        }
        let Some(reader) = self.drive_reader.clone() else {
            return false;
        };
        let shows_drives = matches!(
            self.section,
            Section::Overview | Section::Status | Section::Disk
        ) || self.section.spec().on_drive.is_some();
        if !shows_drives && self.busy.is_none() {
            return false;
        }
        let is_due = self
            .drives_read_at
            .is_none_or(|read_at| read_at.elapsed() >= STATUS_REFRESH);
        if is_due && self.drives_reading.is_none() {
            let (sender, reading) = mpsc::channel();
            self.drives_reading = Some(reading);
            self.drives_read_at = Some(Instant::now());
            let waker = self.waker.clone();
            std::thread::spawn(move || {
                let delivered = sender.send(reader()).is_ok();
                if let Some(waker) = waker.filter(|_| delivered) {
                    waker();
                }
            });
        }
        true
    }

    pub(super) fn keep_drives(&mut self, mut drives: Vec<Drive>) {
        for drive in &mut drives {
            let holds_backups = self.drives.iter().any(|known| {
                known.is_same_volume(drive) && known.lock == Some(DriveLock::TimeMachine)
            });
            if holds_backups {
                drive.lock = Some(DriveLock::TimeMachine);
            }
        }
        let before = std::mem::replace(&mut self.drives, drives);
        let is_mounted_as_before = |old: &Drive| {
            self.drives.iter().any(|drive| {
                drive.is_same_volume(old) && drive.root == old.root && drive.source == old.source
            })
        };
        let gone: Vec<Drive> = before
            .into_iter()
            .filter(|old| !is_mounted_as_before(old))
            .collect();
        for drive in &gone {
            self.lose_drive(drive);
        }
        for place in self
            .places
            .iter_mut()
            .chain([&mut self.disk_drive])
            .flatten()
        {
            let same = |drive: &&Drive| drive.is_same_volume(place);
            let here = |drive: &&Drive| same(drive) && drive.root == place.root;
            if let Some(drive) = self
                .drives
                .iter()
                .find(here)
                .or(self.drives.iter().find(same))
            {
                *place = drive.clone();
            }
        }
    }

    fn lose_drive(&mut self, gone: &Drive) {
        self.drive_trash.remove(&gone.root);
        for section in Section::ALL {
            let is_there = self
                .place(section)
                .is_some_and(|drive| drive.is_same_volume(gone) && drive.root == gone.root)
                || (section == Section::Disk && self.disk_root.starts_with(&gone.root));
            if !is_there {
                continue;
            }
            let was_scanning = self.is_scanning(section);
            let was_shown = was_scanning || self.is_loaded(section);
            let reviews_it = match self.confirmation.as_ref().map(|open| &open.action) {
                Some(PendingAction::Items(reviewed, _)) => *reviewed == section,
                Some(PendingAction::Disk(..)) => section == Section::Disk,
                _ => false,
            };
            let mut text = gone.gone();
            if was_scanning {
                if let Some(summary) = &self.operation_summary {
                    text = format!("{} {text}", summary.text);
                }
                let waiting = self.waiting.filter(|&waiting| waiting != section);
                self.cancel_scan();
                self.waiting = waiting;
            }
            if reviews_it {
                self.confirmation = None;
            }
            self.forget_place(section);
            if was_shown && self.can_quit() {
                self.set_message(MessageKind::Error, text);
            }
        }
    }

    pub(super) fn forget_place(&mut self, section: Section) {
        self.discard_scan(section);
        if section == Section::Disk {
            self.disk_tree = None;
            self.disk_drive = None;
        }
    }

    pub(super) fn keep_visit(&mut self, section: Section, visit: DriveVisit) {
        let DriveVisit { drive, trash } = visit;
        if let Some(trash) = trash {
            self.drive_trash.insert(drive.root.clone(), trash);
        }
        for known in &mut self.drives {
            if known.is_same_volume(&drive) {
                known.lock = drive.lock;
            }
        }
        if section == Section::Disk {
            self.disk_drive = Some(drive);
        } else {
            self.places[section.index()] = Some(drive);
        }
    }

    pub(super) fn add_to_drive_trash(&mut self, bytes: u64) {
        let Some(drive) = &self.disk_drive else {
            return;
        };
        if let Some(Some(trash)) = self.drive_trash.get_mut(&drive.root) {
            trash.bytes = trash.bytes.saturating_add(bytes);
            trash.items = None;
        }
    }

    /// The drive that a view looks in. None for the home folder, and in the
    /// disk map for a folder on the startup disk.
    pub fn place(&self, section: Section) -> Option<&Drive> {
        match section {
            Section::Disk => self.disk_drive.as_ref(),
            section => self.places[section.index()].as_ref(),
        }
    }

    /// Lets a view look in a drive, or in the home folder for None. The list
    /// of the previous place goes, and so does a scan that waits for its
    /// turn. The new place waits for a scan of its own.
    pub fn look_in(&mut self, section: Section, place: Option<Drive>) {
        let is_same = match (self.place(section), &place) {
            (Some(now), Some(next)) => now.is_same_volume(next) && now.root == next.root,
            (None, None) => true,
            _ => false,
        };
        let is_used = self
            .busy
            .as_ref()
            .is_some_and(|busy| busy.sections.contains(&section));
        if is_same || is_used {
            return;
        }
        self.discard_scan(section);
        self.waiting = self.waiting.filter(|&waiting| waiting != section);
        self.stopped[section.index()] = false;
        self.places[section.index()] = place;
    }

    pub fn is_connected(&self, drive: &Drive) -> bool {
        self.drives.iter().any(|other| other.is_same_volume(drive))
    }

    /// What an empty view of a drive says before a scan. None for the home folder.
    pub fn drive_not_scanned(&self, section: Section) -> Option<String> {
        let drive = self.place(section)?;
        Some(if self.is_connected(drive) {
            DRIVE_NOT_SCANNED.to_string()
        } else {
            drive.gone()
        })
    }

    /// Why nothing in this view can be ticked. None when items can.
    pub fn lock_text(&self, section: Section) -> Option<String> {
        let drive = self.place(section)?;
        Some(format!("{} {}", drive.name, drive.lock?.reason()))
    }

    pub fn description(&self, section: Section) -> &'static str {
        match (self.place(section), &section.spec().on_drive) {
            (Some(_), Some(spec)) => spec.description,
            _ => section.spec().description,
        }
    }

    pub fn nothing_found(&self, section: Section) -> &'static str {
        match (self.place(section), &section.spec().on_drive) {
            (Some(_), Some(spec)) => spec.nothing_found,
            _ => section.spec().nothing_found,
        }
    }

    pub(super) fn scan_drive(&mut self, section: Section, label: &str, drive: Drive) {
        let Some(spec) = &section.spec().on_drive else {
            return;
        };
        let home = self.home.clone();
        let label = format!("{label} on {}", drive.name);
        self.spawn(label, vec![section], move |control| {
            let now = Drive::holding(&drive.root).filter(|now| now.is_same_volume(&drive));
            let Some(drive) = now else {
                return WorkerMessage::DriveGone(section, drive);
            };
            let result = (spec.scan)(&drive, &home, control);
            if control.is_stopped() {
                return WorkerMessage::Items(section, result, None);
            }
            let visit = DriveVisit::with_trash(drive, control);
            if visit.drive.is_connected() {
                WorkerMessage::Items(section, result, Some(visit))
            } else {
                WorkerMessage::DriveGone(section, visit.drive)
            }
        });
    }

    pub(super) fn drive_notes(drive: &Drive) -> Vec<String> {
        let mut notes = vec![format!(
            "The items go to the Trash on {0}. The space on {0} returns only after you empty the Trash in Finder.",
            drive.name
        )];
        if drive.is_network {
            notes.push(format!(
                "{} is a network share, and some shares have no Trash. An item that cannot go to a Trash stays in place, and the result says why.",
                drive.name
            ));
        }
        notes
    }
}

/// The top folder of the drive that `path` names, such as `/Volumes/Work`.
/// Reads nothing, so a lost network share cannot hold up the window.
pub fn drive_root(path: &Path) -> Option<PathBuf> {
    let below = path.strip_prefix("/Volumes").ok()?;
    let name = below.components().next()?;
    Some(Path::new("/Volumes").join(name))
}

#[cfg(test)]
mod tests;
