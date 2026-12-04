use super::theme::Surface;
use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{msg_send, MainThreadMarker};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions,
    NSView, NSVisualEffectBlendingMode, NSVisualEffectMaterial, NSVisualEffectState,
    NSVisualEffectView, NSWindowOrderingMode, NSWorkspace,
};

/// Puts the macOS behind-window blur at the back of the window and returns the
/// surface the theme draws on it. Returns [`Surface::Solid`] without changing
/// anything when the window has no AppKit view, when called off the main
/// thread, or when Reduce Transparency is on.
// ADR-0004: Window vibrancy
pub fn install(window: &impl HasWindowHandle) -> Surface {
    let Ok(handle) = window.window_handle() else {
        return Surface::Solid;
    };
    let RawWindowHandle::AppKit(appkit) = handle.as_raw() else {
        return Surface::Solid;
    };
    let Some(main_thread) = MainThreadMarker::new() else {
        return Surface::Solid;
    };
    if NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceTransparency() {
        return Surface::Solid;
    }
    // SAFETY: an AppKit window handle's `ns_view` is the window's live NSView,
    // valid while `handle` borrows the window, and this runs on the main thread.
    let view: &NSView = unsafe { appkit.ns_view.cast::<NSView>().as_ref() };
    let effect = NSVisualEffectView::initWithFrame(main_thread.alloc(), view.bounds());
    effect.setMaterial(NSVisualEffectMaterial::UnderWindowBackground);
    effect.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    effect.setState(NSVisualEffectState::FollowsWindowActiveState);
    effect.setAutoresizingMask(
        NSAutoresizingMaskOptions::ViewWidthSizable | NSAutoresizingMaskOptions::ViewHeightSizable,
    );
    // SAFETY: `NSAppearanceNameDarkAqua` is an immutable AppKit constant.
    let dark = NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua });
    effect.setAppearance(dark.as_deref());
    effect.setWantsLayer(true);
    view.addSubview_positioned_relativeTo(&effect, NSWindowOrderingMode::Below, None);
    // SAFETY: `-[NSView layer]` returns an optional CALayer, and
    // `-[CALayer setZPosition:]` takes a CGFloat, which is f64 on Apple silicon.
    unsafe {
        let layer: Option<Retained<AnyObject>> = msg_send![&*effect, layer];
        if let Some(layer) = layer {
            let _: () = msg_send![&*layer, setZPosition: -1.0_f64];
        }
    }
    Surface::Frosted
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::wgpu::rwh::{HandleError, WindowHandle};

    struct NoWindow;

    impl HasWindowHandle for NoWindow {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            Err(HandleError::Unavailable)
        }
    }

    #[test]
    fn without_a_window_the_theme_stays_solid() {
        assert_eq!(install(&NoWindow), Surface::Solid);
    }
}
