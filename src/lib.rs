//! Scans a Mac for files that can be cleaned up, and moves the chosen ones to Trash or removes them with `brew`.
//! Scans cover caches, logs, installers, large files, build folders, apps, leftovers,
//! duplicates, terminal chats, virtual machines, and Homebrew items, with measured sizes.
//! Each move checks the item again and refuses one that changed since the scan.

pub mod ai_leftovers;
/// The Touch ID or password check before the window opens.
pub mod app_lock;
pub mod drives;
/// Groups of identical files in Desktop, Documents, and Downloads, or on a drive, with the oldest copy kept.
pub mod duplicates;
pub(crate) mod entries;
pub mod homebrew;
pub(crate) mod installed_apps;
pub(crate) mod layout;
pub mod leftovers;
/// The File and Window menus, and the answer to macOS's quit request.
pub mod macos_app;
/// Data types shared by the scans, the Trash operations, and the window.
pub mod model;
/// Size measurement, the disk map, and the scans for caches, installers, apps, large files, and build folders.
pub mod scanner;
/// Read-only system figures: CPU use, memory, disk, volume usage, and the storage breakdown.
pub mod system;
pub mod terminal_chats;
#[cfg(test)]
mod test_drive;
#[cfg(test)]
pub(crate) mod test_support;
/// Moves scanned items, apps, and disk map items to Trash after checking each one again.
pub mod trash;
pub mod virtual_machines;
