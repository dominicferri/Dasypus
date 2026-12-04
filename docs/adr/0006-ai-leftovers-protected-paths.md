# ADR-0006: AI leftovers protected paths

Status: accepted, 2026-12-03

## Context

The AI leftovers section lists caches and temporary folders of AI tools, and data folders of AI apps that are not installed. Saved conversations are listed in the Terminal chats section instead. See ADR-0007. Next to those folders, the same parent folders hold files that must never move:

- Settings, instructions, keys and credentials of command-line assistants and their editors: login tokens, API keys, agent instruction files and skills.
- A token vault, SSH keys and the GPG keyring. Without them a person loses access to other hosts and to stored secrets.
- Local memory databases, research vaults, local server installs, downloaded models and Python environments. These take hours or a paid download to rebuild, or cannot be rebuilt at all.
- Saved conversations, which an assistant may still read or resume. Each is offered once, in the Terminal chats section.

A cache folder can also be a symlink to a folder outside the home folder. It can also sit inside a parent folder that is a symlink.

## Decision

- The section works from an allow-list. A path is listed, and is moved at review time, only in two cases. It is exactly one of the known cache paths, or it is a data path of a known AI app that is not installed. `~/.gemini/tmp` is not a cache path, because it holds Gemini CLI conversations. Any other path is refused, even when it sits next to a listed one.
- `PROTECTED` in `src/ai_leftovers.rs` holds the protected paths. Matching is on the lowercased path relative to the real home folder, because macOS volumes are usually case-insensitive. Each entry has a reach:
  - Tree: the path, everything inside it, and every folder that holds it. Used for these:
    - `~/.claude`
    - `~/.config/agents`
    - `~/.vault`
    - `~/.ssh`
    - `~/.gnupg`
    - `~/.cursor`
    - `~/.grok`
    - `~/Applications/ai-memory`
    - `~/Library/Application Support/ai-memory`
    - `~/.local/share/ai-memory-project-bridge`
    - `~/.hyperresearch`
    - `~/.mcp-servers`
    - `~/.ollama`
    - `~/.mineru`
    - `~/.local/share/uv/tools`
    - `~/.venv`
    - `~/.claude-science`
    - `~/Library/Keychains`
    - the auth and settings files in `~/.codex` and `~/.gemini`
    - `~/.codex/skills`
    - the conversation folders `~/.codex/sessions`, `~/.codex/archived_sessions` and `~/.gemini/tmp`
    - the config files in `~/Library/Application Support/Claude`
  - Exact: the path and every folder that holds it, but not the folders inside it. Used for `~/.codex`, `~/.gemini`, `~/Library/Application Support/Claude`, `~/.config` and `~/.local/share`, so that only their listed children, such as `~/.codex/tmp` or `~/Library/Application Support/Claude/Cache`, can move.
  - Prefix: every home-folder entry whose name starts with the text. Used for `~/.claude.json`, so its backups are covered too.
- A path is also refused when any part of it is a folder named `models`, or when it holds a folder named `models` directly.
- A path is refused when it is a symlink or when it is missing. It is also refused when its parent folder resolves outside the home folder, or when its text has control characters or `..` parts.
- Data of an AI app is listed only when two things are true. No installed bundle has one of the app's bundle IDs or bundle ID vendor. No Applications folder holds a bundle with one of its names. The check runs again right before the move.
- Every check runs twice: during the scan, and again in the move path together with the identity check that every list item passes. A failed check refuses the item and nothing moves.

## Consequences

- A new cache path is listed only after it is added to the known list. Folders with unknown contents are never offered.
- Moves go to the Trash, so Put Back restores any item. Caches come back by themselves. App data does not.
- A cache that holds a `models` folder, such as a speech-model cache, is not offered. Its owner removes it by hand.
