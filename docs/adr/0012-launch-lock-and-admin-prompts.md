# ADR-0012: Touch ID lock, Full Disk Access check and the Homebrew password prompt

Status: accepted, 2026-12-20

## Context

The owner asked for Dasypus to ask for the administrator password or Touch ID at launch to grant permissions. A prompt at launch cannot grant the permissions Dasypus lacks:

- Full Disk Access is a privacy permission. Only the person at the Mac can turn it on, in System Settings, Privacy & Security. No password, `sudo` or Touch ID grants it, and a process that runs as root without it is refused too.
- Dasypus does not run as root. A move made as root goes to root's Trash, where Put Back does not work (see [ADR-0009](0009-single-finder-request.md)). Finder already asks for the password or Touch ID when an item needs it, once per request.
- A Homebrew cask that needs `sudo` to uninstall failed, because brew runs with no terminal and `sudo` had no way to ask (see [ADR-0005](0005-homebrew-uninstall.md)).

## Decision

1. **Lock at launch.** Before the window opens, Dasypus asks LocalAuthentication to confirm the person at the Mac (`LAPolicyDeviceOwnerAuthentication`: Touch ID, an Apple Watch, or the login password). If the person cancels or macOS refuses, Dasypus quits. The lock gives no rights. `--version`, `--help` and the password prompt below do not ask.
2. **Full Disk Access check.** At launch, Dasypus opens and closes `/Library/Application Support/com.apple.TCC/TCC.db` without reading it. Its file mode lets everyone read it, so only the privacy rules of macOS can refuse it. When macOS refuses it, Overview shows a banner with a button that opens the Full Disk Access list in System Settings, a Check again button and a Not now button. When the file is gone or fails for another reason, no banner shows.
3. **Password prompt for brew.** Dasypus sets `SUDO_ASKPASS` to its own program for every brew command. Homebrew passes `SUDO_ASKPASS` through its environment filter and then runs `sudo -A`. When `sudo` needs a password, it starts Dasypus with one argument, the prompt. Dasypus sees that `SUDO_ASKPASS` names its own program, shows a password dialog with `osascript`, and prints the answer for `sudo`. On a Mac where `pam_tid.so` is on for sudo, Touch ID answers first and the dialog does not show. Dasypus does not keep the password.

## Consequences

- Every launch of the window needs Touch ID or the password.
- The probe depends on the privacy database staying where macOS 12 to 27 keep it. If it moves, the banner never shows, and the existing note under the storage bar still names what could not be read.
- Turning on Full Disk Access cannot be automated. The banner only opens the right page.
- `sudo` can ask more than once during one uninstall, because brew can start `sudo` more than once with no terminal to remember the answer.
- Cancelling the password dialog makes that brew command fail. The failure shows in the Activity log as before.
