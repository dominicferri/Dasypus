# ADR-0007: Terminal chats

Status: accepted, 2026-12-04

## Context

Command-line AI assistants keep each saved conversation on disk. Some stores keep one conversation as one file or folder, with a few side files and folders named after the same id. Other stores keep every conversation as rows in one database, together with settings, accounts and other data that must not be lost. Next to the conversations, the same folders hold other files:

- settings
- keys
- agent memory
- prompt history files shared by all conversations
- each tool's own index of its conversations

A conversation can be in use: an assistant still writes it, or holds it open to resume it.

## Decision

- One conversation is one row. Moving it moves every path that belongs to it. That is the transcript, file or folder, plus the side paths with the same id. The shapes are fixed in `src/terminal_chats.rs`:
  - Claude Code: `~/.claude/projects/<dir>/<uuid>.jsonl`, with `projects/<dir>/<uuid>/`, `file-history/<uuid>/`, `session-env/<uuid>/`, `debug/<uuid>.txt` and `tasks/<uuid>/`. Copies in the same format: `~/.config/glm-claude/projects/<dir>/<uuid>.jsonl` and `~/Library/Application Support/agent-wrangler/claude/<uuid>/projects/<dir>/<uuid>.jsonl`, each with the `<uuid>/` folder beside it.
  - Codex: `~/.codex/sessions/YYYY/MM/DD/rollout-<time>-<uuid>.jsonl` and `~/.codex/archived_sessions/rollout-<time>-<uuid>.jsonl`, with `generated_images/<uuid>/`, `shell_snapshots/<uuid>.<n>.sh` and `tui-thread-reference-capabilities/<uuid>`.
  - Gemini CLI: `~/.gemini/tmp/<project>/chats/session-*.jsonl`, with `chats/<sessionId>/` and `tool-outputs/session-<sessionId>/`, where the session id is read from the transcript's first line.
  - Antigravity: `~/.gemini/antigravity-cli/conversations/<uuid>.db`, with `brain/<uuid>/`, `presence/<uuid>.lock`, `implicit/<uuid>.pb` and `annotations/<uuid>.pbtxt`.
  - Folders: `~/.cursor/projects/<slug>/agent-transcripts/<uuid>/`, `~/.kimi-code/sessions/wd_*/session_<uuid>/`, `~/.kimi/sessions/<hash>/<uuid>/` and `~/.grok/sessions/<cwd>/<uuid>/`.
  - Reasonix: `~/.reasonix/projects/<dir>/sessions/<prefix>.jsonl`, where the prefix is `YYYYMMDD-HHMMSS.nnnnnnnnn-<model>`, with the same prefix followed by `.events.jsonl`, `.jsonl.meta`, `.display-index.json`, `.event-index.json`, `.recovery.json` or `.ckpt`. Other names in the folder, such as `.inbox` folders and lock files, are not part of a conversation.
  - Pi: `~/.pi/agent/sessions/--<path>--/<time>_<uuid>.jsonl`, where the time is `YYYY-MM-DDTHH-MM-SS-mmmZ`.
  - Qwen Code: `~/.qwen/projects/<project>/chats/<uuid>.jsonl`, with `chats/<uuid>.runtime.json`.
  - Continue CLI: `~/.continue/sessions/<uuid>.json`. The index `sessions.json` in the same folder is not part of a conversation.
  - Qoder CLI: `~/.qoder/projects/<project>/<uuid>.jsonl`. `state.json` is not part of a conversation.
  - GitHub Copilot CLI: `~/.copilot/session-state/<uuid>/`.
  - OpenHands CLI: `~/.openhands/conversations/<id>/`, where the id is a UUID or 32 lowercase hex digits, and the folder holds an `events/` folder.
  - Mistral Vibe: `~/.vibe/logs/session/<prefix>_<YYYYMMDD>_<HHMMSS>_<shortid>/`, where the folder holds a `messages.jsonl` file.
  - Codebuff: `~/.config/manicode/projects/<project>/chats/<time>/`, where the time is `YYYY-MM-DDTHH-MM-SS.mmmZ`.
- The guard is an allow-list. A path moves only when all of these are true:
  - it has one of these shapes at the right depth, with a UUID or the expected name
  - it is not a symlink
  - it has no symlink between the home folder and itself
  - it resolves inside the real home folder
  - it matches the identity the scan recorded
  - its conversation is not in use when the move runs

  Every other path under these folders is refused. A side path moves only while the main path of its conversation is still in place, so the main path moves last.
- The folders on the way to a conversation are entered only when they are real folders, never through a symlink.
- Stores kept as rows in a database are shown as read-only rows with "Kept in a database together with settings. Clear these inside the tool." and Show in Finder: OpenCode, Crush, cagent, Claude Science and Cursor editor chats, Kilo Code (`~/.local/share/kilo/kilo.db`), Goose (`~/.local/share/goose/sessions/sessions.db`), llm (`~/Library/Application Support/io.datasette.llm/logs.db`), Zed (`~/Library/Application Support/Zed/threads/threads.db`) and ZCode (`~/.zcode/cli/db/db.sqlite`). Moving the database file would remove settings and every other conversation with it, and removing one conversation would need a database write.
- A conversation is in use, shown greyed and not tickable, when:
  - any file in it changed in the last 10 minutes, or one of its folders cannot be read.
  - for Claude Code, its id is the `sessionId` of a `sessions/<pid>.json` file whose process is alive.
  - for Codex, `~/.codex/thread-writer-locks/<uuid>.lock` exists and the transcript changed in the last 24 hours.
  - for Antigravity, a `-wal` or `-shm` file is beside its `.db`.
  - for Qwen Code, its `<uuid>.runtime.json` file exists.
  The scan checks this, and the move checks it again for each path.
- The scan reads only the keys it shows:
  - Claude Code: `timestamp`, `cwd` of a user record and the last `aiTitle`
  - Codex: `cwd` and `timestamp` of the first record's payload
  - Gemini CLI: `sessionId` and `startTime`
  - Kimi Code: `title`, `cwd` and `createdAt`
  - Reasonix: `created_at` and `model`
  - Grok: `session_summary` and `created_at`

  The newer stores show no keys. Their rows show the project folder name where the path has one, and the file times.

  It reads the start or end of a transcript, or a small state file, up to a size limit. In a Codex first line, the two values are found from the text of their keys. The rest of the line, which holds the instructions text, is not parsed. A key in quotes followed by a colon cannot sit inside a JSON string, where quotes are escaped. Message text, prompts and previews are never kept or shown. A file that cannot be parsed gives a row without a title.

## Not rewritten

- Prompt history files shared by all conversations: `~/.claude/history.jsonl`, `~/.codex/history.jsonl`, `~/.codex/session_index.jsonl`, `~/.gemini/tmp/<project>/logs.json`, `~/.gemini/antigravity-cli/history.jsonl`, `~/.kimi-code/session_index.jsonl`, `~/.grok/sessions/<cwd>/prompt_history.jsonl`.
- Each tool's own index of its conversations: the Codex SQLite databases, `~/.gemini/antigravity-cli/conversation_summaries.db` and its caches, the Grok and Reasonix search databases, `~/.continue/sessions/sessions.json` and `~/.copilot/session-store.db`.

## Consequences

- A tool may still list a moved conversation, or recall its prompts. The review dialog says so.
- Put Back in the Trash restores every path of a conversation.
- A store with a new layout is not offered until its shape is added to the list.
- The AI leftovers section no longer lists Codex session months or `~/.gemini/tmp`, so that one conversation is never offered in two sections. See ADR-0006. The AI leftovers section also treats the fixed start of every store path above as protected, except where that start lies inside one of its own listed entries (the Zed threads database inside Zed's app data).
