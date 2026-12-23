use objc2::runtime::{AnyObject, Imp, Sel};
use objc2::{ffi, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSApplicationTerminateReply, NSMenu, NSMenuItem};
use objc2_foundation::NSString;
use std::sync::OnceLock;

static MAY_QUIT: OnceLock<Box<dyn Fn() -> bool + Send + Sync>> = OnceLock::new();

/// Adds the File and Window menus, and asks `may_quit` whenever macOS wants to end the app: Cmd-Q,
/// Quit in the Dock, log-out, restart and shutdown. The app stays open when the answer is `false`.
/// Call it once, on the main thread, after the app object has its delegate and its menu bar.
pub fn install(may_quit: impl Fn() -> bool + Send + Sync + 'static) {
    let Some(main_thread) = MainThreadMarker::new() else {
        return;
    };
    let app = NSApplication::sharedApplication(main_thread);
    if MAY_QUIT.set(Box::new(may_quit)).is_ok() {
        answer_quit_requests(&app);
        add_menus(&app, main_thread);
    }
}

type ShouldTerminate =
    extern "C-unwind" fn(&AnyObject, Sel, &NSApplication) -> NSApplicationTerminateReply;

extern "C-unwind" fn should_terminate(
    _delegate: &AnyObject,
    _selector: Sel,
    _app: &NSApplication,
) -> NSApplicationTerminateReply {
    if MAY_QUIT.get().is_none_or(|may_quit| may_quit()) {
        NSApplicationTerminateReply::TerminateNow
    } else {
        NSApplicationTerminateReply::TerminateCancel
    }
}

// ADR-0013: Quitting waits for a running job
fn answer_quit_requests(app: &NSApplication) {
    let Some(delegate) = app.delegate() else {
        return;
    };
    let delegate: &AnyObject = (*delegate).as_ref();
    // SAFETY: `should_terminate` has the signature of `-applicationShouldTerminate:`, which the
    // type string repeats: an unsigned integer, then the receiver, the selector and one object.
    unsafe {
        ffi::class_addMethod(
            std::ptr::from_ref(delegate.class()).cast_mut(),
            sel!(applicationShouldTerminate:),
            std::mem::transmute::<ShouldTerminate, Imp>(should_terminate),
            c"Q@:@".as_ptr(),
        );
    }
}

fn add_menus(app: &NSApplication, main_thread: MainThreadMarker) {
    let Some(menu_bar) = app.mainMenu() else {
        return;
    };
    let add_menu = |title: &str, items: &[(&str, Sel, &str)]| {
        let title = NSString::from_str(title);
        let menu = NSMenu::initWithTitle(NSMenu::alloc(main_thread), &title);
        for (title, action, key) in items {
            // SAFETY: each action is a method of NSWindow that takes the sender.
            unsafe {
                menu.addItemWithTitle_action_keyEquivalent(
                    &NSString::from_str(title),
                    Some(*action),
                    &NSString::from_str(key),
                );
            }
        }
        let holder = NSMenuItem::new(main_thread);
        holder.setTitle(&title);
        holder.setSubmenu(Some(&menu));
        menu_bar.addItem(&holder);
        menu
    };
    add_menu("File", &[("Close", sel!(performClose:), "w")]);
    let window = add_menu(
        "Window",
        &[
            ("Minimize", sel!(performMiniaturize:), "m"),
            ("Zoom", sel!(performZoom:), ""),
        ],
    );
    app.setWindowsMenu(Some(&window));
}
