//! Asks macOS to quit this process twice: once while a job runs, and once after it. Runs on the
//! main thread with winit's own app object, and opens no window and no Dock icon.

use dasypus::macos_app;
use objc2::runtime::AnyObject;
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSEventModifierFlags};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};
use winit::application::ApplicationHandler;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
use winit::window::WindowId;

static JOB_RUNS: AtomicBool = AtomicBool::new(true);
static REFUSED: AtomicU32 = AtomicU32::new(0);

fn may_quit() -> bool {
    let job_runs = JOB_RUNS.load(Ordering::SeqCst);
    REFUSED.fetch_add(u32::from(job_runs), Ordering::SeqCst);
    !job_runs
}

fn quit_soon() {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let nothing: Option<&AnyObject> = None;
    // SAFETY: `terminate:` takes one object argument, which may be nil.
    let () = unsafe {
        msg_send![&*app, performSelector: sel!(terminate:), withObject: nothing, afterDelay: 0.05_f64]
    };
}

fn menus_after_the_app_menu() -> Vec<String> {
    let app = NSApplication::sharedApplication(MainThreadMarker::new().unwrap());
    let mut found = Vec::new();
    for holder in app.mainMenu().unwrap().itemArray().iter().skip(1) {
        let menu = holder.submenu().unwrap();
        for item in &menu.itemArray() {
            let mut how = item.action().unwrap().name().to_str().unwrap().to_string();
            let key = item.keyEquivalent().to_string().to_uppercase();
            if !key.is_empty() {
                assert_eq!(
                    item.keyEquivalentModifierMask(),
                    NSEventModifierFlags::Command
                );
                how = format!("Cmd-{key}, {how}");
            }
            found.push(format!("{} > {} ({how})", menu.title(), item.title()));
        }
    }
    found
}

fn check(test: &str, failure: Option<&str>) {
    println!("test {test} ... {}", failure.unwrap_or("ok"));
    if failure.is_some() {
        std::process::exit(101);
    }
}

struct App {
    started: Instant,
}

impl ApplicationHandler for App {
    fn resumed(&mut self, _: &ActiveEventLoop) {
        macos_app::install(may_quit);
        let expected = [
            "File > Close (Cmd-W, performClose:)",
            "Window > Minimize (Cmd-M, performMiniaturize:)",
            "Window > Zoom (performZoom:)",
        ];
        let found = menus_after_the_app_menu();
        let failure = format!("FAILED: {found:?}");
        check(
            "the_menu_bar_closes_minimizes_and_zooms_the_window",
            (found != expected).then_some(&failure),
        );
        quit_soon();
    }

    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let soon = Instant::now() + Duration::from_millis(10);
        event_loop.set_control_flow(ControlFlow::WaitUntil(soon));
        if self.started.elapsed() > Duration::from_secs(20) {
            check("macos_quits_the_app", Some("FAILED: it still runs"));
        }
        if REFUSED.load(Ordering::SeqCst) == 1 && JOB_RUNS.swap(false, Ordering::SeqCst) {
            quit_soon();
        }
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        let job_ran = JOB_RUNS.load(Ordering::SeqCst);
        check(
            "macos_quits_the_app_only_after_the_job",
            job_ran.then_some("FAILED: it ended while the job ran"),
        );
    }
}

fn main() {
    let event_loop = EventLoop::builder()
        .with_activation_policy(ActivationPolicy::Prohibited)
        .with_activate_ignoring_other_apps(false)
        .build()
        .unwrap();
    let mut app = App {
        started: Instant::now(),
    };
    event_loop.run_app(&mut app).unwrap();
}
