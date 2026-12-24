//! Terminal chats: the saved conversations of command-line AI assistants,
//! one entry per conversation with every file and folder that moves with it.

use crate::model::{CleanCategory, CleanItem};
use crate::scanner::{
    is_plain_absolute_path, is_uuid, item_identity, list_children, measure_all, Control, ScanResult,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

// ADR-0007: Terminal chats
const IN_USE_AGE: Duration = Duration::from_secs(10 * 60);
const CODEX_LOCK_AGE: Duration = Duration::from_secs(24 * 3_600);

/// Note shown on a row for a tool that keeps its conversations in a database.
pub const DATABASE_REASON: &str =
    "Kept in a database together with settings. Clear these inside the tool.";
const ANTIGRAVITY_NOTE: &str = "Antigravity's own list may still show this conversation.";

const HEAD_BYTES: u64 = 64 * 1024;
const TAIL_BYTES: u64 = 256 * 1024;
const CODEX_HEAD_BYTES: u64 = 1024 * 1024;
const STATE_BYTES: u64 = 256 * 1024;
const WALK_DEPTH: usize = 16;

/// Assistant whose conversation store a row comes from, in list order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum ChatTool {
    /// Claude Code transcripts in `~/.claude/projects`.
    ClaudeCode,
    /// Claude Code transcripts in `~/.config/glm-claude` and in agent-wrangler's Claude folders.
    ClaudeCopy,
    /// Codex sessions in `~/.codex`.
    Codex,
    /// Gemini CLI chats in `~/.gemini/tmp`.
    Gemini,
    /// Antigravity conversations in `~/.gemini/antigravity-cli`.
    Antigravity,
    /// Cursor agent transcripts in `~/.cursor/projects`.
    Cursor,
    /// Kimi Code sessions in `~/.kimi-code/sessions`.
    KimiCode,
    /// Kimi sessions in `~/.kimi/sessions`.
    Kimi,
    /// Reasonix sessions in `~/.reasonix/projects`.
    Reasonix,
    /// Grok sessions in `~/.grok/sessions`.
    Grok,
    /// Pi sessions in `~/.pi/agent/sessions`.
    Pi,
    /// Qwen Code chats in `~/.qwen/projects`.
    QwenCode,
    /// Continue CLI sessions in `~/.continue/sessions`.
    ContinueCli,
    /// GitHub Copilot CLI sessions in `~/.copilot/session-state`.
    CopilotCli,
    /// OpenHands CLI conversations in `~/.openhands/conversations`.
    OpenHands,
    /// Mistral Vibe sessions in `~/.vibe/logs/session`.
    MistralVibe,
    /// Qoder CLI sessions in `~/.qoder/projects`.
    Qoder,
    /// Codebuff chats in `~/.config/manicode/projects`.
    Codebuff,
    /// OpenCode database, shown but never moved.
    OpenCode,
    /// Crush database, shown but never moved.
    Crush,
    /// cagent database, shown but never moved.
    Cagent,
    /// Claude Science databases, shown but never moved.
    ClaudeScience,
    /// Cursor editor state database, shown but never moved.
    CursorEditor,
    /// Kilo Code database, shown but never moved.
    Kilo,
    /// Goose sessions database, shown but never moved.
    Goose,
    /// llm logs database, shown but never moved.
    Llm,
    /// Zed agent threads database, shown but never moved.
    Zed,
    /// ZCode database, shown but never moved.
    ZCode,
}

impl ChatTool {
    /// Every tool, in list order.
    pub const ALL: [Self; 28] = [
        Self::ClaudeCode,
        Self::ClaudeCopy,
        Self::Codex,
        Self::Gemini,
        Self::Antigravity,
        Self::Cursor,
        Self::KimiCode,
        Self::Kimi,
        Self::Reasonix,
        Self::Grok,
        Self::Pi,
        Self::QwenCode,
        Self::ContinueCli,
        Self::CopilotCli,
        Self::OpenHands,
        Self::MistralVibe,
        Self::Qoder,
        Self::Codebuff,
        Self::OpenCode,
        Self::Crush,
        Self::Cagent,
        Self::ClaudeScience,
        Self::CursorEditor,
        Self::Kilo,
        Self::Goose,
        Self::Llm,
        Self::Zed,
        Self::ZCode,
    ];

    /// Returns the tool's display name.
    pub fn name(self) -> &'static str {
        self.spec().name
    }

    /// True when the tool keeps one file or folder per conversation, so its conversations can move.
    pub fn is_movable(self) -> bool {
        matches!(self.spec().store, Store::Conversations { .. })
    }

    fn spec(self) -> &'static Spec {
        match self {
            Self::ClaudeCode => &Spec {
                name: "Claude Code",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".claude/projects/*/*"],
                    main: claude_code_main,
                    sides: claude_code_sides,
                },
            },
            Self::ClaudeCopy => &Spec {
                name: "Claude Code copies",
                store: Store::Conversations {
                    folder: false,
                    globs: &[
                        ".config/glm-claude/projects/*/*",
                        "Library/Application Support/agent-wrangler/claude/*/projects/*/*",
                    ],
                    main: claude_copy_main,
                    sides: claude_copy_sides,
                },
            },
            Self::Codex => &Spec {
                name: "Codex",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".codex/archived_sessions/*", ".codex/sessions/*/*/*/*"],
                    main: codex_main,
                    sides: codex_sides,
                },
            },
            Self::Gemini => &Spec {
                name: "Gemini CLI",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".gemini/tmp/*/chats/*"],
                    main: gemini_main,
                    sides: gemini_sides,
                },
            },
            Self::Antigravity => &Spec {
                name: "Antigravity",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".gemini/antigravity-cli/conversations/*"],
                    main: antigravity_main,
                    sides: antigravity_sides,
                },
            },
            Self::Cursor => &Spec {
                name: "Cursor agent",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".cursor/projects/*/agent-transcripts/*"],
                    main: cursor_main,
                    sides: cursor_sides,
                },
            },
            Self::KimiCode => &Spec {
                name: "Kimi Code",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".kimi-code/sessions/*/*"],
                    main: kimi_code_main,
                    sides: kimi_code_sides,
                },
            },
            Self::Kimi => &Spec {
                name: "Kimi",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".kimi/sessions/*/*"],
                    main: kimi_main,
                    sides: kimi_sides,
                },
            },
            Self::Reasonix => &Spec {
                name: "Reasonix",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".reasonix/projects/*/sessions/*"],
                    main: reasonix_main,
                    sides: reasonix_sides,
                },
            },
            Self::Grok => &Spec {
                name: "Grok",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".grok/sessions/*/*"],
                    main: grok_main,
                    sides: grok_sides,
                },
            },
            Self::Pi => &Spec {
                name: "Pi",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".pi/agent/sessions/*/*"],
                    main: pi_main,
                    sides: pi_sides,
                },
            },
            Self::QwenCode => &Spec {
                name: "Qwen Code",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".qwen/projects/*/chats/*"],
                    main: qwen_main,
                    sides: qwen_sides,
                },
            },
            Self::ContinueCli => &Spec {
                name: "Continue CLI",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".continue/sessions/*"],
                    main: continue_main,
                    sides: continue_sides,
                },
            },
            Self::CopilotCli => &Spec {
                name: "GitHub Copilot CLI",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".copilot/session-state/*"],
                    main: copilot_main,
                    sides: copilot_sides,
                },
            },
            Self::OpenHands => &Spec {
                name: "OpenHands CLI",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".openhands/conversations/*"],
                    main: openhands_main,
                    sides: openhands_sides,
                },
            },
            Self::MistralVibe => &Spec {
                name: "Mistral Vibe",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".vibe/logs/session/*"],
                    main: vibe_main,
                    sides: vibe_sides,
                },
            },
            Self::Qoder => &Spec {
                name: "Qoder CLI",
                store: Store::Conversations {
                    folder: false,
                    globs: &[".qoder/projects/*/*"],
                    main: qoder_main,
                    sides: qoder_sides,
                },
            },
            Self::Codebuff => &Spec {
                name: "Codebuff",
                store: Store::Conversations {
                    folder: true,
                    globs: &[".config/manicode/projects/*/chats/*"],
                    main: codebuff_main,
                    sides: codebuff_sides,
                },
            },
            Self::OpenCode => &Spec {
                name: "OpenCode",
                store: Store::Database {
                    glob: ".local/share/opencode/opencode.db",
                },
            },
            Self::Crush => &Spec {
                name: "Crush",
                store: Store::Database {
                    glob: ".crush/crush.db",
                },
            },
            Self::Cagent => &Spec {
                name: "cagent",
                store: Store::Database {
                    glob: ".cagent/session.db",
                },
            },
            Self::ClaudeScience => &Spec {
                name: "Claude Science",
                store: Store::Database {
                    glob: ".claude-science/orgs/*/operon-cli.db",
                },
            },
            Self::CursorEditor => &Spec {
                name: "Cursor editor",
                store: Store::Database {
                    glob: "Library/Application Support/Cursor/User/globalStorage/state.vscdb",
                },
            },
            Self::Kilo => &Spec {
                name: "Kilo Code",
                store: Store::Database {
                    glob: ".local/share/kilo/kilo.db",
                },
            },
            Self::Goose => &Spec {
                name: "Goose",
                store: Store::Database {
                    glob: ".local/share/goose/sessions/sessions.db",
                },
            },
            Self::Llm => &Spec {
                name: "llm",
                store: Store::Database {
                    glob: "Library/Application Support/io.datasette.llm/logs.db",
                },
            },
            Self::Zed => &Spec {
                name: "Zed",
                store: Store::Database {
                    glob: "Library/Application Support/Zed/threads/threads.db",
                },
            },
            Self::ZCode => &Spec {
                name: "ZCode",
                store: Store::Database {
                    glob: ".zcode/cli/db/db.sqlite",
                },
            },
        }
    }
}

pub(crate) fn chat_store_roots() -> impl Iterator<Item = &'static str> {
    ChatTool::ALL
        .into_iter()
        .flat_map(|tool| match &tool.spec().store {
            Store::Conversations { globs, .. } => *globs,
            Store::Database { glob } => std::slice::from_ref(glob),
        })
        .map(|glob| glob.split('*').next().unwrap_or(glob).trim_end_matches('/'))
}

const _: () = {
    let mut index = 0;
    while index < ChatTool::ALL.len() {
        assert!(ChatTool::ALL[index] as usize == index);
        index += 1;
    }
};

type MainFn = fn(&[&str], &Path, &Path) -> Option<PathBuf>;
type SidesFn = fn(Stored) -> Option<Sides>;

struct Spec {
    name: &'static str,
    store: Store,
}

enum Store {
    Conversations {
        folder: bool,
        globs: &'static [&'static str],
        main: MainFn,
        sides: SidesFn,
    },
    Database {
        glob: &'static str,
    },
}

struct Stored<'s, 'h> {
    main: &'s Path,
    folder: &'s Path,
    metadata: &'s fs::Metadata,
    probe: &'s mut Probe<'h>,
    details: bool,
}

struct Sides {
    id: String,
    paths: Vec<PathBuf>,
    in_use: bool,
    details: Details,
}

/// Whether a conversation can move to Trash now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChatState {
    /// Not in use, so it can move to Trash.
    Movable,
    /// A recent change, a live session, a lock, or an unreadable path marks it in use, so it stays.
    InUse,
    /// Kept as rows in a database; shown, never moved.
    Database,
}

/// One saved conversation, or one database row, on the Terminal chats page.
#[derive(Clone, Debug, PartialEq)]
pub struct Conversation {
    /// Assistant the conversation belongs to.
    pub tool: ChatTool,
    /// Session ID taken from the main path's name, or the database file name.
    pub id: String,
    /// Working folder or project folder name of the conversation. Empty when unknown.
    pub project: String,
    /// Title the tool stored for the conversation, when there is one.
    pub title: Option<String>,
    /// Time the conversation started, or the main path's creation time.
    pub started: Option<SystemTime>,
    /// Newest change time among the conversation's paths.
    pub changed: Option<SystemTime>,
    /// Total space of all paths in `paths`, in bytes, or the database file size.
    pub bytes: u64,
    /// False when part of a path could not be measured, so `bytes` is a lower bound.
    pub complete: bool,
    /// The transcript, folder, or database file Show in Finder selects.
    pub main: PathBuf,
    /// Every path that moves with the conversation, the main path last.
    pub paths: Vec<CleanItem>,
    pub state: ChatState,
    /// Extra text shown with the row, such as `DATABASE_REASON`.
    pub note: Option<String>,
    /// True when the conversation is ticked to move to Trash.
    pub selected: bool,
}

impl Conversation {
    pub fn can_move(&self) -> bool {
        self.state == ChatState::Movable
    }

    /// The title, or the start of the conversation's id.
    pub fn name(&self) -> String {
        match &self.title {
            Some(title) => title.clone(),
            None if self.state == ChatState::Database => self.tool.name().to_string(),
            None => format!(
                "Conversation {}",
                self.id.chars().take(8).collect::<String>()
            ),
        }
    }
}

struct Probe<'a> {
    home: &'a Path,
    now: SystemTime,
    live: HashMap<PathBuf, Option<HashSet<String>>>,
    listings: HashMap<PathBuf, Vec<String>>,
}

impl<'a> Probe<'a> {
    fn new(home: &'a Path, now: SystemTime) -> Self {
        Self {
            home,
            now,
            live: HashMap::new(),
            listings: HashMap::new(),
        }
    }

    fn is_live_claude(&mut self, root: &Path, id: &str) -> bool {
        self.live
            .entry(root.to_path_buf())
            .or_insert_with(|| live_claude_sessions(root))
            .as_ref()
            .is_none_or(|live| live.contains(id))
    }

    fn names(&mut self, folder: &Path) -> &[String] {
        self.listings
            .entry(folder.to_path_buf())
            .or_insert_with(|| {
                fs::read_dir(folder)
                    .map(|entries| {
                        entries
                            .flatten()
                            .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default()
            })
    }

    fn recent(&self, when: SystemTime, age: Duration) -> bool {
        !self
            .now
            .duration_since(when)
            .is_ok_and(|elapsed| elapsed >= age)
    }
}

pub(crate) fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    // SAFETY: signal 0 sends nothing; kill only reports whether the process exists.
    let result = unsafe { libc::kill(pid, 0) };
    result == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

fn live_claude_sessions(root: &Path) -> Option<HashSet<String>> {
    let mut live = HashSet::new();
    let entries = match fs::read_dir(root.join("sessions")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Some(live),
        Err(_) => return None,
    };
    for entry in entries {
        let entry = entry.ok()?;
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .and_then(|name| name.strip_suffix(".json"))
            .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|digits| digits.parse::<i32>().ok())
        else {
            continue;
        };
        if !process_alive(pid) {
            continue;
        }
        let record = read_first_json(&entry.path(), STATE_BYTES)?;
        live.insert(record.get("sessionId")?.as_str()?.to_owned());
    }
    Some(live)
}

fn is_digits(text: &str, count: usize) -> bool {
    text.len() == count && text.bytes().all(|b| b.is_ascii_digit())
}

fn is_name(text: &str) -> bool {
    has_safe_text(text) && text != "." && text != ".."
}

fn codex_id(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?;
    let split = rest.len().checked_sub(36)?;
    let (stamp, id) = (rest.get(..split)?, rest.get(split..)?);
    (stamp.len() > 1
        && stamp.ends_with('-')
        && stamp
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == ':')
        && is_uuid(id))
    .then_some(id)
}

fn shell_snapshot_id(name: &str) -> Option<&str> {
    let id = name.get(..36)?;
    let stamp = name.get(36..)?.strip_prefix('.')?.strip_suffix(".sh")?;
    (is_uuid(id) && !stamp.is_empty() && is_digits(stamp, stamp.len())).then_some(id)
}

fn is_gemini_chat(name: &str) -> bool {
    name.len() > "session-.jsonl".len() && name.starts_with("session-") && name.ends_with(".jsonl")
}

const REASONIX_SIDES: [&str; 6] = [
    ".events.jsonl",
    ".jsonl.meta",
    ".display-index.json",
    ".event-index.json",
    ".recovery.json",
    ".ckpt",
];

fn reasonix_prefix(name: &str) -> Option<(&str, &str)> {
    let bytes = name.as_bytes();
    let digits = |range: std::ops::Range<usize>| {
        bytes
            .get(range)
            .is_some_and(|part| part.iter().all(u8::is_ascii_digit))
    };
    if !(digits(0..8)
        && bytes.get(8) == Some(&b'-')
        && digits(9..15)
        && bytes.get(15) == Some(&b'.')
        && digits(16..25)
        && bytes.get(25) == Some(&b'-'))
    {
        return None;
    }
    let tail = name.get(26..)?;
    let rest = REASONIX_SIDES
        .iter()
        .copied()
        .chain(std::iter::once(".jsonl"))
        .find(|suffix| tail.ends_with(suffix))?;
    let dot = name.len() - rest.len();
    let model = name.get(26..dot)?;
    (!model.is_empty()
        && !model.starts_with('.')
        && !model.ends_with('.')
        && model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.'))
    .then(|| (name.get(..dot).unwrap_or_default(), rest))
}

fn relative_parts<'p>(path: &'p Path, home: &Path) -> Option<Vec<&'p str>> {
    path.strip_prefix(home)
        .ok()?
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect()
}

fn find_claude_main(root: &Path, id: &str) -> Option<PathBuf> {
    fs::read_dir(root.join("projects"))
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(format!("{id}.jsonl")))
        .find(|main| fs::symlink_metadata(main).is_ok())
}

fn find_codex_main(home: &Path, id: &str) -> Option<PathBuf> {
    let codex = home.join(".codex");
    let matches = |path: &Path| {
        path.file_name()
            .and_then(|name| name.to_str())
            .and_then(codex_id)
            == Some(id)
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut errors = Vec::new();
    list_children(&codex.join("archived_sessions"), &mut errors, |path| {
        candidates.push(path)
    });
    let mut level = vec![codex.join("sessions")];
    for _ in 0..3 {
        let mut next = Vec::new();
        for folder in &level {
            list_children(folder, &mut errors, |path| next.push(path));
        }
        level = next;
    }
    for folder in &level {
        list_children(folder, &mut errors, |path| candidates.push(path));
    }
    candidates
        .into_iter()
        .find(|path| matches(path) && main_of(path, home).is_some_and(|(_, main)| &main == path))
}

fn is_gemini_side_folder(path: &Path, home: &Path) -> bool {
    matches!(
        relative_parts(path, home).as_deref(),
        Some([".gemini", "tmp", _, "chats", id]) if is_uuid(id)
    )
}

fn find_gemini_main(chats: &Path, id: &str) -> Option<PathBuf> {
    fs::read_dir(chats)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(is_gemini_chat)
        })
        .find(|path| gemini_header(path).is_some_and(|header| header.id.as_deref() == Some(id)))
}

// ADR-0007: Terminal chats
fn main_of(path: &Path, home: &Path) -> Option<(ChatTool, PathBuf)> {
    let parts = relative_parts(path, home)?;
    ChatTool::ALL
        .into_iter()
        .find_map(|tool| match tool.spec().store {
            Store::Conversations { main, .. } => Some((tool, main(&parts, path, home)?)),
            Store::Database { .. } => None,
        })
}

fn join(home: &Path, items: &[&str]) -> PathBuf {
    items
        .iter()
        .fold(home.to_path_buf(), |path, part| path.join(part))
}

fn claude_main(root: PathBuf, rest: &[&str], with_sides: bool) -> Option<PathBuf> {
    match rest {
        ["projects", folder, name] if is_name(folder) => {
            let id = name.strip_suffix(".jsonl").unwrap_or(name);
            is_uuid(id).then(|| {
                root.join("projects")
                    .join(folder)
                    .join(format!("{id}.jsonl"))
            })
        }
        ["file-history" | "session-env" | "tasks", id] if with_sides && is_uuid(id) => {
            find_claude_main(&root, id)
        }
        ["debug", name] if with_sides => {
            let id = name.strip_suffix(".txt").filter(|id| is_uuid(id))?;
            find_claude_main(&root, id)
        }
        _ => None,
    }
}

fn claude_code_main(parts: &[&str], _: &Path, home: &Path) -> Option<PathBuf> {
    match parts {
        [".claude", rest @ ..] => claude_main(join(home, &parts[..1]), rest, true),
        _ => None,
    }
}

fn claude_copy_main(parts: &[&str], _: &Path, home: &Path) -> Option<PathBuf> {
    let length = match parts {
        [".config", "glm-claude", ..] => 2,
        ["Library", "Application Support", "agent-wrangler", "claude", id, ..] if is_uuid(id) => 5,
        _ => return None,
    };
    claude_main(join(home, &parts[..length]), &parts[length..], false)
}

fn codex_main(parts: &[&str], path: &Path, home: &Path) -> Option<PathBuf> {
    match parts {
        [".codex", "sessions", year, month, day, name]
            if is_digits(year, 4)
                && is_digits(month, 2)
                && is_digits(day, 2)
                && codex_id(name).is_some() =>
        {
            Some(path.to_path_buf())
        }
        [".codex", "archived_sessions", name] if codex_id(name).is_some() => {
            Some(path.to_path_buf())
        }
        [".codex", "generated_images" | "tui-thread-reference-capabilities", id] if is_uuid(id) => {
            find_codex_main(home, id)
        }
        [".codex", "shell_snapshots", name] => find_codex_main(home, shell_snapshot_id(name)?),
        _ => None,
    }
}

fn gemini_main(parts: &[&str], path: &Path, home: &Path) -> Option<PathBuf> {
    match parts {
        [".gemini", "tmp", project, "chats", name] if is_name(project) && is_gemini_chat(name) => {
            Some(path.to_path_buf())
        }
        [".gemini", "tmp", project, "chats", id] if is_name(project) && is_uuid(id) => {
            find_gemini_main(&join(home, &parts[..4]), id)
        }
        [".gemini", "tmp", project, "tool-outputs", name] if is_name(project) => {
            let id = name.strip_prefix("session-").filter(|id| is_uuid(id))?;
            find_gemini_main(&join(home, &parts[..3]).join("chats"), id)
        }
        _ => None,
    }
}

fn antigravity_main(parts: &[&str], _: &Path, home: &Path) -> Option<PathBuf> {
    let [".gemini", "antigravity-cli", kind, name] = parts else {
        return None;
    };
    let suffix = match *kind {
        "conversations" => ".db",
        "presence" => ".lock",
        "implicit" => ".pb",
        "annotations" => ".pbtxt",
        "brain" => "",
        _ => return None,
    };
    let id = name.strip_suffix(suffix).filter(|id| is_uuid(id))?;
    Some(
        join(home, &parts[..2])
            .join("conversations")
            .join(format!("{id}.db")),
    )
}

fn cursor_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".cursor", "projects", slug, "agent-transcripts", id] if is_name(slug) && is_uuid(id) => {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn kimi_code_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".kimi-code", "sessions", workspace, name]
            if workspace.starts_with("wd_")
                && is_name(workspace)
                && name.strip_prefix("session_").is_some_and(is_uuid) =>
        {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn kimi_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".kimi", "sessions", hash, id] if is_name(hash) && is_uuid(id) => Some(path.to_path_buf()),
        _ => None,
    }
}

fn reasonix_main(parts: &[&str], _: &Path, home: &Path) -> Option<PathBuf> {
    match parts {
        [".reasonix", "projects", folder, "sessions", name] if is_name(folder) => {
            let (prefix, _) = reasonix_prefix(name)?;
            Some(join(home, &parts[..4]).join(format!("{prefix}.jsonl")))
        }
        _ => None,
    }
}

fn grok_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".grok", "sessions", folder, id] if is_name(folder) && is_uuid(id) => {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn is_file_time(text: &str, fraction: u8) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 24
        && bytes.iter().enumerate().all(|(index, &byte)| match index {
            4 | 7 | 13 | 16 => byte == b'-',
            10 => byte == b'T',
            19 => byte == fraction,
            23 => byte == b'Z',
            _ => byte.is_ascii_digit(),
        })
}

fn pi_id(name: &str) -> Option<&str> {
    let (stamp, id) = name.strip_suffix(".jsonl")?.split_once('_')?;
    (is_file_time(stamp, b'-') && is_uuid(id)).then_some(id)
}

fn is_vibe_session(name: &str) -> bool {
    let word = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    };
    let mut parts = name.rsplitn(4, '_');
    let (Some(short), Some(time), Some(date), Some(prefix)) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    word(prefix) && is_digits(date, 8) && is_digits(time, 6) && word(short)
}

fn has_real(path: &Path, name: &str, folder: bool) -> bool {
    fs::symlink_metadata(path.join(name)).is_ok_and(|metadata| {
        if folder {
            metadata.is_dir()
        } else {
            metadata.is_file()
        }
    })
}

fn pi_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".pi", "agent", "sessions", folder, name]
            if folder.len() >= 4
                && folder.starts_with("--")
                && folder.ends_with("--")
                && is_name(folder)
                && pi_id(name).is_some() =>
        {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn qwen_main(parts: &[&str], _: &Path, home: &Path) -> Option<PathBuf> {
    match parts {
        [".qwen", "projects", project, "chats", name] if is_name(project) => {
            let id = name
                .strip_suffix(".runtime.json")
                .or_else(|| name.strip_suffix(".jsonl"))
                .filter(|id| is_uuid(id))?;
            Some(join(home, &parts[..4]).join(format!("{id}.jsonl")))
        }
        _ => None,
    }
}

fn continue_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".continue", "sessions", name] if name.strip_suffix(".json").is_some_and(is_uuid) => {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn copilot_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".copilot", "session-state", id] if is_uuid(id) => Some(path.to_path_buf()),
        _ => None,
    }
}

fn openhands_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".openhands", "conversations", id]
            if (is_uuid(id)
                || (id.len() == 32
                    && id
                        .bytes()
                        .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))))
                && has_real(path, "events", true) =>
        {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn vibe_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".vibe", "logs", "session", name]
            if is_vibe_session(name) && has_real(path, "messages.jsonl", false) =>
        {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn qoder_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".qoder", "projects", project, name]
            if is_name(project) && name.strip_suffix(".jsonl").is_some_and(is_uuid) =>
        {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

fn codebuff_main(parts: &[&str], path: &Path, _: &Path) -> Option<PathBuf> {
    match parts {
        [".config", "manicode", "projects", project, "chats", id]
            if is_name(project) && is_file_time(id, b'.') =>
        {
            Some(path.to_path_buf())
        }
        _ => None,
    }
}

#[cfg(test)]
thread_local! {
    static OPENS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn open_regular(path: &Path) -> Option<fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    #[cfg(test)]
    OPENS.with(|opens| opens.set(opens.get() + 1));
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    file.metadata().ok()?.is_file().then_some(file)
}

fn read_head(path: &Path, cap: u64) -> Option<String> {
    let mut bytes = Vec::new();
    open_regular(path)?.take(cap).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_tail(path: &Path, cap: u64) -> Option<String> {
    let mut file = open_regular(path)?;
    let length = file.metadata().ok()?.len();
    let start = length.saturating_sub(cap);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes).ok()?;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    Some(match (start > 0, text.find('\n')) {
        (true, Some(newline)) => text[newline + 1..].to_string(),
        (true, None) => String::new(),
        (false, _) => text,
    })
}

fn first_line(path: &Path, cap: u64) -> Option<String> {
    let head = read_head(path, cap)?;
    match head.find('\n') {
        Some(newline) => Some(head[..newline].to_string()),
        None if (head.len() as u64) < cap => Some(head),
        None => None,
    }
}

fn read_capped(path: &Path, cap: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular(path)?.take(cap).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

fn read_json(path: &Path, cap: u64) -> Option<Value> {
    serde_json::from_slice(&read_capped(path, cap)?).ok()
}

fn read_first_json(path: &Path, cap: u64) -> Option<Value> {
    serde_json::Deserializer::from_slice(&read_capped(path, cap)?)
        .into_iter()
        .next()?
        .ok()
}

// ADR-0007: Terminal chats
fn json_string_after(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let mut from = 0;
    while let Some(found) = text.get(from..)?.find(&needle) {
        let after = from + found + needle.len();
        let rest = text.get(after..)?.trim_start();
        if let Some(value) = rest.strip_prefix(':').map(str::trim_start) {
            if value.starts_with('"') {
                if let Some(Ok(parsed)) = serde_json::Deserializer::from_str(value)
                    .into_iter::<String>()
                    .next()
                {
                    return Some(parsed);
                }
            }
        }
        from = after;
    }
    None
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let day_of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn parse_rfc3339(text: &str) -> Option<SystemTime> {
    let number = |range: std::ops::Range<usize>| -> Option<i64> {
        let part = text.get(range)?;
        part.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| part.parse().ok())?
    };
    let bytes = text.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || !matches!(bytes.get(10), Some(b'T' | b't' | b' '))
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }
    let mut rest = text.get(19..)?;
    let mut nanos = 0_u32;
    if let Some(fraction) = rest.strip_prefix('.') {
        let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
        let kept = &fraction[..digits.min(9)];
        nanos = format!("{kept:0<9}").parse().ok()?;
        rest = &fraction[digits..];
    }
    let offset = match rest {
        "" | "Z" | "z" => 0,
        zone if zone.len() == 6 && zone.as_bytes()[3] == b':' => {
            let sign = match zone.as_bytes()[0] {
                b'+' => 1,
                b'-' => -1,
                _ => return None,
            };
            let hours: i64 = zone.get(1..3)?.parse().ok()?;
            let minutes: i64 = zone.get(4..6)?.parse().ok()?;
            sign * (hours * 3_600 + minutes * 60)
        }
        _ => return None,
    };
    let seconds =
        days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second - offset;
    let seconds = u64::try_from(seconds).ok()?;
    UNIX_EPOCH.checked_add(Duration::new(seconds, nanos))
}

fn parse_time(value: &Value) -> Option<SystemTime> {
    match value {
        Value::Number(number) => {
            let raw = number.as_f64()?;
            let seconds = if raw > 1e11 { raw / 1_000.0 } else { raw };
            (0.0..1e11)
                .contains(&seconds)
                .then(|| UNIX_EPOCH + Duration::from_secs_f64(seconds))
        }
        Value::String(text) => parse_rfc3339(text),
        _ => None,
    }
}

fn text_of(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|text| has_safe_text(text))
        .map(str::to_owned)
}

fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let pair = text
            .get(index + 1..index + 3)
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match (bytes[index], pair) {
            (b'%', Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8(decoded).unwrap_or_else(|_| text.to_string())
}

#[derive(Default)]
struct Details {
    project: Option<String>,
    title: Option<String>,
    started: Option<SystemTime>,
    note: Option<String>,
}

fn claude_details(main: &Path) -> Details {
    let mut details = Details::default();
    for line in read_head(main, HEAD_BYTES).unwrap_or_default().lines() {
        if details.started.is_some() && details.project.is_some() {
            break;
        }
        if !line.contains("\"timestamp\"") && !line.contains("\"cwd\"") {
            continue;
        }
        let Ok(record) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if details.started.is_none() {
            details.started = record.get("timestamp").and_then(parse_time);
        }
        if details.project.is_none() && record.get("type").and_then(Value::as_str) == Some("user") {
            details.project = text_of(&record, "cwd");
        }
    }
    details.title = read_tail(main, TAIL_BYTES)
        .unwrap_or_default()
        .lines()
        .rev()
        .filter(|line| line.contains("\"ai-title\""))
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record.get("type").and_then(Value::as_str) == Some("ai-title"))
        .find_map(|record| text_of(&record, "aiTitle"));
    details
}

fn codex_details(main: &Path) -> Details {
    let head = read_head(main, CODEX_HEAD_BYTES).unwrap_or_default();
    let line = head.lines().next().unwrap_or_default();
    let payload = line
        .find("\"payload\"")
        .and_then(|start| line.get(start..))
        .unwrap_or_default();
    Details {
        project: json_string_after(payload, "cwd").filter(|cwd| has_safe_text(cwd)),
        started: json_string_after(payload, "timestamp")
            .as_deref()
            .and_then(parse_rfc3339),
        ..Details::default()
    }
}

fn is_invisible_format(c: char) -> bool {
    matches!(
        c,
        '\u{200B}'..='\u{200F}'
            | '\u{202A}'..='\u{202E}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{2069}'
            | '\u{FEFF}'
            | '\u{2028}'
            | '\u{2029}'
            | '\u{061C}'
    )
}

fn display_text(text: &str) -> String {
    text.chars()
        .filter(|c| !is_invisible_format(*c))
        .collect::<String>()
        .trim()
        .to_string()
}

fn has_safe_text(text: &str) -> bool {
    !text.is_empty() && !text.chars().any(char::is_control)
}

struct GeminiHeader {
    id: Option<String>,
    started: Option<SystemTime>,
}

fn gemini_header(main: &Path) -> Option<GeminiHeader> {
    let header: Value = serde_json::from_str(&first_line(main, HEAD_BYTES)?).ok()?;
    Some(GeminiHeader {
        id: text_of(&header, "sessionId").filter(|id| is_uuid(id)),
        started: header.get("startTime").and_then(parse_time),
    })
}

fn state_details(file: &Path, title: &str, project: Option<&str>, started: &str) -> Details {
    let Some(state) = read_json(file, STATE_BYTES) else {
        return Details::default();
    };
    Details {
        title: text_of(&state, title),
        project: project.and_then(|key| text_of(&state, key)),
        started: state.get(started).and_then(parse_time),
        note: None,
    }
}

// ADR-0007: Terminal chats
fn newest_file_change(paths: &[PathBuf]) -> Option<Option<SystemTime>> {
    fn walk(path: &Path, depth: usize, newest: &mut Option<SystemTime>) -> Option<()> {
        let metadata = fs::symlink_metadata(path).ok()?;
        if metadata.is_dir() {
            if depth == 0 {
                return None;
            }
            for entry in fs::read_dir(path).ok()? {
                walk(&entry.ok()?.path(), depth - 1, newest)?;
            }
        } else {
            *newest = (*newest).max(Some(metadata.modified().ok()?));
        }
        Some(())
    }
    let mut newest = None;
    for path in paths {
        walk(path, WALK_DEPTH, &mut newest)?;
    }
    Some(newest)
}

fn clean_item(path: PathBuf) -> CleanItem {
    let metadata = fs::symlink_metadata(&path).ok();
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let identity = item_identity(&path);
    CleanItem {
        identity,
        modified: metadata.and_then(|metadata| metadata.modified().ok()),
        ..CleanItem::unselected(path, CleanCategory::TerminalChat, name)
    }
}

fn file_stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

fn claude_sides(stored: Stored, with_sides: bool) -> Option<Sides> {
    let Stored {
        main,
        folder,
        probe,
        details,
        ..
    } = stored;
    let id = file_stem(main);
    let mut paths = vec![folder.join(&id)];
    let root = folder.parent()?.parent()?.to_path_buf();
    if with_sides {
        for kind in ["file-history", "session-env", "tasks"] {
            paths.push(root.join(kind).join(&id));
        }
        paths.push(root.join("debug").join(format!("{id}.txt")));
    }
    let in_use = probe.is_live_claude(&root, &id);
    let mut found = Details::default();
    if details {
        found = claude_details(main);
    }
    found.project = found.project.or_else(|| Some(file_name(folder)));
    Some(Sides {
        id,
        paths,
        in_use,
        details: found,
    })
}

fn claude_code_sides(stored: Stored) -> Option<Sides> {
    claude_sides(stored, true)
}

fn claude_copy_sides(stored: Stored) -> Option<Sides> {
    claude_sides(stored, false)
}

fn codex_sides(stored: Stored) -> Option<Sides> {
    let Stored {
        main,
        metadata,
        probe,
        details,
        ..
    } = stored;
    let id = codex_id(&file_name(main))?.to_string();
    let codex = probe.home.join(".codex");
    let mut paths = vec![
        codex.join("generated_images").join(&id),
        codex.join("tui-thread-reference-capabilities").join(&id),
    ];
    let snapshots = codex.join("shell_snapshots");
    let names: Vec<String> = probe
        .names(&snapshots)
        .iter()
        .filter(|name| shell_snapshot_id(name) == Some(id.as_str()))
        .cloned()
        .collect();
    paths.extend(names.into_iter().map(|name| snapshots.join(name)));
    let locked =
        fs::symlink_metadata(codex.join("thread-writer-locks").join(format!("{id}.lock"))).is_ok();
    let changed = metadata.modified().ok();
    let in_use = locked && changed.is_none_or(|when| probe.recent(when, CODEX_LOCK_AGE));
    let mut found = Details::default();
    if details {
        found = codex_details(main);
    }
    Some(Sides {
        id,
        paths,
        in_use,
        details: found,
    })
}

fn gemini_sides(stored: Stored) -> Option<Sides> {
    let Stored {
        main,
        folder,
        details,
        ..
    } = stored;
    let header = gemini_header(main);
    let session = header.as_ref().and_then(|header| header.id.clone());
    let project = folder.parent()?.to_path_buf();
    let mut paths = Vec::new();
    if let Some(session) = &session {
        paths.push(folder.join(session));
        paths.push(
            project
                .join("tool-outputs")
                .join(format!("session-{session}")),
        );
    }
    let id = session.unwrap_or_else(|| file_stem(main));
    let mut found = Details::default();
    if details {
        found.started = header.and_then(|header| header.started);
        found.project = read_head(&project.join(".project_root"), 4_096)
            .map(|text| text.trim().to_string())
            .filter(|text| has_safe_text(text));
    }
    found.project = found.project.or_else(|| Some(file_name(&project)));
    Some(Sides {
        id,
        paths,
        in_use: false,
        details: found,
    })
}

fn antigravity_sides(stored: Stored) -> Option<Sides> {
    let Stored { main, folder, .. } = stored;
    let id = file_stem(main);
    let root = folder.parent()?.to_path_buf();
    let paths = vec![
        root.join("brain").join(&id),
        root.join("presence").join(format!("{id}.lock")),
        root.join("implicit").join(format!("{id}.pb")),
        root.join("annotations").join(format!("{id}.pbtxt")),
    ];
    let in_use = ["wal", "shm"]
        .iter()
        .any(|suffix| fs::symlink_metadata(folder.join(format!("{id}.db-{suffix}"))).is_ok());
    Some(Sides {
        id,
        paths,
        in_use,
        details: Details {
            note: Some(ANTIGRAVITY_NOTE.to_string()),
            ..Details::default()
        },
    })
}

fn cursor_sides(stored: Stored) -> Option<Sides> {
    let Stored { main, folder, .. } = stored;
    Some(Sides {
        id: file_name(main),
        paths: Vec::new(),
        in_use: false,
        details: Details {
            project: folder.parent().map(file_name),
            ..Details::default()
        },
    })
}

fn kimi_code_sides(stored: Stored) -> Option<Sides> {
    let Stored {
        main,
        folder,
        details,
        ..
    } = stored;
    let id = file_name(main)
        .strip_prefix("session_")
        .unwrap_or_default()
        .to_string();
    let mut found = Details::default();
    if details {
        found = state_details(&main.join("state.json"), "title", Some("cwd"), "createdAt");
    }
    found.project = found.project.or_else(|| Some(file_name(folder)));
    Some(Sides {
        id,
        paths: Vec::new(),
        in_use: false,
        details: found,
    })
}

fn kimi_sides(stored: Stored) -> Option<Sides> {
    let Stored { main, folder, .. } = stored;
    Some(Sides {
        id: file_name(main),
        paths: Vec::new(),
        in_use: false,
        details: Details {
            project: Some(file_name(folder)),
            ..Details::default()
        },
    })
}

fn reasonix_sides(stored: Stored) -> Option<Sides> {
    let Stored {
        main,
        folder,
        details,
        ..
    } = stored;
    let id = file_stem(main);
    let paths = REASONIX_SIDES
        .iter()
        .map(|suffix| folder.join(format!("{id}{suffix}")))
        .collect();
    let mut found = Details::default();
    if details {
        let meta = read_json(&folder.join(format!("{id}.jsonl.meta")), STATE_BYTES);
        found.started = meta
            .as_ref()
            .and_then(|meta| meta.get("created_at"))
            .and_then(parse_time);
        found.note = meta
            .as_ref()
            .and_then(|meta| text_of(meta, "model"))
            .map(|model| format!("Model: {model}"));
    }
    found.project = folder.parent().map(file_name);
    Some(Sides {
        id,
        paths,
        in_use: false,
        details: found,
    })
}

fn grok_sides(stored: Stored) -> Option<Sides> {
    let Stored {
        main,
        folder,
        details,
        ..
    } = stored;
    let mut found = Details::default();
    if details {
        found = state_details(
            &main.join("summary.json"),
            "session_summary",
            None,
            "created_at",
        );
    }
    found.project = Some(percent_decoded(&file_name(folder)));
    Some(Sides {
        id: file_name(main),
        paths: Vec::new(),
        in_use: false,
        details: found,
    })
}

fn bare_sides(id: String, project: Option<String>) -> Option<Sides> {
    Some(Sides {
        id,
        paths: Vec::new(),
        in_use: false,
        details: Details {
            project,
            ..Details::default()
        },
    })
}

fn pi_sides(stored: Stored) -> Option<Sides> {
    let id = pi_id(&file_name(stored.main))?.to_string();
    bare_sides(id, Some(file_name(stored.folder)))
}

fn qwen_sides(stored: Stored) -> Option<Sides> {
    let Stored { main, folder, .. } = stored;
    let id = file_stem(main);
    let runtime = folder.join(format!("{id}.runtime.json"));
    let in_use = fs::symlink_metadata(&runtime).is_ok();
    Some(Sides {
        id,
        paths: vec![runtime],
        in_use,
        details: Details {
            project: folder.parent().map(file_name),
            ..Details::default()
        },
    })
}

fn continue_sides(stored: Stored) -> Option<Sides> {
    bare_sides(file_stem(stored.main), None)
}

fn copilot_sides(stored: Stored) -> Option<Sides> {
    bare_sides(file_name(stored.main), None)
}

fn openhands_sides(stored: Stored) -> Option<Sides> {
    bare_sides(file_name(stored.main), None)
}

fn vibe_sides(stored: Stored) -> Option<Sides> {
    let name = file_name(stored.main);
    let short = name.rsplit('_').next().unwrap_or_default().to_string();
    bare_sides(short, None)
}

fn qoder_sides(stored: Stored) -> Option<Sides> {
    bare_sides(file_stem(stored.main), Some(file_name(stored.folder)))
}

fn codebuff_sides(stored: Stored) -> Option<Sides> {
    bare_sides(
        file_name(stored.main),
        stored.folder.parent().map(file_name),
    )
}

fn build(tool: ChatTool, main: PathBuf, probe: &mut Probe, details: bool) -> Option<Conversation> {
    let Store::Conversations { folder, sides, .. } = tool.spec().store else {
        return None;
    };
    let metadata = fs::symlink_metadata(&main).ok()?;
    if metadata.file_type().is_symlink()
        || metadata.is_dir() != folder
        || !(metadata.is_dir() || metadata.is_file())
    {
        return None;
    }
    let folder = main.parent()?.to_path_buf();
    let Sides {
        id,
        paths: mut side,
        mut in_use,
        details: found,
    } = sides(Stored {
        main: &main,
        folder: &folder,
        metadata: &metadata,
        probe,
        details,
    })?;
    side.retain(|path| {
        fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.file_type().is_symlink())
    });
    side.push(main.clone());
    let newest = newest_file_change(&side);
    let last_change = newest.flatten().or_else(|| metadata.modified().ok());
    in_use |= match newest {
        None => true,
        Some(Some(when)) => probe.recent(when, IN_USE_AGE),
        Some(None) => last_change.is_none_or(|when| probe.recent(when, IN_USE_AGE)),
    };
    let started = found.started.or_else(|| metadata.created().ok());
    Some(Conversation {
        tool,
        id,
        project: found
            .project
            .map(|text| display_text(&text))
            .unwrap_or_default(),
        title: found
            .title
            .map(|text| display_text(&text))
            .filter(|text| !text.is_empty()),
        started,
        changed: last_change,
        bytes: 0,
        complete: false,
        main,
        paths: side.into_iter().map(clean_item).collect(),
        state: if in_use {
            ChatState::InUse
        } else {
            ChatState::Movable
        },
        note: found.note,
        selected: false,
    })
}

// ADR-0007: Terminal chats
fn expand(home: &Path, glob: &str, errors: &mut Vec<String>) -> Vec<PathBuf> {
    let parts: Vec<&str> = glob.split('/').collect();
    let mut level = vec![home.to_path_buf()];
    for (index, part) in parts.iter().enumerate() {
        let last = index + 1 == parts.len();
        let mut next = Vec::new();
        for folder in &level {
            if *part == "*" {
                list_children(folder, errors, |path| next.push(path));
            } else {
                next.push(folder.join(part));
            }
        }
        next.retain(|path| {
            fs::symlink_metadata(path).is_ok_and(|metadata| last || metadata.is_dir())
        });
        level = next;
    }
    level
}

/// Runs `scan_terminal_chats_in` with the current time.
pub fn scan_terminal_chats(home: &Path, control: &Control) -> ScanResult<Conversation> {
    scan_terminal_chats_in(home, SystemTime::now(), control)
}

/// Lists every saved conversation in the known stores, grouped by tool and
/// newest first, with read-only rows for stores kept in a database. Nothing
/// is selected.
pub fn scan_terminal_chats_in(
    home: &Path,
    now: SystemTime,
    control: &Control,
) -> ScanResult<Conversation> {
    let mut result = ScanResult::default();
    let mut probe = Probe::new(home, now);
    let conversation_globs = ChatTool::ALL
        .into_iter()
        .flat_map(|tool| match tool.spec().store {
            Store::Conversations { globs, .. } => globs,
            Store::Database { .. } => &[],
        });
    for glob in conversation_globs {
        if control.is_stopped() {
            break;
        }
        for candidate in expand(home, glob, &mut result.errors) {
            if is_gemini_side_folder(&candidate, home) {
                continue;
            }
            let Some((tool, main)) = main_of(&candidate, home) else {
                continue;
            };
            if main != candidate {
                continue;
            }
            if let Some(conversation) = build(tool, main, &mut probe, true) {
                result.items.push(conversation);
            }
        }
    }
    for tool in ChatTool::ALL {
        let Store::Database { glob } = tool.spec().store else {
            continue;
        };
        for path in expand(home, glob, &mut result.errors) {
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            result.items.push(Conversation {
                tool,
                id: file_name(&path),
                project: String::new(),
                title: None,
                started: metadata.created().ok(),
                changed: metadata.modified().ok(),
                bytes: metadata.len(),
                complete: true,
                main: path,
                paths: Vec::new(),
                state: ChatState::Database,
                note: Some(DATABASE_REASON.to_string()),
                selected: false,
            });
        }
    }
    let paths: Vec<PathBuf> = result
        .items
        .iter()
        .flat_map(|conversation| conversation.paths.iter().map(|item| item.path.clone()))
        .collect();
    let mut sizes = measure_all(&paths, control).into_iter();
    for conversation in &mut result.items {
        if conversation.state == ChatState::Database {
            continue;
        }
        conversation.complete = true;
        for item in &mut conversation.paths {
            let size = sizes.next().unwrap_or_default();
            item.bytes = size.bytes;
            item.complete = size.complete;
            conversation.bytes = conversation.bytes.saturating_add(size.bytes);
            conversation.complete &= size.complete;
        }
    }
    result.items.sort_by(|a, b| {
        a.tool
            .cmp(&b.tool)
            .then_with(|| b.changed.cmp(&a.changed))
            .then_with(|| a.main.cmp(&b.main))
    });
    result
}

pub(crate) fn is_safe_chat_path(path: &Path, home: &Path) -> bool {
    is_safe_chat_path_in(path, home, SystemTime::now())
}

/// An allow-list: true only for a path of a conversation the scan lists as
/// movable. The path must have one of the exact shapes of a known store,
/// must not be a symlink or sit below one, must resolve inside the real home
/// folder, and its conversation must not be in use now.
pub fn is_safe_chat_path_in(path: &Path, home: &Path, now: SystemTime) -> bool {
    if !is_plain_absolute_path(path) {
        return false;
    }
    if !fs::symlink_metadata(path).is_ok_and(|metadata| !metadata.file_type().is_symlink()) {
        return false;
    }
    let (Ok(relative), Ok(real_home), Ok(real_path)) = (
        path.strip_prefix(home),
        fs::canonicalize(home),
        fs::canonicalize(path),
    ) else {
        return false;
    };
    if relative.as_os_str().is_empty() || real_path != real_home.join(relative) {
        return false;
    }
    let Some((tool, main)) = main_of(path, home) else {
        return false;
    };
    let mut probe = Probe::new(home, now);
    build(tool, main, &mut probe, false).is_some_and(|conversation| {
        conversation.can_move() && conversation.paths.iter().any(|item| item.path == path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::OperationResult;
    use crate::test_support::{du_bytes, unique_scratch as scratch};
    use crate::trash::trash_conversations;
    use std::fs::File;

    const DAY: Duration = Duration::from_secs(86_400);
    const U1: &str = "11111111-1111-4111-8111-111111111111";
    const U2: &str = "22222222-2222-4222-8222-222222222222";
    const U3: &str = "33333333-3333-4333-8333-333333333333";
    const U4: &str = "44444444-4444-4444-8444-444444444444";
    const U5: &str = "55555555-5555-4555-8555-555555555555";
    const U6: &str = "66666666-6666-4666-8666-666666666666";
    const U7: &str = "77777777-7777-4777-8777-777777777777";
    const U8: &str = "88888888-8888-4888-8888-888888888888";
    const U9: &str = "99999999-9999-4999-8999-999999999999";
    const REASONIX: &str = "20260809-151857.772403000-deepseek-v4-flash";
    const GROK_CWD: &str = "%2FUsers%2Fme%2Fgrok";

    fn age(path: &Path, age: Duration) {
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    fn put(home: &Path, relative: &str, text: &str) -> PathBuf {
        let path = home.join(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, text).unwrap();
        age(&path, DAY * 2);
        path
    }

    const CLAUDE_MAIN: &str = "{\"type\":\"permission-mode\",\"permissionMode\":\"default\"}\n{\"type\":\"user\",\"cwd\":\"/Users/me/proj\",\"timestamp\":\"2026-11-01T10:00:00.000Z\",\"message\":{\"content\":\"PRIVATE BODY\"}}\n{\"type\":\"ai-title\",\"aiTitle\":\"Old title\"}\n{\"type\":\"ai-title\",\"aiTitle\":\"Fix the build\"}\n";

    fn codex_main() -> String {
        format!(
            "{{\"timestamp\":\"2026-11-02T10:00:01Z\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"{U3}\",\"timestamp\":\"2026-11-02T10:00:00Z\",\"cwd\":\"/Users/me/codexproj\",\"base_instructions\":{{\"text\":\"PRIVATE \\\"cwd\\\": \\\"/wrong\\\"\"}}}}}}\n{{\"type\":\"response_item\",\"payload\":{{\"text\":\"PRIVATE BODY\"}}}}\n"
        )
    }

    const PROTECTED: [&str; 21] = [
        ".claude/projects/-Users-me-proj/memory/MEMORY.md",
        ".claude/projects/-Users-me-proj/notes.jsonl",
        ".claude/settings.json",
        ".claude/history.jsonl",
        ".claude/CLAUDE.md",
        ".claude.json",
        ".claude/sessions/99999.json",
        ".config/glm-claude/projects/-x/memory/MEMORY.md",
        ".codex/auth.json",
        ".codex/config.toml",
        ".codex/state_5.sqlite",
        ".codex/history.jsonl",
        ".codex/session_index.jsonl",
        ".gemini/settings.json",
        ".gemini/tmp/proj1/logs.json",
        ".gemini/antigravity-cli/conversation_summaries.db",
        ".cursor/projects/Users-me-cur/mcps/server.json",
        ".kimi-code/session_index.jsonl",
        ".reasonix/config.toml",
        ".grok/sessions/%2FUsers%2Fme%2Fgrok/prompt_history.jsonl",
        ".grok/sessions/session_search.sqlite",
    ];

    fn build_home() -> PathBuf {
        let home = scratch("chats-home");
        put(
            &home,
            &format!(".claude/projects/-Users-me-proj/{U1}.jsonl"),
            CLAUDE_MAIN,
        );
        for side in [
            format!(".claude/projects/-Users-me-proj/{U1}/subagents/agent-a.jsonl"),
            format!(".claude/file-history/{U1}/abc@v1"),
            format!(".claude/session-env/{U1}/env"),
            format!(".claude/debug/{U1}.txt"),
            format!(".claude/tasks/{U1}/1.json"),
        ] {
            put(&home, &side, "side data");
        }
        put(
            &home,
            &format!(".config/glm-claude/projects/-x/{U2}.jsonl"),
            "{}\n",
        );
        put(
            &home,
            &format!(".config/glm-claude/projects/-x/{U2}/a.txt"),
            "a",
        );
        put(
            &home,
            &format!(".codex/sessions/2026/11/02/rollout-2026-11-02T10-00-00-{U3}.jsonl"),
            &codex_main(),
        );
        put(
            &home,
            &format!(".codex/generated_images/{U3}/image.png"),
            "png",
        );
        put(
            &home,
            &format!(".codex/shell_snapshots/{U3}.1764669600.sh"),
            "sh",
        );
        put(
            &home,
            &format!(".codex/tui-thread-reference-capabilities/{U3}"),
            "c",
        );
        put(
            &home,
            ".gemini/tmp/proj1/chats/session-2026-11-03T10-00-44444444.jsonl",
            &format!("{{\"sessionId\":\"{U4}\",\"projectHash\":\"x\",\"startTime\":\"2026-11-03T10:00:00Z\",\"lastUpdated\":\"2026-11-03T11:00:00Z\",\"kind\":\"main\"}}\n{{\"type\":\"user\",\"content\":\"PRIVATE BODY\"}}\n"),
        );
        put(&home, ".gemini/tmp/proj1/.project_root", "/Users/me/gem\n");
        put(
            &home,
            &format!(".gemini/tmp/proj1/chats/{U4}/sub.jsonl"),
            "{}",
        );
        put(
            &home,
            &format!(".gemini/tmp/proj1/tool-outputs/session-{U4}/out.txt"),
            "out",
        );
        let agy = ".gemini/antigravity-cli";
        put(&home, &format!("{agy}/conversations/{U5}.db"), "db");
        put(&home, &format!("{agy}/brain/{U5}/plan.md"), "plan");
        put(&home, &format!("{agy}/presence/{U5}.lock"), "");
        put(&home, &format!("{agy}/implicit/{U5}.pb"), "pb");
        put(&home, &format!("{agy}/annotations/{U5}.pbtxt"), "pbtxt");
        put(
            &home,
            &format!(".cursor/projects/Users-me-cur/agent-transcripts/{U6}/{U6}.jsonl"),
            "{}",
        );
        put(
            &home,
            &format!(".kimi-code/sessions/wd_proj_abc/session_{U7}/state.json"),
            &format!("{{\"id\":\"{U7}\",\"title\":\"Kimi title\",\"cwd\":\"/Users/me/kimi\",\"createdAt\":\"2026-11-04T10:00:00Z\",\"updatedAt\":1762250400000,\"lastPrompt\":\"PRIVATE PROMPT\"}}"),
        );
        put(
            &home,
            &format!(".kimi-code/sessions/wd_proj_abc/session_{U7}/agents/main/wire.jsonl"),
            "{}",
        );
        put(
            &home,
            &format!(".kimi/sessions/1039d0d32370816bb4c7631654e439f9/{U8}/context.jsonl"),
            "{}",
        );
        let rx = ".reasonix/projects/-Users-me-rx/sessions";
        put(&home, &format!("{rx}/{REASONIX}.jsonl"), "{}");
        for suffix in [
            ".events.jsonl",
            ".display-index.json",
            ".event-index.json",
            ".recovery.json",
            ".ckpt/0",
        ] {
            put(&home, &format!("{rx}/{REASONIX}{suffix}"), "x");
        }
        put(
            &home,
            &format!("{rx}/{REASONIX}.jsonl.meta"),
            "{\"id\":\"x\",\"created_at\":\"2026-08-09T15:18:57Z\",\"updated_at\":\"2026-08-09T15:30:00Z\",\"model\":\"deepseek-v4-flash\",\"turns\":3,\"preview\":\"PRIVATE PREVIEW\"}",
        );
        put(&home, &format!("{rx}/.0123456789abcdef.meta.lock"), "");
        put(&home, &format!("{rx}/{REASONIX}.inbox/1"), "x");
        put(
            &home,
            &format!(".grok/sessions/{GROK_CWD}/{U9}/summary.json"),
            "{\"session_summary\":\"Grok title\",\"created_at\":\"2026-10-05T10:00:00Z\",\"updated_at\":\"2026-10-05T11:00:00Z\",\"num_messages\":4}",
        );
        put(
            &home,
            &format!(".grok/sessions/{GROK_CWD}/{U9}/messages.jsonl"),
            "{}",
        );
        put(&home, ".local/share/opencode/opencode.db", "sqlite");
        put(&home, ".crush/crush.db", "sqlite");
        for protected in PROTECTED {
            put(&home, protected, "{\"sessionId\":\"x\"}");
        }
        home
    }

    fn scan(home: &Path) -> Vec<Conversation> {
        scan_terminal_chats_in(home, SystemTime::now(), &Control::default()).items
    }

    fn find(conversations: &[Conversation], tool: ChatTool) -> &Conversation {
        conversations
            .iter()
            .find(|conversation| conversation.tool == tool)
            .unwrap_or_else(|| panic!("{tool:?} missing"))
    }

    fn relative(conversation: &Conversation, home: &Path) -> Vec<String> {
        conversation
            .paths
            .iter()
            .map(|item| {
                item.path
                    .strip_prefix(home)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }

    #[test]
    fn scan_lists_one_conversation_per_tool_with_every_side_path_and_size() {
        let home = build_home();
        let conversations = scan(&home);
        let tools: Vec<ChatTool> = conversations.iter().map(|c| c.tool).collect();
        assert_eq!(
            tools,
            [
                ChatTool::ClaudeCode,
                ChatTool::ClaudeCopy,
                ChatTool::Codex,
                ChatTool::Gemini,
                ChatTool::Antigravity,
                ChatTool::Cursor,
                ChatTool::KimiCode,
                ChatTool::Kimi,
                ChatTool::Reasonix,
                ChatTool::Grok,
                ChatTool::OpenCode,
                ChatTool::Crush,
            ]
        );
        let expect = |tool, paths: &[String]| {
            assert_eq!(
                relative(find(&conversations, tool), &home),
                paths,
                "{tool:?}"
            );
        };
        expect(
            ChatTool::ClaudeCode,
            &[
                format!(".claude/projects/-Users-me-proj/{U1}"),
                format!(".claude/file-history/{U1}"),
                format!(".claude/session-env/{U1}"),
                format!(".claude/tasks/{U1}"),
                format!(".claude/debug/{U1}.txt"),
                format!(".claude/projects/-Users-me-proj/{U1}.jsonl"),
            ],
        );
        expect(
            ChatTool::ClaudeCopy,
            &[
                format!(".config/glm-claude/projects/-x/{U2}"),
                format!(".config/glm-claude/projects/-x/{U2}.jsonl"),
            ],
        );
        expect(
            ChatTool::Codex,
            &[
                format!(".codex/generated_images/{U3}"),
                format!(".codex/tui-thread-reference-capabilities/{U3}"),
                format!(".codex/shell_snapshots/{U3}.1764669600.sh"),
                format!(".codex/sessions/2026/11/02/rollout-2026-11-02T10-00-00-{U3}.jsonl"),
            ],
        );
        expect(
            ChatTool::Gemini,
            &[
                format!(".gemini/tmp/proj1/chats/{U4}"),
                format!(".gemini/tmp/proj1/tool-outputs/session-{U4}"),
                ".gemini/tmp/proj1/chats/session-2026-11-03T10-00-44444444.jsonl".to_string(),
            ],
        );
        expect(
            ChatTool::Antigravity,
            &[
                format!(".gemini/antigravity-cli/brain/{U5}"),
                format!(".gemini/antigravity-cli/presence/{U5}.lock"),
                format!(".gemini/antigravity-cli/implicit/{U5}.pb"),
                format!(".gemini/antigravity-cli/annotations/{U5}.pbtxt"),
                format!(".gemini/antigravity-cli/conversations/{U5}.db"),
            ],
        );
        expect(
            ChatTool::Cursor,
            &[format!(
                ".cursor/projects/Users-me-cur/agent-transcripts/{U6}"
            )],
        );
        expect(
            ChatTool::KimiCode,
            &[format!(".kimi-code/sessions/wd_proj_abc/session_{U7}")],
        );
        expect(
            ChatTool::Kimi,
            &[format!(
                ".kimi/sessions/1039d0d32370816bb4c7631654e439f9/{U8}"
            )],
        );
        let rx = ".reasonix/projects/-Users-me-rx/sessions";
        expect(
            ChatTool::Reasonix,
            &[
                ".events.jsonl",
                ".jsonl.meta",
                ".display-index.json",
                ".event-index.json",
                ".recovery.json",
                ".ckpt",
                ".jsonl",
            ]
            .map(|suffix| format!("{rx}/{REASONIX}{suffix}")),
        );
        expect(ChatTool::Grok, &[format!(".grok/sessions/{GROK_CWD}/{U9}")]);

        for conversation in conversations.iter().filter(|c| c.can_move()) {
            let total: u64 = conversation
                .paths
                .iter()
                .map(|item| du_bytes(&item.path))
                .sum();
            assert_eq!(conversation.bytes, total, "{:?}", conversation.tool);
            assert!(conversation.complete && !conversation.selected);
            assert_eq!(conversation.paths.last().unwrap().path, conversation.main);
            assert!(conversation.paths.iter().all(
                |item| item.identity.is_some() && item.category == CleanCategory::TerminalChat
            ));
        }
        assert!(conversations.iter().all(|c| c.state != ChatState::InUse));

        let claude = find(&conversations, ChatTool::ClaudeCode);
        assert_eq!(claude.id, U1);
        assert_eq!(claude.title.as_deref(), Some("Fix the build"));
        assert_eq!(claude.project, "/Users/me/proj");
        assert_eq!(claude.started, parse_rfc3339("2026-11-01T10:00:00Z"));
        let codex = find(&conversations, ChatTool::Codex);
        assert_eq!(codex.project, "/Users/me/codexproj");
        assert_eq!(codex.title, None);
        assert_eq!(codex.started, parse_rfc3339("2026-11-02T10:00:00Z"));
        let gemini = find(&conversations, ChatTool::Gemini);
        assert_eq!(gemini.id, U4);
        assert_eq!(gemini.project, "/Users/me/gem");
        assert_eq!(gemini.started, parse_rfc3339("2026-11-03T10:00:00Z"));
        let antigravity = find(&conversations, ChatTool::Antigravity);
        assert_eq!(antigravity.note.as_deref(), Some(ANTIGRAVITY_NOTE));
        assert_eq!(
            find(&conversations, ChatTool::Cursor).project,
            "Users-me-cur"
        );
        let kimi = find(&conversations, ChatTool::KimiCode);
        assert_eq!(kimi.title.as_deref(), Some("Kimi title"));
        assert_eq!(kimi.project, "/Users/me/kimi");
        assert_eq!(kimi.started, parse_rfc3339("2026-11-04T10:00:00Z"));
        let reasonix = find(&conversations, ChatTool::Reasonix);
        assert_eq!(reasonix.title, None);
        assert_eq!(reasonix.note.as_deref(), Some("Model: deepseek-v4-flash"));
        assert_eq!(reasonix.project, "-Users-me-rx");
        let grok = find(&conversations, ChatTool::Grok);
        assert_eq!(grok.title.as_deref(), Some("Grok title"));
        assert_eq!(grok.project, "/Users/me/grok");
        let shown = format!("{conversations:?}");
        for private in ["PRIVATE", "/wrong"] {
            assert!(!shown.contains(private), "{private}");
        }
    }

    #[test]
    fn protected_paths_are_never_listed_and_the_guard_refuses_them() {
        let home = build_home();
        let conversations = scan(&home);
        let listed: Vec<&PathBuf> = conversations
            .iter()
            .flat_map(|c| c.paths.iter().map(|item| &item.path))
            .collect();
        let mut refused: Vec<PathBuf> = PROTECTED.iter().map(|path| home.join(path)).collect();
        refused.extend(
            [
                ".claude",
                ".claude/projects",
                ".claude/projects/-Users-me-proj",
                ".claude/projects/-Users-me-proj/memory",
                ".claude/sessions",
                ".claude/file-history",
                ".codex",
                ".codex/sessions/2026",
                ".codex/sessions/2026/11/02",
                ".codex/shell_snapshots",
                ".gemini/tmp/proj1",
                ".gemini/tmp/proj1/chats",
                ".gemini/antigravity-cli/conversations",
                ".cursor/projects/Users-me-cur",
                ".kimi-code/sessions/wd_proj_abc",
                ".reasonix/projects/-Users-me-rx/sessions",
                ".reasonix/projects/-Users-me-rx/sessions/.0123456789abcdef.meta.lock",
                ".grok/sessions",
                ".local/share/opencode/opencode.db",
                ".crush/crush.db",
                ".gemini/tmp/proj1/.project_root",
                "",
            ]
            .iter()
            .map(|path| home.join(path)),
        );
        refused.extend(
            [
                format!(".reasonix/projects/-Users-me-rx/sessions/{REASONIX}.inbox"),
                format!(".grok/sessions/{GROK_CWD}"),
                format!(".claude/projects/-Users-me-proj/{U1}/subagents/agent-a.jsonl"),
                format!(".cursor/projects/Users-me-cur/agent-transcripts/{U6}/{U6}.jsonl"),
                format!(".grok/sessions/{GROK_CWD}/{U9}/summary.json"),
            ]
            .iter()
            .map(|path| home.join(path)),
        );
        for path in &refused {
            assert!(fs::symlink_metadata(path).is_ok(), "{}", path.display());
            assert!(!listed.contains(&path), "{}", path.display());
            assert!(!is_safe_chat_path(path, &home), "{}", path.display());
        }
        for path in listed {
            assert!(is_safe_chat_path(path, &home), "{}", path.display());
        }
    }

    #[test]
    fn a_recent_change_to_any_file_makes_the_conversation_in_use() {
        let home = build_home();
        let side = home.join(format!(".claude/file-history/{U1}/abc@v1"));
        let main = home.join(format!(".claude/projects/-Users-me-proj/{U1}.jsonl"));
        age(&side, Duration::from_secs(60));
        let claude = find(&scan(&home), ChatTool::ClaudeCode).clone();
        assert_eq!(claude.state, ChatState::InUse);
        assert!(!is_safe_chat_path(&main, &home));
        assert!(!is_safe_chat_path(side.parent().unwrap(), &home));
        let later = SystemTime::now() + IN_USE_AGE;
        assert!(is_safe_chat_path_in(&main, &home, later));
    }

    #[test]
    fn a_live_claude_session_pid_makes_its_conversation_in_use() {
        let home = build_home();
        let main = home.join(format!(".claude/projects/-Users-me-proj/{U1}.jsonl"));
        let dead = put(
            &home,
            &format!(".claude/sessions/{}.json", i32::MAX),
            &format!("{{\"pid\":{},\"sessionId\":\"{U1}\"}}", i32::MAX),
        );
        assert!(!process_alive(i32::MAX));
        assert_eq!(
            find(&scan(&home), ChatTool::ClaudeCode).state,
            ChatState::Movable
        );
        assert!(is_safe_chat_path(&main, &home));
        assert!(dead.exists());

        let pid = std::process::id();
        put(
            &home,
            &format!(".claude/sessions/{pid}.json"),
            &format!("{{\"pid\":{pid},\"sessionId\":\"{U1}\"}}"),
        );
        assert!(process_alive(pid as i32));
        assert_eq!(
            find(&scan(&home), ChatTool::ClaudeCode).state,
            ChatState::InUse
        );
        assert!(!is_safe_chat_path(&main, &home));
        assert!(!process_alive(0) && !process_alive(-1));
    }

    #[test]
    fn a_damaged_record_of_a_live_session_still_holds_its_conversation() {
        let home = build_home();
        let main = home.join(format!(".claude/projects/-Users-me-proj/{U1}.jsonl"));
        let record = format!(".claude/sessions/{}.json", std::process::id());
        for (text, movable) in [
            (format!("{{\"sessionId\":\"{U1}\"}}\"older\"}}"), false),
            (format!("{{\"sessionId\":\"{U2}\"}}\"older\"}}"), true),
            (format!("{{\"sessionId\":\"{U2}"), false),
            ("{}".to_string(), false),
            (String::new(), false),
        ] {
            put(&home, &record, &text);
            assert_eq!(is_safe_chat_path(&main, &home), movable, "{text}");
        }
    }

    #[test]
    fn only_a_number_stands_between_the_id_and_the_ending_of_a_snapshot() {
        let stamped = format!("{U3}.1764669600.sh");
        assert_eq!(shell_snapshot_id(&stamped), Some(U3));
        for name in [
            format!("{U3}.my-notes.sh"),
            format!("{U3}..sh"),
            format!("{U3}.sh"),
            format!("{U3}.1764669600.txt"),
        ] {
            assert_eq!(shell_snapshot_id(&name), None, "{name}");
        }
    }

    #[test]
    fn a_codex_writer_lock_holds_a_conversation_changed_in_the_last_day() {
        let home = build_home();
        let main = home.join(format!(
            ".codex/sessions/2026/11/02/rollout-2026-11-02T10-00-00-{U3}.jsonl"
        ));
        put(&home, &format!(".codex/thread-writer-locks/{U3}.lock"), "");
        assert_eq!(
            find(&scan(&home), ChatTool::Codex).state,
            ChatState::Movable
        );
        age(&main, Duration::from_secs(3_600));
        assert_eq!(find(&scan(&home), ChatTool::Codex).state, ChatState::InUse);
        assert!(!is_safe_chat_path(&main, &home));
        assert!(!is_safe_chat_path(
            &home.join(format!(".codex/generated_images/{U3}")),
            &home
        ));
    }

    #[test]
    fn an_antigravity_wal_file_holds_its_conversation() {
        let home = build_home();
        let main = home.join(format!(".gemini/antigravity-cli/conversations/{U5}.db"));
        assert!(is_safe_chat_path(&main, &home));
        let wal = put(
            &home,
            &format!(".gemini/antigravity-cli/conversations/{U5}.db-wal"),
            "wal",
        );
        assert_eq!(
            find(&scan(&home), ChatTool::Antigravity).state,
            ChatState::InUse
        );
        assert!(!is_safe_chat_path(&main, &home));
        assert!(!is_safe_chat_path(&wal, &home));
        assert!(!is_safe_chat_path(
            &home.join(format!(".gemini/antigravity-cli/brain/{U5}")),
            &home
        ));
    }

    #[test]
    fn symlinks_and_paths_at_the_wrong_depth_are_refused() {
        let home = build_home();
        let outside = scratch("chats-outside");
        let target = put(&outside, &format!("{U6}/{U6}.jsonl"), "{}");
        let link = home.join(format!(
            ".cursor/projects/Users-me-cur/agent-transcripts/{U2}"
        ));
        std::os::unix::fs::symlink(target.parent().unwrap(), &link).unwrap();
        let linked_project = home.join(".cursor/projects/linked");
        std::os::unix::fs::symlink(outside.clone(), &linked_project).unwrap();
        fs::create_dir_all(outside.join(format!("agent-transcripts/{U7}"))).unwrap();
        let below_link = linked_project.join(format!("agent-transcripts/{U7}"));
        let wrong_depth = [
            put(&home, &format!(".claude/projects/{U8}.jsonl"), "{}"),
            put(&home, &format!(".claude/projects/a/b/{U8}.jsonl"), "{}"),
            put(
                &home,
                &format!(".codex/sessions/2026/11/rollout-2026-11-02T10-00-00-{U8}.jsonl"),
                "{}",
            ),
            put(&home, &format!(".kimi/sessions/{U8}/context.jsonl"), "{}"),
            put(&home, &format!(".grok/sessions/{U8}"), "{}"),
            put(&home, ".gemini/tmp/chats/session-x.jsonl", "{}"),
        ];
        let conversations = scan(&home);
        let listed: Vec<&PathBuf> = conversations
            .iter()
            .flat_map(|c| c.paths.iter().map(|item| &item.path))
            .collect();
        for path in [&link, &below_link, &target]
            .into_iter()
            .chain(wrong_depth.iter())
        {
            assert!(!listed.contains(&path), "{}", path.display());
            assert!(!is_safe_chat_path(path, &home), "{}", path.display());
        }
        assert_eq!(
            conversations
                .iter()
                .filter(|c| c.tool == ChatTool::Cursor)
                .count(),
            1
        );
    }

    #[test]
    fn malformed_and_huge_first_lines_give_rows_without_details() {
        let home = scratch("chats-malformed");
        let huge = "x".repeat((CODEX_HEAD_BYTES + 10) as usize);
        put(&home, &format!(".claude/projects/-p/{U1}.jsonl"), &format!("{{\"type\":\"user\",\"cwd\":{huge}\n\u{0}\u{ff}not json\n{{\"type\":\"ai-title\",\"aiTitle\":7}}\n"));
        put(
            &home,
            &format!(".codex/archived_sessions/rollout-2026-01-01T00-00-00-{U3}.jsonl"),
            &format!("{{\"payload\":{{\"cwd\":\"{huge}"),
        );
        put(&home, ".gemini/tmp/p/chats/session-1.jsonl", &huge);
        put(
            &home,
            ".gemini/tmp/p/chats/session-2.jsonl",
            "{\"sessionId\":\"../../x\"}\n",
        );
        put(
            &home,
            &format!(".kimi-code/sessions/wd_a/session_{U7}/state.json"),
            "{\"title\":",
        );
        put(
            &home,
            &format!(".grok/sessions/%ZZ/{U9}/summary.json"),
            "[1,2]",
        );
        put(
            &home,
            &format!(".reasonix/projects/p/sessions/{REASONIX}.jsonl"),
            "",
        );
        put(
            &home,
            &format!(".reasonix/projects/p/sessions/{REASONIX}.jsonl.meta"),
            "\u{0}",
        );
        let conversations = scan(&home);
        assert_eq!(conversations.len(), 7);
        assert!(conversations
            .iter()
            .all(|c| c.title.is_none() && c.can_move()));
        let gemini: Vec<_> = conversations
            .iter()
            .filter(|c| c.tool == ChatTool::Gemini)
            .collect();
        assert!(gemini
            .iter()
            .all(|c| c.paths.len() == 1 && c.project == "p"));
        assert_eq!(find(&conversations, ChatTool::Grok).project, "%ZZ");
        assert_eq!(find(&conversations, ChatTool::ClaudeCode).project, "-p");
        assert_eq!(find(&conversations, ChatTool::Codex).project, "");
        assert_eq!(parse_rfc3339("2026-13-01T00:00:00Z"), None);
        assert_eq!(parse_rfc3339("2026-01-01T00:00:00+0100"), None);
        assert_eq!(parse_rfc3339("é"), None);
        assert_eq!(parse_time(&serde_json::json!(-5)), None);
        assert_eq!(
            parse_rfc3339("1970-01-02T01:00:00+01:00"),
            Some(UNIX_EPOCH + DAY)
        );
    }

    #[test]
    fn database_stores_are_read_only_rows_with_the_reason() {
        let home = build_home();
        put(&home, ".claude-science/orgs/org1/operon-cli.db", "sqlite");
        put(&home, ".cagent/session.db", "sqlite");
        put(
            &home,
            "Library/Application Support/Cursor/User/globalStorage/state.vscdb",
            "sqlite",
        );
        let conversations = scan(&home);
        let databases: Vec<&Conversation> = conversations
            .iter()
            .filter(|c| c.state == ChatState::Database)
            .collect();
        assert_eq!(
            databases.iter().map(|c| c.tool).collect::<Vec<_>>(),
            [
                ChatTool::OpenCode,
                ChatTool::Crush,
                ChatTool::Cagent,
                ChatTool::ClaudeScience,
                ChatTool::CursorEditor
            ]
        );
        for database in &databases {
            assert!(!database.can_move());
            assert!(database.paths.is_empty());
            assert_eq!(database.note.as_deref(), Some(DATABASE_REASON));
            assert_eq!(database.name(), database.tool.name());
            assert_eq!(database.bytes, 6);
            assert!(!is_safe_chat_path(&database.main, &home));
        }
        let mut ticked: Vec<Conversation> = databases.into_iter().cloned().collect();
        for database in &mut ticked {
            database.selected = true;
        }
        assert_eq!(
            trash_conversations(&ticked, &home),
            OperationResult::default()
        );
    }

    #[test]
    fn a_conversation_that_changed_after_the_scan_is_refused_at_move_time() {
        let home = build_home();
        let mut conversations = scan(&home);
        for conversation in &mut conversations {
            conversation.selected = true;
        }
        let claude = conversations
            .iter()
            .position(|c| c.tool == ChatTool::ClaudeCode)
            .unwrap();
        age(&conversations[claude].main, Duration::ZERO);
        let mut swapped = conversations[claude].clone();
        swapped.paths.truncate(1);
        swapped.paths[0].path = home.join(".claude/settings.json");
        swapped.paths[0].identity = item_identity(&swapped.paths[0].path);
        let result = trash_conversations(&[conversations[claude].clone(), swapped], &home);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), conversations[claude].paths.len() + 1);
        for item in &conversations[claude].paths {
            assert!(fs::symlink_metadata(&item.path).is_ok());
        }
        assert!(home.join(".claude/settings.json").exists());
    }

    struct Case<'c> {
        tool: ChatTool,
        main: String,
        files: Vec<String>,
        sides: Vec<String>,
        id: &'c str,
        project: &'c str,
        near: Vec<String>,
        link: String,
    }

    fn check_tool(case: Case) -> PathBuf {
        let home = scratch(&format!("chats-{:?}", case.tool));
        for file in &case.files {
            put(&home, file, "{}");
        }
        for near in &case.near {
            match near.strip_suffix('/') {
                Some(folder) => fs::create_dir_all(home.join(folder)).unwrap(),
                None if !home.join(near).exists() => {
                    put(&home, near, "{}");
                }
                None => {}
            }
        }
        let main = home.join(&case.main);
        let link = home.join(&case.link);
        std::os::unix::fs::symlink(&main, &link).unwrap();

        let conversations = scan(&home);
        assert_eq!(conversations.len(), 1, "{conversations:?}");
        let row = &conversations[0];
        assert_eq!(row.tool, case.tool);
        assert_eq!(row.state, ChatState::Movable);
        assert_eq!(row.main, main);
        let mut expected = case.sides.clone();
        expected.push(case.main.clone());
        assert_eq!(relative(row, &home), expected);
        assert_eq!(row.id, case.id);
        assert_eq!(row.project, case.project);
        assert_eq!(row.title, None);
        assert_eq!(
            row.started,
            fs::symlink_metadata(&main).unwrap().created().ok()
        );
        for item in &row.paths {
            assert!(
                is_safe_chat_path(&item.path, &home),
                "{}",
                item.path.display()
            );
        }

        let listed: Vec<&PathBuf> = row.paths.iter().map(|item| &item.path).collect();
        let refused = case
            .near
            .iter()
            .map(|near| home.join(near.trim_end_matches('/')))
            .chain([link]);
        for path in refused {
            assert!(fs::symlink_metadata(&path).is_ok(), "{}", path.display());
            assert!(!listed.contains(&&path), "{}", path.display());
            assert!(!is_safe_chat_path(&path, &home), "{}", path.display());
        }

        age(&home.join(&case.files[0]), Duration::ZERO);
        assert_eq!(find(&scan(&home), case.tool).state, ChatState::InUse);
        assert!(!is_safe_chat_path(&main, &home));
        assert!(is_safe_chat_path_in(
            &main,
            &home,
            SystemTime::now() + IN_USE_AGE
        ));
        home
    }

    #[test]
    fn pi_sessions_are_listed_and_guarded() {
        let dir = ".pi/agent/sessions/--Users-me-pi--";
        let main = format!("{dir}/2025-12-17T08-25-07-381Z_{U1}.jsonl");
        check_tool(Case {
            tool: ChatTool::Pi,
            files: vec![main.clone()],
            main,
            sides: Vec::new(),
            id: U1,
            project: "--Users-me-pi--",
            near: vec![
                format!("{dir}/2025-12-17T08-25-07-381Z_{U2}.json"),
                format!("{dir}/2025-12-17T08-25-07-381Z_not-a-uuid.jsonl"),
                format!("{dir}/2025-12-17_{U3}.jsonl"),
                format!("{dir}/{U3}.jsonl"),
                format!(".pi/agent/sessions/plain/2025-12-17T08-25-07-381Z_{U4}.jsonl"),
                ".pi/agent/settings.json".to_string(),
                ".pi/agent/auth.json".to_string(),
                ".pi/agent/sessions/".to_string(),
                format!("{dir}/"),
                format!(".pi/agent/sessions/2025-12-17T08-25-07-381Z_{U5}.jsonl"),
                format!("{dir}/sub/2025-12-17T08-25-07-381Z_{U6}.jsonl"),
            ],
            link: format!("{dir}/2025-12-17T08-25-07-381Z_{U7}.jsonl"),
        });
    }

    #[test]
    fn qwen_code_chats_are_listed_and_guarded() {
        let chats = ".qwen/projects/-Users-me-qwen/chats";
        let main = format!("{chats}/{U1}.jsonl");
        let home = check_tool(Case {
            tool: ChatTool::QwenCode,
            files: vec![main.clone()],
            main: main.clone(),
            sides: Vec::new(),
            id: U1,
            project: "-Users-me-qwen",
            near: vec![
                format!("{chats}/{U2}.json"),
                format!("{chats}/not-a-uuid.jsonl"),
                format!("{chats}/{U5}.runtime.json"),
                ".qwen/settings.json".to_string(),
                ".qwen/oauth_creds.json".to_string(),
                ".qwen/tmp/abc/logs.json".to_string(),
                ".qwen/projects/".to_string(),
                format!("{chats}/"),
                format!(".qwen/projects/-Users-me-qwen/{U3}.jsonl"),
                format!("{chats}/archive/{U4}.jsonl"),
            ],
            link: format!("{chats}/{U7}.jsonl"),
        });
        let later = SystemTime::now() + IN_USE_AGE;
        let runtime = put(&home, &format!("{chats}/{U1}.runtime.json"), "{}");
        let rows = scan_terminal_chats_in(&home, later, &Control::default()).items;
        let row = find(&rows, ChatTool::QwenCode);
        assert_eq!(row.state, ChatState::InUse);
        assert_eq!(
            relative(row, &home),
            [format!("{chats}/{U1}.runtime.json"), main.clone()]
        );
        assert!(!is_safe_chat_path_in(&home.join(&main), &home, later));
        assert!(!is_safe_chat_path_in(&runtime, &home, later));
    }

    #[test]
    fn continue_cli_sessions_are_listed_and_guarded() {
        let main = format!(".continue/sessions/{U1}.json");
        check_tool(Case {
            tool: ChatTool::ContinueCli,
            files: vec![main.clone()],
            main,
            sides: Vec::new(),
            id: U1,
            project: "",
            near: vec![
                ".continue/sessions/sessions.json".to_string(),
                format!(".continue/sessions/{U2}.jsonl"),
                ".continue/sessions/not-a-uuid.json".to_string(),
                ".continue/config.json".to_string(),
                ".continue/sessions/".to_string(),
                format!(".continue/{U3}.json"),
                format!(".continue/sessions/x/{U4}.json"),
            ],
            link: format!(".continue/sessions/{U7}.json"),
        });
    }

    #[test]
    fn copilot_cli_session_folders_are_listed_and_guarded() {
        let main = format!(".copilot/session-state/{U1}");
        check_tool(Case {
            tool: ChatTool::CopilotCli,
            files: vec![
                format!("{main}/events.jsonl"),
                format!("{main}/workspace.yaml"),
            ],
            main: main.clone(),
            sides: Vec::new(),
            id: U1,
            project: "",
            near: vec![
                ".copilot/session-store.db".to_string(),
                ".copilot/config.json".to_string(),
                format!(".copilot/session-state/{U2}.json"),
                format!(".copilot/session-state/{U3}"),
                ".copilot/session-state/not-a-uuid/".to_string(),
                ".copilot/session-state/".to_string(),
                format!(".copilot/{U4}/"),
                format!("{main}/events.jsonl"),
                format!(".copilot/session-state/x/{U5}/"),
            ],
            link: format!(".copilot/session-state/{U7}"),
        });
    }

    #[test]
    fn openhands_conversations_are_listed_and_guarded() {
        let main = format!(".openhands/conversations/{U1}");
        let home = check_tool(Case {
            tool: ChatTool::OpenHands,
            files: vec![
                format!("{main}/events/event-00000.json"),
                format!("{main}/base_state.json"),
            ],
            main: main.clone(),
            sides: Vec::new(),
            id: U1,
            project: "",
            near: vec![
                ".openhands/agent_settings.json".to_string(),
                ".openhands/mcp.json".to_string(),
                ".openhands/projects/abc/prompt_history.json".to_string(),
                format!(".openhands/conversations/{U2}/base_state.json"),
                format!(".openhands/conversations/{U2}/"),
                ".openhands/conversations/not-an-id/events/".to_string(),
                ".openhands/conversations/0123456789ABCDEF0123456789ABCDEF/events/".to_string(),
                format!(".openhands/conversations/{U3}"),
                ".openhands/conversations/".to_string(),
                format!(".openhands/{U4}/events/"),
                format!("{main}/events"),
                format!(".openhands/conversations/x/{U5}/events/"),
            ],
            link: format!(".openhands/conversations/{U7}"),
        });
        let later = SystemTime::now() + IN_USE_AGE;
        let hex = put(
            &home,
            ".openhands/conversations/fedcba9876543210fedcba9876543210/events/event-1.json",
            "{}",
        );
        assert!(is_safe_chat_path_in(
            hex.parent().unwrap().parent().unwrap(),
            &home,
            later
        ));
        let linked = home.join(format!(".openhands/conversations/{U6}"));
        fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(home.join(format!("{main}/events")), linked.join("events"))
            .unwrap();
        assert!(!is_safe_chat_path_in(&linked, &home, later));
    }

    #[test]
    fn mistral_vibe_sessions_are_listed_and_guarded() {
        let logs = ".vibe/logs/session";
        let main = format!("{logs}/session_20261101_101500_abcd1234");
        check_tool(Case {
            tool: ChatTool::MistralVibe,
            files: vec![
                format!("{main}/messages.jsonl"),
                format!("{main}/meta.json"),
            ],
            main: main.clone(),
            sides: Vec::new(),
            id: "abcd1234",
            project: "",
            near: vec![
                ".vibe/config.toml".to_string(),
                ".vibe/.env".to_string(),
                format!("{logs}/session_20261101_101501_abcd1235/meta.json"),
                format!("{logs}/session_20261101_101501_abcd1235/"),
                format!("{logs}/session_20261101_101503_abcd1239/messages.json"),
                format!("{logs}/session_20261101_101503_abcd1239/"),
                format!("{logs}/session_2026110_101500_abcd/messages.jsonl"),
                format!("{logs}/session_2026110_101500_abcd/"),
                format!("{logs}/20261101_101500_abcd/messages.jsonl"),
                format!("{logs}/20261101_101500_abcd/"),
                format!("{logs}/session_20261101_101502_abcd1236"),
                format!("{logs}/"),
                ".vibe/logs/".to_string(),
                ".vibe/logs/session_20261101_101500_abcd1237/messages.jsonl".to_string(),
                ".vibe/logs/session_20261101_101500_abcd1237/".to_string(),
                format!("{main}/messages.jsonl"),
                format!("{logs}/x/session_20261101_101500_abcd1238/messages.jsonl"),
                format!("{logs}/x/session_20261101_101500_abcd1238/"),
            ],
            link: format!("{logs}/session_20261101_101504_abcd1240"),
        });
    }

    #[test]
    fn qoder_sessions_are_listed_and_guarded() {
        let dir = ".qoder/projects/-Users-me-qoder";
        let main = format!("{dir}/{U1}.jsonl");
        check_tool(Case {
            tool: ChatTool::Qoder,
            files: vec![main.clone()],
            main,
            sides: Vec::new(),
            id: U1,
            project: "-Users-me-qoder",
            near: vec![
                format!("{dir}/state.json"),
                format!("{dir}/{U2}.json"),
                format!("{dir}/not-a-uuid.jsonl"),
                ".qoder/settings.json".to_string(),
                ".qoder/projects/".to_string(),
                format!("{dir}/"),
                format!(".qoder/projects/{U3}.jsonl"),
                format!("{dir}/sub/{U4}.jsonl"),
            ],
            link: format!("{dir}/{U7}.jsonl"),
        });
    }

    #[test]
    fn codebuff_chats_are_listed_and_guarded() {
        let chats = ".config/manicode/projects/myproj/chats";
        let main = format!("{chats}/2025-12-14T10-00-00.000Z");
        check_tool(Case {
            tool: ChatTool::Codebuff,
            files: vec![
                format!("{main}/chat-messages.json"),
                format!("{main}/run-state.json"),
            ],
            main: main.clone(),
            sides: Vec::new(),
            id: "2025-12-14T10-00-00.000Z",
            project: "myproj",
            near: vec![
                ".config/manicode/credentials.json".to_string(),
                format!("{chats}/2025-12-14T10-00-00-000Z/"),
                format!("{chats}/2025-12-14/"),
                format!("{chats}/2025-12-14T10-00-01.000Z"),
                format!("{chats}/"),
                ".config/manicode/projects/".to_string(),
                ".config/manicode/projects/myproj/2025-12-14T10-00-02.000Z/".to_string(),
                format!("{main}/chat-messages.json"),
                format!("{chats}/x/2025-12-14T10-00-03.000Z/"),
            ],
            link: format!("{chats}/2025-12-14T10-00-04.000Z"),
        });
    }

    #[test]
    fn new_database_stores_are_read_only_rows() {
        let home = scratch("chats-new-databases");
        for path in [
            ".local/share/kilo/kilo.db",
            ".local/share/goose/sessions/sessions.db",
            "Library/Application Support/io.datasette.llm/logs.db",
            "Library/Application Support/Zed/threads/threads.db",
            ".zcode/cli/db/db.sqlite",
        ] {
            put(&home, path, "sqlite");
        }
        let conversations = scan(&home);
        assert_eq!(
            conversations.iter().map(|c| c.tool).collect::<Vec<_>>(),
            [
                ChatTool::Kilo,
                ChatTool::Goose,
                ChatTool::Llm,
                ChatTool::Zed,
                ChatTool::ZCode
            ]
        );
        for database in &conversations {
            assert_eq!(database.state, ChatState::Database);
            assert!(database.paths.is_empty() && !database.can_move());
            assert!(!database.tool.is_movable());
            assert!(!is_safe_chat_path(&database.main, &home));
        }
    }

    #[test]
    fn chat_store_roots_are_the_fixed_start_of_each_pattern() {
        let roots: Vec<&str> = chat_store_roots().collect();
        for root in [
            ".claude/projects",
            ".codex/archived_sessions",
            ".pi/agent/sessions",
            ".qwen/projects",
            ".continue/sessions",
            ".copilot/session-state",
            ".openhands/conversations",
            ".vibe/logs/session",
            ".qoder/projects",
            ".config/manicode/projects",
            ".claude-science/orgs",
            ".local/share/kilo/kilo.db",
            ".zcode/cli/db/db.sqlite",
        ] {
            assert!(roots.contains(&root), "{root}");
        }
        assert!(roots
            .iter()
            .all(|root| !root.is_empty() && !root.contains('*') && !root.ends_with('/')));
    }

    #[test]
    #[ignore]
    fn live_terminal_chats_scan_prints_counts_and_moves_nothing() {
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let started = std::time::Instant::now();
        let result = scan_terminal_chats(&home, &Control::default());
        for tool in ChatTool::ALL {
            let rows: Vec<&Conversation> = result.items.iter().filter(|c| c.tool == tool).collect();
            if rows.is_empty() {
                continue;
            }
            let in_use = rows.iter().filter(|c| c.state == ChatState::InUse).count();
            let bytes: u64 = rows.iter().map(|c| c.bytes).sum();
            println!(
                "{}\t{} rows\t{} in use\t{}",
                tool.name(),
                rows.len(),
                in_use,
                crate::model::format_bytes(bytes)
            );
        }
        println!(
            "{} rows, {} unreadable locations, {:?}",
            result.items.len(),
            result.errors.len(),
            started.elapsed()
        );
        assert!(result.items.iter().all(|c| !c.selected));
    }

    fn make_fifo(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let c_path = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // SAFETY: c_path is a valid NUL-terminated path that outlives the call.
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
    }

    fn finishes_within_five_seconds<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
    ) -> Option<T> {
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(work());
        });
        receiver.recv_timeout(Duration::from_secs(5)).ok()
    }

    #[test]
    fn reads_of_a_fifo_return_nothing_instead_of_blocking() {
        let home = scratch("chats-fifo");
        let fifo = home.join("pipe.jsonl");
        make_fifo(&fifo);
        let link = home.join("link.jsonl");
        std::os::unix::fs::symlink(&fifo, &link).unwrap();
        for path in [fifo, link] {
            let results = finishes_within_five_seconds(move || {
                (
                    read_head(&path, HEAD_BYTES),
                    read_tail(&path, TAIL_BYTES),
                    first_line(&path, HEAD_BYTES),
                    read_json(&path, STATE_BYTES),
                )
            });
            let results = results.expect("a read of a FIFO did not return within 5 seconds");
            assert!(results.0.is_none() && results.1.is_none());
            assert!(results.2.is_none() && results.3.is_none());
        }
    }

    #[test]
    fn project_root_fifo_does_not_block_a_scan() {
        let home = scratch("chats-fifo-root");
        put(
            &home,
            ".gemini/tmp/proj/chats/session-2026-11-03T10-00-44444444.jsonl",
            &format!("{{\"sessionId\":\"{U4}\"}}\n"),
        );
        make_fifo(&home.join(".gemini/tmp/proj/.project_root"));
        let rows = finishes_within_five_seconds(move || scan(&home))
            .expect("a scan with a FIFO named .project_root did not return within 5 seconds");
        assert_eq!(find(&rows, ChatTool::Gemini).project, "proj");
    }

    #[test]
    fn json_reads_stop_at_the_cap() {
        let home = scratch("chats-cap");
        let path = put(&home, "state.json", "{\"a\":\"0123456789\"}");
        assert!(read_json(&path, 1_000).is_some());
        assert!(read_json(&path, 5).is_none());
    }

    #[test]
    fn gemini_lookup_reads_each_header_a_constant_number_of_times() {
        let home = scratch("chats-gemini-linear");
        let count = 40;
        for index in 0..count {
            let id = format!("{index:08}-1111-4111-8111-111111111111");
            put(
                &home,
                &format!(".gemini/tmp/proj/chats/session-2026-11-03T10-00-{index:08}.jsonl"),
                &format!("{{\"sessionId\":\"{id}\"}}\n"),
            );
            put(
                &home,
                &format!(".gemini/tmp/proj/chats/{id}/sub.jsonl"),
                "{}",
            );
        }
        OPENS.with(|opens| opens.set(0));
        let rows = scan(&home);
        let opens = OPENS.with(std::cell::Cell::get);
        assert_eq!(rows.len(), count);
        assert!(
            opens <= 3 * count,
            "{opens} header reads for {count} sessions"
        );
    }

    #[test]
    fn invisible_format_characters_are_stripped_from_titles_and_projects() {
        let home = scratch("chats-invisible");
        put(
            &home,
            &format!(".claude/projects/-p/{U1}.jsonl"),
            "{\"type\":\"user\",\"cwd\":\"/Users/me/pro\\u200bj\\u202e\",\"timestamp\":\"2026-11-01T10:00:00.000Z\"}\n{\"type\":\"ai-title\",\"aiTitle\":\"Fix\\u200f the\\u2066 \\ufeffbuild\\u2028\"}\n",
        );
        let rows = scan(&home);
        let chat = find(&rows, ChatTool::ClaudeCode);
        assert_eq!(chat.project, "/Users/me/proj");
        assert_eq!(chat.title.as_deref(), Some("Fix the build"));
    }

    #[test]
    fn reasonix_prefix_accepts_dotted_models_and_empty_recent_folder_is_in_use() {
        assert_eq!(
            reasonix_prefix("20260809-151857.123456789-claude-3.5-sonnet.jsonl"),
            Some(("20260809-151857.123456789-claude-3.5-sonnet", ".jsonl"))
        );
        assert_eq!(
            reasonix_prefix("20260809-151857.123456789-gpt-4.1.events.jsonl"),
            Some(("20260809-151857.123456789-gpt-4.1", ".events.jsonl"))
        );

        let home = crate::test_support::fresh_scratch("chats-empty-recent");
        let session = home.join(format!(
            ".cursor/projects/Users-me-cur/agent-transcripts/{U1}"
        ));
        fs::create_dir_all(&session).unwrap();
        let rows = scan(&home);
        let cursor = find(&rows, ChatTool::Cursor);
        assert_eq!(cursor.state, ChatState::InUse);
    }
}
