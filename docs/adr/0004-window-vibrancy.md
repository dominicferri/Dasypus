# ADR-0004: Window vibrancy

Status: accepted, 2026-12-03

## Context

The window is slightly transparent and frosted, with edges that stand out. egui draws every pixel of the window itself and has no blur, so a frosted look needs the macOS blur behind the window. AppKit provides it through `NSVisualEffectView`, which egui and eframe do not expose.

The window is a winit view whose layer hosts the Metal layer that wgpu draws into. With `with_transparent(true)`, winit makes the window non-opaque with a clear background. The wgpu surface is configured with a transparent alpha mode, which makes the Metal layer non-opaque.

## Decision

- `src/gui/vibrancy.rs` adds one `NSVisualEffectView` when the app is created. The view has these settings:
  - material under-window background
  - blending behind the window
  - state following the window's active state
  - dark appearance
  - sized with the view

  It is added below the other subviews of the window's view. Its layer gets a negative z position so it stays behind the Metal layer.
- The view is reached through the window handle eframe passes to the app. The `unsafe` code is confined to that module.
- The module returns one value, `Surface::Frosted` or `Surface::Solid`, and the theme reads only that value. It returns `Solid` and adds nothing in three cases. One is when there is no AppKit window handle (headless tests). Another is off the main thread. The last is when Reduce Transparency is on in System Settings.
- With `Frosted`, the sidebar and inspector are filled at 82% opacity (209 of 255). The content and status bar are filled at 90% (230 of 255). Table rows, text fields, dialogs and tooltips stay opaque. Secondary text is brighter with `Frosted` (`#C4CFD8` instead of `#93A2AE`). This keeps it at 4.5:1 or more over a black or a white backdrop. It gives 4.94:1 on the sidebar over white and 7.44:1 on the content over white. With the old secondary color the sidebar would give 2.99:1 over white. `Solid` keeps the old secondary color.
- The content view fills the whole window, and the title bar is transparent with no title. A transparent window with a standard title bar showed no surface behind the close, minimize and zoom buttons. The buttons now sit over the top of the sidebar, which starts 28 points lower. The top 28 points of the window drag it, and a double-click there zooms it.
- A 1 px light stroke runs just inside the window edge with a 12 px corner radius. 1 px dividers are drawn between the sidebar, the content, the inspector and the status bar in a brighter color than before.

## Consequences

- The blur is only visible in a real window. Headless tests check the fill values and that the vibrancy step is skipped without a window.
- With Reduce Transparency on when the app starts, the window looks as it did before, with the brighter edges. A change to the setting takes effect at the next start.
- The 12 px edge radius is chosen to match the window corners. If macOS draws a different radius, the light edge and the system corner will not line up.
- The order of the blur view and the Metal layer depends on AppKit keeping the layer z positions. If a macOS release changes that, the blur could cover the content, and this module is the place to change.
