# ADR-0005: Homebrew uninstall

Status: accepted, 2026-12-03

## Context

The Homebrew section lists four kinds of item:

- what `brew cleanup` would remove
- taps that no installed formula or cask comes from
- cask records whose app is missing from `/Applications` and `~/Applications`
- leaf formulae whose keg is 200 MB or more

 Removing one is a real uninstall, and the review says so.

Some formulae must stay whatever the scan finds:

- A password or token vault kept as a GPG file needs `gnupg`, `pinentry` or `pinentry-mac`, and `gpgme` to open.
- Remote access and code work on a Mac depend on `git`, `gh`, `gitleaks`, `git-lfs`, `git-delta`, `git-filter-repo` and `openssh`. They also depend on `autossh`, `mosh`, `sshpass`, `rsync`, `wireguard-tools`, `protonvpn` and the `tailscale` formula and casks. Removing one can cut off access to the Mac or to other hosts.
- `openssl@3`, every `python@` version, `sqlite`, every `icu4c@` version, `node`, `ripgrep`, `ffmpeg`, `poppler`, `pandoc` and `libreoffice` are shared runtimes and tools. Scripts and other programs call them directly, outside Homebrew's dependency records.
- The `homebrew/core` and `homebrew/cask` taps hold Homebrew's own formula and cask definitions.

A formula that another installed formula or cask depends on also stays. Homebrew's own records give the dependencies, from `brew info --json=v2 --installed`. Formulae use `dependencies` and `installed[].runtime_dependencies`. Casks use `depends_on`. Formulae from a tap that Homebrew refuses to load are missing from that output. Their install receipts in the Cellar give their tap and runtime dependencies.

## Decision

- `PROTECTED` in `src/homebrew.rs` holds the list above. A trailing `*` matches any name with that start (`python@*`, `icu4c@*`, `tailscale*`). Entries with a `/` are taps.
- Protected and depended-on items are shown greyed with the reason and can never be ticked. A formula or cask also counts as protected when one of its other names is on the list. The other names are formula `aliases` and `oldnames`, and cask `old_tokens`. It counts as depended on when a dependency names it by one of those names. A pinned formula or cask is protected with the reason "Pinned in Homebrew.". The reason is that `brew uninstall` skips a pinned item and still exits 0.
- A source-built formula (an `installed` entry with `poured_from_bottle` other than `true`) also counts its `build_dependencies` as dependencies, because `brew leaves` lists build dependencies as leaves.
- The scan fails closed. When any installed formula or cask cannot be read, no formula, cask or tap can be ticked. The reason is that what depends on it cannot be known. Cannot be read means any of these:
  - a formula without a name or without a `runtime_dependencies` list
  - a runtime dependency without a `full_name`
  - an item without a `tap` or `pinned` field
  - a cask without a `url`. For a cask from a tap it refuses to load, brew info gives a stub with no download, artifacts or dependencies.
  - a Caskroom entry brew info does not describe
  - a Cellar keg brew info does not describe, when any version folder of it lacks a valid install receipt. The same applies when the keg holds no version. A valid receipt is readable and has a tap and a `runtime_dependencies` list of named entries.

  A folder or entry that cannot be read counts the same way.
- Every `brew` run sets `HOMEBREW_NO_AUTO_UPDATE`, `HOMEBREW_NO_ANALYTICS`, `HOMEBREW_NO_INSTALL_CLEANUP` and `HOMEBREW_NO_AUTOREMOVE`. It also removes `HOMEBREW_DEVELOPER` from the environment. Without `HOMEBREW_NO_AUTOREMOVE`, `brew uninstall` and `brew cleanup` also remove formulae that were installed only as dependencies and are no longer needed. Those removals include protected formulae, and none of them appear in the review. With `HOMEBREW_DEVELOPER` set, `brew untap` removes a tap that installed items still come from.
- `brew` reads these `brew.env` files:
  - `/etc/homebrew/brew.env`
  - `<prefix>/etc/homebrew/brew.env`
  - `$XDG_CONFIG_HOME/homebrew/brew.env`
  - `$HOMEBREW_XDG_CONFIG_HOME/homebrew/brew.env`
  - `~/.homebrew/brew.env`

  Their values replace the environment Dasypus sets. `brew` is not run at all when one of them does any of these:
  - turns `HOMEBREW_NO_AUTOREMOVE` off (empty, `false`, `no`, `off`, `nil` or `0`)
  - sets `HOMEBREW_DEVELOPER`
  - cannot be read
- Cleanup is offered only when `brew cleanup --dry-run` does not mention `autoremove`.
- A tap whose folder has a `cmd/` folder adds `brew` commands, so it is not listed as unused. It is refused at run time when the folder appeared after the scan.
- A cask is listed under "Casks with no app" only when none of its app artifacts exists. That means neither the full `target` path brew info records nor the app name in `/Applications` or `~/Applications`. A path that cannot be checked for a reason other than "not found" counts as present.
- The scan runs `brew tap`, `brew leaves` and `brew cleanup --dry-run` before `brew info`, so an item installed during the scan can only add to what is in use.
- Removal runs `brew uninstall --formula -- <name>`, `brew uninstall --cask -- <token>`, `brew untap -- <tap>` and `brew cleanup`. It uses the path of `brew` found in `/opt/homebrew/bin` or `/usr/local/bin`. Each argument is passed separately and never through a shell. The `--` ends brew's options, so no name is read as an option. It never passes `--force`, `--ignore-dependencies` or `--zap`, and never runs `autoremove`.
- Names are checked for their kind. A formula or cask is a bare name. It uses lowercase letters, digits and `@+._-`, starts with a letter or digit, and has no `..` and no `.rb` ending. So a tap-qualified name or a path to a local formula file is refused. A tap is exactly `user/repository`, each part following the same rule. Tap names are compared as brew resolves them. They are lowercase, without a `homebrew-` or `linuxbrew-` start on the repository. `homebrew/homebrew` and `linuxbrew/core` mean `homebrew/core`.
- Before any command runs, every item must be an item of the latest scan and must not be protected. Otherwise nothing runs. Right before each item runs, brew info, the Cellar and the Caskroom are read again. A formula or cask is skipped when any of these is true of it:
  - gained a dependent
  - was pinned
  - is no longer installed
  - comes from a different tap than at scan time
  - (for a cask) has its app in place again

  A tap is skipped when it gained an installed item or `brew` commands. When that read fails, the item and every later one, cleanup included, are reported as not run.
- A removal counts as done only when brew exits 0 and the folder is gone afterwards. The folder is the keg folder in the Cellar, the cask folder in the Caskroom or the tap folder. Otherwise the command is reported as failed with the folder that is still there. Only done removals add to the size removed.
- The review dialog is titled `Uninstall N Homebrew items?`. It states that this runs `brew uninstall`, is not a move to the Trash, and that Put Back will not work. It lists every command that will run. Cancel is the focused button.
- When a scan lists no items and had errors, the page shows "Homebrew could not be read". It shows it with the errors and the Scan again button, never "Nothing to show". A rescan after an uninstall that has errors keeps the error text in the status line instead of "List refreshed."

## Why `brew uninstall` and not the Trash

Moving a keg or a Caskroom folder to the Trash leaves some things pointing at files that are gone. These are Homebrew's links in `bin`, `lib` and `share`, its install receipts and its records. Homebrew then reports the formula as installed but broken, and the links break the tools that use them. Putting the folder back does not restore the links that Homebrew already removed or rewrote. `brew uninstall` removes the links, the keg and the records together and checks dependencies itself. So the result is a state Homebrew understands, and `brew install` brings an item back.

## Consequences

- An uninstall cannot be undone from the Trash. The dialog says so, and the Activity log records each command, its exit status and brew's output.
- A script can need a formula that no Homebrew record names. That formula can be offered if it is a large leaf and not on the list. The list is the place to add it.
- Casks that need an administrator password to uninstall get it from Dasypus's password dialog or Touch ID through `SUDO_ASKPASS` (see [ADR-0012](0012-launch-lock-and-admin-prompts.md)). If you cancel, the command fails, the failure is shown in the Activity log and the other commands still run.
- An app that was renamed or moved outside its recorded path and the app folders counts as missing, so its cask can be listed. The row's detail says so, and `brew uninstall --cask` removes the rest of the cask.
- One unreadable item anywhere blocks every formula, cask and tap until it is fixed. Cleanup stays available because it is checked by its own dry run.
- A formula with more than one version in the Cellar counts as removed only when its whole keg folder is gone.
