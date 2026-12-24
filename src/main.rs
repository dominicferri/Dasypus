//! Dasypus app: opens the cleanup window, or prints the version or usage for `--version` and `--help`.
//! When sudo starts it as `SUDO_ASKPASS` for brew, it asks for the administrator password instead.

mod gui;
#[cfg(test)]
mod test_drive;

use dasypus::app_lock::{unlock, UNLOCK_REASON};
use dasypus::homebrew::{ask_password, BrewRunner, SystemBrew};
use dasypus::macos_app;
use eframe::egui;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, PartialEq)]
enum Launch {
    Version,
    Help,
    Password,
    Window,
}

fn launch(args: &[String], askpass: Option<&Path>, me: Option<&Path>) -> Result<Launch, String> {
    if let ([_prompt], Some(askpass), Some(me)) = (args, askpass, me) {
        if same_file(askpass, me) {
            return Ok(Launch::Password);
        }
    }
    match args.first().map(String::as_str) {
        Some("--version" | "-V") if args.len() == 1 => Ok(Launch::Version),
        Some("--help" | "-h") if args.len() == 1 => Ok(Launch::Help),
        None => Ok(Launch::Window),
        // macOS passes -psn_… to apps opened from Finder on older releases.
        Some(argument) if argument.starts_with("-psn_") => Ok(Launch::Window),
        Some(argument) => Err(format!("unknown argument: {argument}. Use --help.")),
    }
}

fn same_file(first: &Path, second: &Path) -> bool {
    match (std::fs::canonicalize(first), std::fs::canonicalize(second)) {
        (Ok(first), Ok(second)) => first == second,
        _ => first == second,
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let me = std::env::current_exe().ok();
    let askpass = std::env::var_os("SUDO_ASKPASS").map(PathBuf::from);
    match launch(&args, askpass.as_deref(), me.as_deref())? {
        Launch::Version => {
            println!("Dasypus {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Launch::Help => {
            println!(
                "Dasypus {}\n\nReviewed cleanup for macOS. Open Dasypus.app to use it.\n\nUsage: Dasypus\n       Dasypus --version",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        Launch::Password => {
            println!("{}", ask_password(Path::new("/usr/bin/osascript"))?);
            return Ok(());
        }
        Launch::Window => {}
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or("HOME is not set; cannot locate your Library safely")?;
    unlock(UNLOCK_REASON)?;

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Dasypus")
            .with_inner_size([1240.0, 800.0])
            .with_min_inner_size([980.0, 620.0])
            .with_transparent(true)
            .with_fullsize_content_view(true)
            .with_titlebar_shown(false)
            .with_title_shown(false),
        ..Default::default()
    };
    eframe::run_native(
        "Dasypus",
        options,
        Box::new(move |creation| {
            let surface = gui::vibrancy::install(creation);
            let brew = SystemBrew::find().map(|brew| {
                let brew = match me {
                    Some(me) => brew.with_askpass(me),
                    None => brew,
                };
                Arc::new(brew) as Arc<dyn BrewRunner>
            });
            let mut app = gui::Dasypus::new(home, surface, brew);
            app.show_full_disk_banner_if_refused();
            app.watch_drives();
            macos_app::install(app.quit_check(&creation.egui_ctx));
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn sudo_starting_this_program_as_askpass_asks_for_the_password() {
        let me = std::env::current_exe().unwrap();
        let prompt = strings(&["Password:"]);
        assert_eq!(launch(&prompt, Some(&me), Some(&me)), Ok(Launch::Password));
        let other = Path::new("/usr/bin/ssh-askpass");
        assert!(launch(&prompt, Some(other), Some(&me)).is_err());
        assert!(launch(&prompt, None, Some(&me)).is_err());
        assert_eq!(launch(&[], Some(&me), Some(&me)), Ok(Launch::Window));
        assert!(launch(&strings(&["a", "b"]), Some(&me), Some(&me)).is_err());
    }

    #[test]
    fn an_askpass_path_through_a_link_still_names_this_program() {
        let me = std::env::current_exe().unwrap();
        let folder = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target/test-scratch")
            .join(format!("askpass-link-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let link = folder.join("Dasypus");
        std::os::unix::fs::symlink(&me, &link).unwrap();
        let prompt = strings(&["Password:"]);
        assert_eq!(
            launch(&prompt, Some(&link), Some(&me)),
            Ok(Launch::Password)
        );
    }

    #[test]
    fn the_window_opens_only_without_arguments_or_with_a_finder_serial() {
        assert_eq!(launch(&[], None, None), Ok(Launch::Window));
        assert_eq!(
            launch(&strings(&["-psn_0_1234"]), None, None),
            Ok(Launch::Window)
        );
        assert_eq!(
            launch(&strings(&["--version"]), None, None),
            Ok(Launch::Version)
        );
        assert_eq!(launch(&strings(&["-h"]), None, None), Ok(Launch::Help));
        assert!(launch(&strings(&["--help", "x"]), None, None).is_err());
        assert_eq!(
            launch(&strings(&["--version", "x"]), None, None),
            Err("unknown argument: --version. Use --help.".to_string())
        );
        assert!(launch(&strings(&["--lock-off"]), None, None).is_err());
    }
}
