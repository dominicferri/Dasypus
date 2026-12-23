# ADR-0010: AI cache in-use check and prune

Status: accepted, 2026-12-05. Quit added 2026-12-05. Program names extended 2026-12-22.

## Context

The AI leftovers section lists ten known caches of AI tools. Moving a cache to the Trash while its tool runs can break that tool: an MCP server started by `npx` runs from `~/.npm/_npx/<hash>/`, a server started by `uvx` runs a Python from `~/.cache/uv/archive-v0/<hash>/`, and Codex and Claude read their caches while they run.

Some tools ship their own command that removes only the cache entries they no longer need. For these ten caches:

| Cache | Prune command | Source |
| --- | --- | --- |
| `~/.cache/uv` | `uv cache prune` removes unused cache entries and centralized project environments. uv locks the cache while other uv commands run and waits for them, 5 minutes by default (`UV_LOCK_TIMEOUT`). `uv cache clean` removes every entry. | https://docs.astral.sh/uv/concepts/cache/, https://docs.astral.sh/uv/reference/environment/ |
| `~/.npm/_npx` | None. `npm cache npx rm` removes given entries or all entries; `npm cache verify` works on the package cache, not on `_npx`. | https://docs.npmjs.com/cli/v11/commands/npm-cache |
| `~/.codex/.tmp`, `~/.codex/tmp`, `~/.codex/cache` | None. `codex --help` lists no cache command. | `codex --help` |
| `~/.cache/whisper` | None. `whisper --help` only offers `--model_dir`. | `whisper --help` |
| `~/.cache/torch` | None. `torch.hub` has no cleanup function: "By default, we don't clean up files after loading it." | https://docs.pytorch.org/docs/stable/hub.html |
| `~/Library/Caches/claude-cli-nodejs` | None. `claude --help` lists no cache command. | `claude --help` |
| `~/Library/Application Support/Claude/Cache` | None. The desktop app has no command line. | |
| `~/.firecrawl` | None. `firecrawl --help` lists no cache command. | `firecrawl --help` |

## Decision

- Each entry of `CACHES` in `src/ai_leftovers.rs` holds its owner process names and its prune command, if any.
- A cache is in use when a running process's program name is one of its owners, or when any process's command line names the cache folder or a path inside it. The program name is the last path part of the first word of the command line. When that program is `node`, `bun`, `deno` or a `python`, the last path part of the second word counts too, so `node /opt/homebrew/bin/codex` counts as `codex`. Owner names: `uv` and `uvx` for `.cache/uv`; `npx` and `npm` for `.npm/_npx`; `codex` and `Codex` for the three `.codex` caches; `whisper`; `claude` for the command-line cache; `Claude` for the desktop app cache; `firecrawl`. `.cache/torch` has no owner name, because any Python can load it; only the path rule applies.
- Since 2026-12-22 three more kinds of command line count. `ps` prints the same space inside a path and before an argument. When the path of an app bundle holds a space, as in `/Applications/AI Tools/Claude.app/Contents/MacOS/Claude`, the first word is only a part of the path. So the name after `Contents/MacOS/` counts as well. The interpreter names match in any letter case, because the framework build of Python runs as `Python`. Options before the script are skipped, so `node --no-warnings /opt/homebrew/bin/codex` counts as `codex`. A word right after an option counts too, because it can be the script or the value of that option. After `-m` the module name is the last word that counts, so `python3 -m whisper` counts as `whisper`.
- These rules can also match a program that does not use the cache. The cache then stays locked, and the details panel lists that program with a Quit… button. The first quit dialog shows its full command line before anything stops.
- The process list is read once per scan and once per move check with `/bin/ps -A -ww -o pid=,ppid=,uid=,args=`. Dasypus itself is left out. When the list cannot be read or is empty, every cache counts as in use.
- The scan keeps which processes made each cache count as in use: PID, owning user ID, the full command line, and a short command for display. The short command is the program name and the next three words, a word that starts with `/` shortened to its last path part, with control and invisible format characters removed and cut to 60 characters.
- The details panel of an in-use cache lists those processes, one line each, PID then short command, at most 8 lines, then "and N more".
- An in-use cache is listed with its size as "AI tool cache, in use" and can never be ticked. Right before a move, the guard reads the process list again and refuses a cache that is now in use.
- Only `.cache/uv` gets Prune. Prune is offered whether or not the cache is in use, because uv's own lock protects running uv commands.
- Prune runs `uv cache prune --cache-dir <cache> --no-config` after a review that shows the exact command, says that uv removes the entries itself and that they do not go to the Trash, and names the cache folder. `--cache-dir` makes uv prune the listed folder whatever its settings say; `--no-config` stops it reading `uv.toml` files.
- `uv` is looked for at `/opt/homebrew/bin/uv` and `/usr/local/bin/uv` (Homebrew), `~/.local/bin/uv` (standalone installer) and `~/.cargo/bin/uv` (Cargo and older installers), in that order. The file found must pass the Homebrew ownership rule after symlinks are resolved: owned by this user, or by root and not writable by group or others. When none passes, no Prune is offered and the details panel says why.
- The command runs with a cleared environment plus `HOME`, `USER`, `LANG`, `LC_ALL`, `TMPDIR`, `PATH=/usr/bin:/bin:/usr/sbin:/sbin` and `UV_LOCK_TIMEOUT=30`. Each argument is passed separately, stdin is empty, and no shell is used. The 30-second lock timeout keeps a long-running uv command from holding the app busy for 5 minutes; uv then gives up and removes nothing.
- Right before the run, the cache and the tool are looked up again. The command runs only when it is the same as the one reviewed.
- When uv processes run, the review says "uv is busy", names what holds the lock, says that Prune waits up to 30 seconds and may stop without removing anything, and lists the processes that use the cache, in the same form as the details panel.
- After the run, the status bar and Activity show uv's last line of output, or its error, with control characters removed and cut to 160 characters. When uv gave up waiting for its lock, the status bar says so in plain words and names up to 3 PIDs still using the cache, then "and N more"; the Activity entry lists every one with its full command line. The section is scanned again, which measures the cache again.

### Quit

- Each process line in the details panel has a Quit… button. When more than one process is listed, Quit all… quits all of them. Quit is offered only in AI leftovers.
- Quit takes two dialogs. The first lists the PID and full command line of each chosen process and says: "This stops the tool now. Unsaved work in it is lost, and an agent or server that uses it will lose its connection." Its buttons are Cancel and Continue. The second asks "Quit N processes?", lists the PIDs again, and has Cancel and Quit; Quit has the same style as Uninstall. In both, Cancel has the focus, and Return and Escape cancel.
- Quit sends `SIGTERM` to each process, then waits up to 5 seconds in the background for each one to end. A process that still runs is named in the status bar, and its line offers Force quit…, which has one dialog with Cancel and Force Quit and sends `SIGKILL`.
- Right before each signal, one function (`check_signal` in `src/ai_leftovers.rs`) checks the process, and nothing is sent unless every check passes: the latest scan listed the process for that cache with the same command line; the process list, read again just then, can be read; it still has that PID with exactly the command line the dialog showed, so a reused PID is refused; the process belongs to this user, never another user or root; and the PID is above 1, is not Dasypus, and is not a process that started Dasypus, found by following parent PIDs.
- After a quit, Activity gets one entry per process with its PID, short command, signal and result, the status bar gives the number that quit and the number that did not, and the section is scanned again.
- `SystemProcesses::signal` is the only code that sends a real signal. It refuses a PID of 1 or less, so a group is never signalled.
