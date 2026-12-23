# ADR-0013: Quitting waits for a running job

Status: accepted, 2026-12-22

## Context

- Four kinds of job change something: a move to the Trash, a Homebrew uninstall, a prune, and a quit of other processes. The close button already refused to close the window while one of them ran.
- Cmd-Q, Quit in the Dock, log-out, restart and shutdown do not go through the window. macOS ended Dasypus at once, in the middle of the job, and nothing reported what had moved.
- The close button's check was part of the drawing step. The window toolkit does not draw a window that is minimized or fully covered, so a close request for such a window was not refused.
- The toolkit, winit 0.30, sets its own app delegate and stops with an error when another delegate replaces it. That delegate does not implement `applicationShouldTerminate:`, so macOS never asks whether Dasypus may quit.

## Decision

- At launch, Dasypus adds `applicationShouldTerminate:` to the class of the toolkit's delegate. The answer is `NSTerminateCancel` while one of the four jobs runs, and `NSTerminateNow` at any other time, a scan included.
- macOS asks between two frames, outside the code that draws the window. So a refused quit becomes a close request for the window, and both take the same path. The status bar says what still runs and that Dasypus closes when that is done.
- After the job, Dasypus closes by itself, but it stays open when something failed or when a dialog waits to be read.
- The check runs in the toolkit's logic step, which also runs for a window that is not drawn.
- `NSTerminateLater` is not used. AppKit describes it for an app that asks the person a question before it quits, and Dasypus asks none.

## Consequences

- A log-out, restart or shutdown that comes during a job is cancelled. Dasypus closes after the job, but the person has to log out again.
- A job that never ends keeps Dasypus open, but Force Quit still ends it.
- The answer depends on the delegate that the toolkit sets. `tests/macos_app.rs` asks macOS for a real quit during a job and after it, so a toolkit update that breaks this fails the tests. The test opens no window and shows no Dock icon.
