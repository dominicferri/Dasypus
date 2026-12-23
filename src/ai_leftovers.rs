//! AI leftovers: caches and temporary files of AI tools, and data of AI
//! apps that are not installed.

use crate::homebrew::{brew_trust_problem, CommandOutput, PASSED_ENV};
use crate::installed_apps::{app_roots, installed_owners, running_bundle, Owners};
use crate::model::{CleanCategory, CleanItem};
use crate::scanner::{
    finish_items, hides_or_reorders_text, home_relative_lowercase, is_plain_absolute_path,
    sort_largest_first, Control, Found, ScanResult,
};
use crate::system::{running_processes, ProcessInfo};
use crate::terminal_chats::{chat_store_roots, process_alive};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Reads the running processes; None when they could not be read.
pub type ProcessList = Arc<dyn Fn() -> Option<Vec<ProcessInfo>> + Send + Sync>;

/// Where the scan looks. Production values come from `for_home`; tests pass
/// fixture folders.
#[derive(Clone)]
struct AiRoots {
    /// Home folder that the known cache and app data paths are relative to.
    pub home: PathBuf,
    /// Where installed apps are looked for.
    pub app_roots: Vec<PathBuf>,
    /// Bundles that count as installed wherever they are.
    pub extra_bundles: Vec<PathBuf>,
    /// Reads the running processes; None when they could not be read.
    pub processes: ProcessList,
}

impl AiRoots {
    /// Returns the production roots for `home`, with the same app folders as `LeftoverRoots::for_home`.
    pub fn for_home(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            app_roots: app_roots(home),
            extra_bundles: running_bundle().into_iter().collect(),
            processes: Arc::new(running_processes),
        }
    }
}

struct Prune {
    tool: &'static str,
    candidates: &'static [&'static str],
    args: &'static [&'static str],
    trailing: &'static [&'static str],
    env: &'static [(&'static str, &'static str)],
}

const UV_PRUNE: Prune = Prune {
    tool: "uv",
    candidates: &[
        "/opt/homebrew/bin/uv",
        "/usr/local/bin/uv",
        "~/.local/bin/uv",
        "~/.cargo/bin/uv",
    ],
    args: &["cache", "prune", "--cache-dir"],
    trailing: &["--no-config"],
    env: &[("UV_LOCK_TIMEOUT", "30")],
};

const PRUNE_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

struct AiCache {
    relative: &'static str,
    reason: &'static str,
    owners: &'static [&'static str],
    prune: Option<&'static Prune>,
}

const CODEX: &[&str] = &["codex", "Codex"];

// ADR-0010: AI cache in-use check and prune
const CACHES: [AiCache; 10] = [
    AiCache {
        relative: ".cache/uv",
        reason: "Removing the uv cache can stop AI tools and MCP servers that run from it. You may need to rebuild their Python environments.",
        owners: &["uv", "uvx"],
        prune: Some(&UV_PRUNE),
    },
    AiCache {
        relative: ".npm/_npx",
        reason: "Removing the npx cache can stop MCP servers. They may need to download their packages again before your agents can use them.",
        owners: &["npx", "npm"],
        prune: None,
    },
    AiCache {
        relative: ".codex/.tmp",
        reason: "Codex can store plugin marketplaces here. Removing this folder can make plugins unavailable.",
        owners: CODEX,
        prune: None,
    },
    AiCache {
        relative: ".codex/tmp",
        reason: "Codex tools can run from this folder. Moving it can interrupt an agent's work.",
        owners: CODEX,
        prune: None,
    },
    AiCache {
        relative: ".codex/cache",
        reason: "Codex may need to download files again. Tools that need them can fail while offline.",
        owners: CODEX,
        prune: None,
    },
    AiCache {
        relative: ".cache/whisper",
        reason: "Removing Whisper models stops local transcription until you restore or download the models again.",
        owners: &["whisper"],
        prune: None,
    },
    AiCache {
        relative: ".cache/torch",
        reason: "Removing PyTorch models can stop local AI tasks until you restore or download the models again.",
        owners: &[],
        prune: None,
    },
    AiCache {
        relative: "Library/Caches/claude-cli-nodejs",
        reason: "Claude Code keeps logs and cached files here. Moving them can interrupt active tools and removes troubleshooting records.",
        owners: &["claude"],
        prune: None,
    },
    AiCache {
        relative: "Library/Application Support/Claude/Cache",
        reason: "Claude may need to reload data. Moving this cache while Claude is open can interrupt your work.",
        owners: &["Claude"],
        prune: None,
    },
    AiCache {
        relative: ".firecrawl",
        reason: "This folder holds saved web pages. Agents that use those copies will lose access to them.",
        owners: &["firecrawl"],
        prune: None,
    },
];

const INTERPRETERS: [&str; 4] = ["node", "bun", "deno", "python"];

fn base_name(word: &str) -> &str {
    word.rsplit('/').next().unwrap_or(word)
}

// ADR-0010: AI cache in-use check and prune
fn program_names(command: &str) -> Vec<&str> {
    const BUNDLE_PROGRAMS: &str = ".app/Contents/MacOS/";
    let mut names = names_at_start(command);
    let bundle = command
        .find(BUNDLE_PROGRAMS)
        .filter(|&at| command.starts_with('/') && !command[..at].contains(" /"));
    if let Some(at) = bundle {
        names.extend(names_at_start(&command[at + BUNDLE_PROGRAMS.len()..]));
    }
    names
}

fn names_at_start(command: &str) -> Vec<&str> {
    let mut words = command.split_whitespace();
    let program = words.next().map_or("", base_name);
    let mut names = vec![program];
    let program = program.to_lowercase();
    if !INTERPRETERS.iter().any(|name| program.starts_with(name)) {
        return names;
    }
    let mut may_be_option_value = false;
    for word in words {
        if word.starts_with('-') {
            may_be_option_value = word != "-m" && !word.contains('=');
            continue;
        }
        names.push(base_name(word));
        if !may_be_option_value {
            break;
        }
        may_be_option_value = false;
    }
    names
}

pub(crate) fn names_path_inside(command: &str, folder: &str) -> bool {
    let command = command.to_lowercase();
    command.match_indices(folder).any(|(at, _)| {
        command[at + folder.len()..]
            .chars()
            .next()
            .is_none_or(|next| next == '/' || next.is_whitespace())
    })
}

fn uses_cache(owners: &[&str], folder: &str, command: &str) -> bool {
    program_names(command)
        .iter()
        .any(|name| owners.contains(name))
        || names_path_inside(command, folder)
}

pub(crate) fn cache_in_use(
    owners: &[&str],
    path: &Path,
    processes: Option<&[ProcessInfo]>,
) -> bool {
    let Some(processes) = processes else {
        return true;
    };
    let folder = path.to_string_lossy().to_lowercase();
    processes
        .iter()
        .any(|process| uses_cache(owners, &folder, &process.command))
}

/// A running process that uses one of the AI caches.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheHolder {
    pub pid: i32,
    /// User ID that owns the process.
    pub uid: u32,
    /// The program name and its first few arguments, with control and
    /// invisible format characters removed and cut to 60 characters.
    pub short: String,
    /// The full command line, exactly as `ps` printed it.
    pub command: String,
}

impl CacheHolder {
    /// The full command line with control and invisible format characters
    /// removed, for showing to people.
    pub fn shown_command(&self) -> String {
        visible_text(&self.command)
    }
}

const SHORT_WORDS: usize = 4;
const SHORT_CHARS: usize = 60;

fn visible_text(text: &str) -> String {
    text.split_whitespace()
        .map(|word| {
            word.chars()
                .filter(|c| !c.is_control() && !hides_or_reorders_text(*c))
                .collect::<String>()
        })
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

fn cut(text: String, chars: usize) -> String {
    if text.chars().count() > chars {
        format!("{}…", text.chars().take(chars - 1).collect::<String>())
    } else {
        text
    }
}

fn short_command(command: &str) -> String {
    let words: Vec<&str> = command
        .split_whitespace()
        .take(SHORT_WORDS)
        .enumerate()
        .map(|(at, word)| {
            if at == 0 || word.starts_with('/') {
                base_name(word)
            } else {
                word
            }
        })
        .collect();
    cut(visible_text(&words.join(" ")), SHORT_CHARS)
}

/// The processes that make each known cache under `home` count as in use,
/// by the same rule the scan uses: an owner program name, or a command line
/// that names a path inside the cache. Caches nothing uses are left out.
pub fn ai_cache_holders(
    home: &Path,
    processes: &[ProcessInfo],
) -> Vec<(PathBuf, Vec<CacheHolder>)> {
    CACHES
        .iter()
        .filter_map(|cache| {
            let path = home.join(cache.relative);
            let folder = path.to_string_lossy().to_lowercase();
            let holders: Vec<CacheHolder> = processes
                .iter()
                .filter(|process| uses_cache(cache.owners, &folder, &process.command))
                .map(|process| CacheHolder {
                    pid: process.pid,
                    uid: process.uid,
                    short: short_command(&process.command),
                    command: process.command.clone(),
                })
                .collect();
            (!holders.is_empty()).then_some((path, holders))
        })
        .collect()
}

fn cache_for(relative: &Path) -> Option<&'static AiCache> {
    CACHES.iter().find(|cache| same(cache.relative, relative))
}

pub(crate) struct ToolCache {
    pub warning: &'static str,
    pub owners: &'static [&'static str],
}

pub(crate) fn tool_cache(path: &Path, home: &Path) -> Option<ToolCache> {
    let relative = path.strip_prefix(home).ok()?.to_str()?.to_ascii_lowercase();
    if let Some(cache) = cache_for(Path::new(&relative)) {
        return Some(ToolCache {
            warning: cache.reason,
            owners: cache.owners,
        });
    }
    let (warning, owners): (&str, &[&str]) = match relative.as_str() {
        "library/caches/camoufox" => (
            "This folder can contain the Camoufox browser. Agents that use this copy will lose browser access until you restore or reinstall it.",
            &["camoufox", "camoufox-mcp"],
        ),
        name if name.starts_with("library/caches/camoufox-mcp-") => (
            "Moving this folder removes the Camoufox browser. AI agents that use this copy cannot browse until you restore or reinstall it.",
            &["camoufox", "camoufox-mcp"],
        ),
        "library/caches/ms-playwright-mcp" => (
            "Playwright stores browser profiles here. Removing them can sign agents out of websites and erase browser settings.",
            &["playwright-mcp"],
        ),
        "library/caches/ms-playwright" | "library/caches/ms-playwright-go" | ".cache/ms-playwright" | ".cache/puppeteer" => (
            "This folder can contain browsers or drivers. Browser automation can stop working until you restore or reinstall them.",
            &["playwright", "playwright-mcp", "puppeteer"],
        ),
        ".cache/chrome-devtools-mcp" => (
            "Chrome DevTools can store browser profiles here. Moving this folder can disrupt browser tools or sign you out.",
            &["chrome-devtools-mcp"],
        ),
        ".cache/codex-runtimes" => (
            "Codex plugins can use programs installed here. Removing them can stop those plugins from running.",
            CODEX,
        ),
        ".cache/opencode" => (
            "OpenCode can run plugins from this folder. Moving it can disable those plugins until you restore or reinstall them.",
            &["opencode"],
        ),
        ".cache/huggingface" | ".cache/transformers" | ".cache/llama.cpp" | ".cache/mlx" => (
            "AI tools can lose access to downloaded models. Local tasks may fail until you restore the folder or download the models again.",
            &[],
        ),
        "library/caches/com.anthropic.claudefordesktop" => (
            "Moving the Claude desktop cache can interrupt active work. Close Claude before clearing it.",
            &["Claude"],
        ),
        "library/caches/com.openai.codex" | "library/caches/com.openai.chat" => (
            "Moving this cache can interrupt Codex or ChatGPT. Close the app before clearing it.",
            &["Codex", "codex", "ChatGPT"],
        ),
        "library/caches/zed" => (
            "Moving this cache can interrupt Zed and its extensions. Close Zed before clearing it.",
            &["Zed", "zed"],
        ),
        _ => return None,
    };
    Some(ToolCache { warning, owners })
}

struct AiApp {
    name: &'static str,
    bundle_ids: &'static [&'static str],
    app_names: &'static [&'static str],
    data: &'static [&'static str],
}

const AI_APPS: [AiApp; 5] = [
    AiApp {
        name: "Zed",
        bundle_ids: &["dev.zed.Zed", "dev.zed.Zed-Preview"],
        app_names: &["Zed", "Zed Preview"],
        data: &[
            "Library/Application Support/Zed",
            "Library/Caches/Zed",
            "Library/Logs/Zed",
            ".config/zed",
        ],
    },
    AiApp {
        name: "Warp",
        bundle_ids: &["dev.warp.Warp-Stable", "dev.warp-lite.WarpLite"],
        app_names: &["Warp", "WarpLite"],
        data: &[
            "Library/Application Support/dev.warp.Warp-Stable",
            "Library/Group Containers/2BBY89MBSN.dev.warp",
        ],
    },
    AiApp {
        name: "ChatGPT",
        bundle_ids: &["com.openai.chat"],
        app_names: &["ChatGPT"],
        data: &[
            "Library/Application Support/com.openai.chat",
            "Library/Application Support/OpenAI",
            "Library/Caches/com.openai.chat",
        ],
    },
    AiApp {
        name: "Codex",
        bundle_ids: &["com.openai.codex"],
        app_names: &["Codex"],
        data: &["Library/Application Support/Codex"],
    },
    AiApp {
        name: "Grok Bot",
        bundle_ids: &[],
        app_names: &["Grok Bot", "Grok"],
        data: &[
            "Library/Application Support/Grok Bot",
            "Library/Application Support/grok-bot-computer-use",
            ".grokbot",
        ],
    },
];

#[derive(Clone, Copy, Eq, PartialEq)]
enum Reach {
    Exact,
    Tree,
    Prefix,
}

// ADR-0006: AI leftovers protected paths
const PROTECTED: [(&str, Reach); 35] = [
    (".claude", Reach::Tree),
    (".claude.json", Reach::Prefix),
    (".config/agents", Reach::Tree),
    (".vault", Reach::Tree),
    (".ssh", Reach::Tree),
    (".gnupg", Reach::Tree),
    (".codex", Reach::Exact),
    (".codex/auth.json", Reach::Tree),
    (".codex/config.toml", Reach::Tree),
    (".codex/skills", Reach::Tree),
    (".codex/sessions", Reach::Tree),
    (".codex/archived_sessions", Reach::Tree),
    (".gemini", Reach::Exact),
    (".gemini/tmp", Reach::Tree),
    (".gemini/settings.json", Reach::Tree),
    (".gemini/oauth_creds.json", Reach::Tree),
    (".gemini/google_accounts.json", Reach::Tree),
    (".cursor", Reach::Tree),
    (".grok", Reach::Tree),
    ("applications/ai-memory", Reach::Tree),
    ("library/application support/ai-memory", Reach::Tree),
    (".local/share/ai-memory-project-bridge", Reach::Tree),
    (".hyperresearch", Reach::Tree),
    (".mcp-servers", Reach::Tree),
    (".ollama", Reach::Tree),
    (".mineru", Reach::Tree),
    (".local/share/uv/tools", Reach::Tree),
    (".venv", Reach::Tree),
    (".claude-science", Reach::Tree),
    ("library/application support/claude", Reach::Exact),
    (
        "library/application support/claude/config.json",
        Reach::Tree,
    ),
    (
        "library/application support/claude/claude_desktop_config.json",
        Reach::Tree,
    ),
    ("library/keychains", Reach::Tree),
    (".config", Reach::Exact),
    (".local/share", Reach::Exact),
];

fn is_protected(relative: &Path) -> bool {
    if relative.as_os_str().is_empty()
        || relative
            .components()
            .any(|part| part.as_os_str() == "models")
    {
        return true;
    }
    PROTECTED.iter().any(|(protected, reach)| {
        let protected = Path::new(protected);
        protected.starts_with(relative)
            || match reach {
                Reach::Exact => false,
                Reach::Tree => relative.starts_with(protected),
                Reach::Prefix => relative.components().next().is_some_and(|first| {
                    first
                        .as_os_str()
                        .to_str()
                        .is_some_and(|first| first.starts_with(&*protected.to_string_lossy()))
                }),
            }
    }) || chat_store_roots_kept()
        .any(|root| root.starts_with(relative) || relative.starts_with(&root))
}

fn chat_store_roots_kept() -> impl Iterator<Item = PathBuf> {
    let listed: Vec<PathBuf> = CACHES
        .iter()
        .map(|cache| cache.relative)
        .chain(AI_APPS.iter().flat_map(|app| app.data.iter().copied()))
        .map(|listed| PathBuf::from(listed.to_lowercase()))
        .collect();
    chat_store_roots()
        .map(|root| PathBuf::from(root.to_lowercase()))
        .filter(move |root| {
            !listed
                .iter()
                .any(|listed| listed.starts_with(root) || root.starts_with(listed))
        })
}

fn listable(path: &Path, home: &Path) -> Option<PathBuf> {
    if !is_plain_absolute_path(path) {
        return None;
    }
    if fs::symlink_metadata(path).ok()?.file_type().is_symlink() {
        return None;
    }
    let relative = home_relative_lowercase(path, home)?;
    (!is_protected(&relative)
        && matches!(
            fs::symlink_metadata(path.join("models")),
            Err(error) if error.kind() == ErrorKind::NotFound
        ))
    .then_some(relative)
}

fn same(listed: &str, relative: &Path) -> bool {
    Path::new(&listed.to_lowercase()) == relative
}

fn is_installed(app: &AiApp, owners: &Owners, roots: &AiRoots) -> bool {
    app.bundle_ids.iter().any(|id| owners.owns(id))
        || app.app_names.iter().any(|name| {
            roots
                .app_roots
                .iter()
                .any(|root| fs::symlink_metadata(root.join(format!("{name}.app"))).is_ok())
        })
}

fn missing_app_for(relative: &Path, roots: &AiRoots, control: &Control) -> Option<&'static AiApp> {
    let app = AI_APPS
        .iter()
        .find(|app| app.data.iter().any(|data| same(data, relative)))?;
    let owners = installed_owners(&roots.app_roots, &roots.extra_bundles, control);
    if control.is_stopped() {
        return None;
    }
    (!is_installed(app, &owners, roots)).then_some(app)
}

fn shown_name(path: &Path, home: &Path) -> String {
    path.strip_prefix(home)
        .map(|rest| format!("~/{}", rest.display()))
        .unwrap_or_else(|_| path.display().to_string())
}

/// Runs `scan_ai_leftovers_in` with the production roots for `home`.
pub fn scan_ai_leftovers(home: &Path, control: &Control) -> ScanResult<CleanItem> {
    scan_ai_leftovers_in(&AiRoots::for_home(home), control)
}

/// Runs `scan_ai_leftovers_in` with the production roots for `home`, reading
/// the running processes with `processes`.
pub fn scan_ai_leftovers_with(
    home: &Path,
    processes: ProcessList,
    control: &Control,
) -> ScanResult<CleanItem> {
    let roots = AiRoots {
        processes,
        ..AiRoots::for_home(home)
    };
    scan_ai_leftovers_in(&roots, control)
}

/// Lists the known AI caches and data of AI apps that are not installed,
/// largest first. Nothing is selected. Saved conversations are listed in
/// the Terminal chats section instead.
fn scan_ai_leftovers_in(roots: &AiRoots, control: &Control) -> ScanResult<CleanItem> {
    let home = &roots.home;
    let result = ScanResult::default();
    let mut found = Vec::new();
    let mut add = |path: PathBuf, category: CleanCategory, note: String| {
        let name = shown_name(&path, home);
        found.push(
            Found::new(path, category)
                .with_note(note)
                .with_name(Some(name)),
        );
    };

    let processes = (roots.processes)();
    for cache in &CACHES {
        let path = home.join(cache.relative);
        if listable(&path, home).is_some() {
            let category = if cache_in_use(cache.owners, &path, processes.as_deref()) {
                CleanCategory::AiCacheInUse
            } else {
                CleanCategory::AiCache
            };
            add(path, category, cache.reason.to_string());
        }
    }

    let owners = installed_owners(&roots.app_roots, &roots.extra_bundles, control);
    if control.is_stopped() {
        return result;
    }
    for app in AI_APPS
        .iter()
        .filter(|app| !is_installed(app, &owners, roots))
    {
        for data in app.data {
            let path = home.join(data);
            if listable(&path, home).is_some() {
                let note = format!(
                    "Dasypus couldn't find the {} app. Other tools may still use these files. Moving this folder can remove access to settings or saved work.",
                    app.name
                );
                add(path, CleanCategory::AiAppData, note);
            }
        }
    }

    let mut result = finish_items(found, result, control);
    sort_largest_first(&mut result.items);
    result
}

pub(crate) fn is_safe_ai_leftover_path(path: &Path, category: CleanCategory, home: &Path) -> bool {
    is_safe_ai_leftover_path_in(path, category, &AiRoots::for_home(home))
}

/// An allow-list: true only for a path the scan lists under the same kind.
/// It must be exactly one of the known caches, or data of a known AI app
/// that is still not installed; it must not be, hold, or sit inside a
/// protected path; and it must be a real entry inside the home folder, not
/// a symlink.
fn is_safe_ai_leftover_path_in(path: &Path, category: CleanCategory, roots: &AiRoots) -> bool {
    let Some(relative) = listable(path, &roots.home) else {
        return false;
    };
    match category {
        CleanCategory::AiCache => cache_for(&relative)
            .is_some_and(|cache| !cache_in_use(cache.owners, path, (roots.processes)().as_deref())),
        CleanCategory::AiAppData => {
            missing_app_for(&relative, roots, &Control::default()).is_some()
        }
        _ => false,
    }
}

/// A prune command ready to run: the trusted tool, its arguments, and the
/// cache folder it works on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PruneCommand {
    /// Name of the tool, as shown to people.
    pub tool: &'static str,
    /// The tool's executable, found in its fixed list and trusted.
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The cache folder the tool prunes.
    pub cache: PathBuf,
    env: &'static [(&'static str, &'static str)],
}

impl PruneCommand {
    /// The command as it reads in a terminal.
    pub fn command_line(&self) -> String {
        std::iter::once(self.program.to_string_lossy().into_owned())
            .chain(self.args.iter().cloned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The warning the review shows before the command runs.
    pub fn warning(&self) -> String {
        format!(
            "This runs {tool}'s own prune command. {tool} removes the cache entries it no longer needs itself. They do not go to the Trash, and Put Back will not work.",
            tool = self.tool
        )
    }
}

/// Finds and runs prune tools. Tests pass a fake.
pub trait PruneRunner: Send + Sync {
    /// The first of `candidates` that is a file and passes the ownership
    /// check, or why there is none.
    fn find(&self, tool: &str, candidates: &[PathBuf]) -> Result<PathBuf, String>;
    /// Runs the command and returns what it printed.
    fn run(&self, command: &PruneCommand) -> CommandOutput;
}

/// Finds tools owned by this user or root and runs them directly, never
/// through a shell.
pub struct SystemPrune {
    uid: u32,
}

impl Default for SystemPrune {
    fn default() -> Self {
        // SAFETY: getuid has no preconditions and cannot fail.
        let uid = unsafe { libc::getuid() };
        Self { uid }
    }
}

impl PruneRunner for SystemPrune {
    fn find(&self, tool: &str, candidates: &[PathBuf]) -> Result<PathBuf, String> {
        let mut problems = Vec::new();
        for path in candidates.iter().filter(|path| path.is_file()) {
            match brew_trust_problem(path, self.uid) {
                None => return Ok(path.clone()),
                Some(problem) => problems.push(format!(
                    "Dasypus did not use the {tool} at {}: {problem}",
                    path.display()
                )),
            }
        }
        if problems.is_empty() {
            let places: Vec<String> = candidates
                .iter()
                .map(|path| path.display().to_string())
                .collect();
            Err(format!(
                "{tool} was not found. Dasypus looks for it at {}.",
                places.join(", ")
            ))
        } else {
            Err(problems.join(" "))
        }
    }

    fn run(&self, command: &PruneCommand) -> CommandOutput {
        match prune_process(command).output() {
            Ok(output) => CommandOutput {
                success: output.status.success(),
                code: output.status.code(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            },
            Err(error) => CommandOutput {
                stderr: format!(
                    "{tool} did not start: {error}. Check that {tool} is installed, then try again.",
                    tool = command.tool
                ),
                ..CommandOutput::default()
            },
        }
    }
}

fn prune_process(command: &PruneCommand) -> Command {
    let mut process = Command::new(&command.program);
    process.args(&command.args).env_clear().stdin(Stdio::null());
    for name in PASSED_ENV {
        if let Some(value) = std::env::var_os(name) {
            process.env(name, value);
        }
    }
    process
        .env("PATH", PRUNE_PATH)
        .envs(command.env.iter().copied());
    process
}

/// The prune command for the cache at `path`: None when the path is not a
/// listed cache or its tool has no prune command, and the reason when the
/// tool is not found or not trusted.
pub fn prune_command(
    path: &Path,
    home: &Path,
    runner: &dyn PruneRunner,
) -> Option<Result<PruneCommand, String>> {
    let relative = listable(path, home)?;
    let prune = cache_for(&relative)?.prune?;
    let candidates: Vec<PathBuf> = prune
        .candidates
        .iter()
        .map(|candidate| match candidate.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(candidate),
        })
        .collect();
    Some(runner.find(prune.tool, &candidates).map(|program| {
        PruneCommand {
            tool: prune.tool,
            program,
            args: prune
                .args
                .iter()
                .map(|arg| arg.to_string())
                .chain(std::iter::once(path.to_string_lossy().into_owned()))
                .chain(prune.trailing.iter().map(|arg| arg.to_string()))
                .collect(),
            cache: path.to_path_buf(),
            env: prune.env,
        }
    }))
}

const TOOL_TEXT_CHARS: usize = 160;

/// What one prune run did, for the status bar and Activity.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PruneReport {
    /// The command line that ran, or that was refused.
    pub command: String,
    pub success: bool,
    /// The tool's last line of output or error, or why it did not run, with
    /// control characters removed and cut to 160 characters.
    pub text: String,
    /// True when the tool gave up waiting for its cache lock, so it removed
    /// nothing.
    pub lock_timeout: bool,
}

/// How long uv waits for its cache lock before prune gives up, as set in
/// the prune command's environment.
pub const UV_LOCK_WAIT_SECONDS: u64 = 30;

const UV_LOCK_TIMEOUT_TEXT: &str = "when waiting for lock";

/// The uv processes in `processes` that hold the uv cache lock while they
/// run, in a few words, such as "uvx is running 2 tools". None when no uv
/// process runs.
pub fn uv_lock_holders<C: AsRef<str>>(processes: &[C]) -> Option<String> {
    let (mut tools, mut programs, mut others) = (0, 0, 0);
    for command in processes {
        let mut words = command.as_ref().split_whitespace().map(base_name);
        match (words.next(), words.next(), words.next()) {
            (Some("uvx"), ..) | (Some("uv"), Some("tool"), Some("uvx" | "run")) => tools += 1,
            (Some("uv"), Some("run"), _) => programs += 1,
            (Some("uv"), ..) => others += 1,
            _ => {}
        }
    }
    let mut parts = Vec::new();
    if tools > 0 {
        parts.push(format!("uvx is running {}", plural(tools, "tool", "tools")));
    }
    if programs > 0 {
        parts.push(format!(
            "uv run is running {}",
            plural(programs, "program", "programs")
        ));
    }
    if others > 0 {
        let verb = if others == 1 { "is" } else { "are" };
        parts.push(format!(
            "{} {verb} running",
            plural(others, "other uv command", "other uv commands")
        ));
    }
    let last = parts.pop()?;
    Some(match parts.len() {
        0 => last,
        1 => format!("{} and {last}", parts[0]),
        _ => format!("{}, and {last}", parts.join(", ")),
    })
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

fn tool_text(output: &CommandOutput) -> String {
    let line = output
        .stdout
        .lines()
        .chain(output.stderr.lines())
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default();
    let clean: String = line.chars().filter(|c| !c.is_control()).collect();
    let clean = clean.trim();
    if clean.chars().count() > TOOL_TEXT_CHARS {
        format!(
            "{}…",
            clean.chars().take(TOOL_TEXT_CHARS).collect::<String>()
        )
    } else {
        clean.to_string()
    }
}

/// Checks the reviewed command again right before it runs: the cache must
/// still be a listed, prunable cache, and the tool must still be found at the
/// same trusted path. Then runs it once.
pub fn run_prune(reviewed: &PruneCommand, home: &Path, runner: &dyn PruneRunner) -> PruneReport {
    let refused = |text: String| PruneReport {
        command: reviewed.command_line(),
        success: false,
        text,
        lock_timeout: false,
    };
    let current = match prune_command(&reviewed.cache, home, runner) {
        None => {
            return refused(format!(
                "{} is no longer a cache Dasypus prunes.",
                reviewed.cache.display()
            ))
        }
        Some(Err(reason)) => return refused(reason),
        Some(Ok(current)) => current,
    };
    if current != *reviewed {
        return refused(format!(
            "The command changed since the review. It is now: {}",
            current.command_line()
        ));
    }
    let output = runner.run(&current);
    let text = tool_text(&output);
    PruneReport {
        command: current.command_line(),
        success: output.success,
        lock_timeout: !output.success
            && (output.stderr.contains(UV_LOCK_TIMEOUT_TEXT)
                || output.stdout.contains(UV_LOCK_TIMEOUT_TEXT)),
        text: match (text.is_empty(), output.code) {
            (false, _) => text,
            (true, Some(code)) => format!("exit {code}"),
            (true, None) => "did not finish".to_string(),
        },
    }
}

/// The signal a quit sends.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum QuitSignal {
    /// Asks the process to quit.
    Term,
    /// Ends the process at once.
    Kill,
}

impl QuitSignal {
    pub fn name(self) -> &'static str {
        match self {
            Self::Term => "SIGTERM",
            Self::Kill => "SIGKILL",
        }
    }

    fn number(self) -> i32 {
        match self {
            Self::Term => libc::SIGTERM,
            Self::Kill => libc::SIGKILL,
        }
    }
}

/// The user, process and parent process of Dasypus.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    pub uid: u32,
    pub pid: i32,
    pub ppid: i32,
}

impl Identity {
    pub fn current() -> Self {
        // SAFETY: getuid and getppid have no preconditions and cannot fail.
        let (uid, ppid) = unsafe { (libc::getuid(), libc::getppid()) };
        Self {
            uid,
            pid: std::process::id() as i32,
            ppid,
        }
    }
}

/// Reads processes and sends them signals. Tests pass a fake.
pub trait ProcessControl: Send + Sync {
    /// The running processes, or None when they could not be read.
    fn processes(&self) -> Option<Vec<ProcessInfo>>;
    /// Who Dasypus is, so it never signals itself or what started it.
    fn identity(&self) -> Identity;
    /// Sends `signal` to `pid`.
    fn signal(&self, pid: i32, signal: QuitSignal) -> std::io::Result<()>;
    /// True while `pid` exists.
    fn alive(&self, pid: i32) -> bool;
}

/// Reads processes with `ps` and signals them with `kill`.
pub struct SystemProcesses;

impl ProcessControl for SystemProcesses {
    fn processes(&self) -> Option<Vec<ProcessInfo>> {
        running_processes()
    }

    fn identity(&self) -> Identity {
        Identity::current()
    }

    fn signal(&self, pid: i32, signal: QuitSignal) -> std::io::Result<()> {
        if pid <= 1 {
            return Err(std::io::Error::from(std::io::ErrorKind::InvalidInput));
        }
        // SAFETY: kill has no memory preconditions; pid > 1 names one process, never a group.
        if unsafe { libc::kill(pid, signal.number()) } == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    }

    fn alive(&self, pid: i32) -> bool {
        process_alive(pid)
    }
}

/// Why Dasypus sent no signal to a process.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SignalRefusal {
    /// The latest scan did not list the process as using the cache.
    NotListed,
    /// The process list could not be read.
    ListUnreadable,
    /// The process ended, or its PID now belongs to another command.
    GoneOrChanged,
    /// Another user, or root, owns the process.
    OtherUser,
    /// The process is launchd, Dasypus itself, or a process that started Dasypus.
    Protected,
}

impl SignalRefusal {
    pub fn text(self, pid: i32) -> String {
        match self {
            Self::NotListed => format!(
                "process {pid} was not listed as using this cache in the latest scan, nothing sent"
            ),
            Self::ListUnreadable => {
                format!("the process list could not be read, so nothing was sent to process {pid}")
            }
            Self::GoneOrChanged => format!("process {pid} is gone or changed, nothing sent"),
            Self::OtherUser => {
                format!("process {pid} belongs to another user, nothing sent")
            }
            Self::Protected => format!(
                "process {pid} is a system process, Dasypus itself, or a process that started Dasypus, nothing sent"
            ),
        }
    }
}

// ADR-0010: AI cache in-use check and prune
/// Decides, right before a signal, whether `target` may get it. `matched`
/// is what the latest scan listed for the cache, `now` is the process list
/// read just now, and `me` is Dasypus.
pub fn check_signal(
    target: &CacheHolder,
    matched: &[CacheHolder],
    now: Option<&[ProcessInfo]>,
    me: Identity,
) -> Result<(), SignalRefusal> {
    if !matched
        .iter()
        .any(|listed| listed.pid == target.pid && listed.command == target.command)
    {
        return Err(SignalRefusal::NotListed);
    }
    let now = now.ok_or(SignalRefusal::ListUnreadable)?;
    let current = now
        .iter()
        .find(|process| process.pid == target.pid && process.command == target.command)
        .ok_or(SignalRefusal::GoneOrChanged)?;
    if current.uid != me.uid {
        return Err(SignalRefusal::OtherUser);
    }
    if target.pid <= 1 || target.pid == me.pid {
        return Err(SignalRefusal::Protected);
    }
    let mut ancestor = me.ppid;
    for _ in 0..=now.len() {
        if ancestor == target.pid {
            return Err(SignalRefusal::Protected);
        }
        match now.iter().find(|process| process.pid == ancestor) {
            Some(process) if ancestor > 1 => ancestor = process.ppid,
            _ => break,
        }
    }
    Ok(())
}

/// What quitting one process did.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum QuitResult {
    /// The signal was sent and the process ended.
    Quit,
    /// The signal was sent, but the process still ran when the wait ended.
    StillRunning,
    /// Nothing was sent.
    Refused(SignalRefusal),
    /// `kill` failed with this error.
    Failed(String),
}

/// One process of a quit, with what happened to it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuitOutcome {
    pub holder: CacheHolder,
    pub signal: QuitSignal,
    pub result: QuitResult,
}

/// Processes a person chose to quit, with what the latest scan listed for
/// their cache.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QuitRequest {
    /// The cache the processes use.
    pub cache: PathBuf,
    /// The processes shown in the dialogs.
    pub chosen: Vec<CacheHolder>,
    /// Every process the latest scan listed for the cache.
    pub matched: Vec<CacheHolder>,
    pub signal: QuitSignal,
}

/// How long a quit waits for its processes to end.
pub const QUIT_WAIT: Duration = Duration::from_secs(5);

const QUIT_POLL: Duration = Duration::from_millis(50);

/// Checks each chosen process with `check_signal` against a process list
/// read right before its signal, sends the signal to those that pass, then
/// waits up to `wait` for them to end.
pub fn quit_processes(
    request: &QuitRequest,
    control: &dyn ProcessControl,
    wait: Duration,
) -> Vec<QuitOutcome> {
    let me = control.identity();
    let mut outcomes: Vec<QuitOutcome> = request
        .chosen
        .iter()
        .map(|holder| {
            let now = control.processes();
            let result = match check_signal(holder, &request.matched, now.as_deref(), me) {
                Err(refusal) => QuitResult::Refused(refusal),
                Ok(()) => match control.signal(holder.pid, request.signal) {
                    Ok(()) => QuitResult::StillRunning,
                    Err(error) => QuitResult::Failed(error.to_string()),
                },
            };
            QuitOutcome {
                holder: holder.clone(),
                signal: request.signal,
                result,
            }
        })
        .collect();
    let deadline = Instant::now() + wait;
    loop {
        for outcome in &mut outcomes {
            if outcome.result == QuitResult::StillRunning && !control.alive(outcome.holder.pid) {
                outcome.result = QuitResult::Quit;
            }
        }
        let waiting = outcomes
            .iter()
            .any(|outcome| outcome.result == QuitResult::StillRunning);
        if !waiting || Instant::now() >= deadline {
            return outcomes;
        }
        std::thread::sleep(QUIT_POLL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::OperationResult;
    use crate::scanner::item_identity;
    use crate::test_support::{du_bytes, scratch};
    use crate::trash::trash_items;
    use std::fs::File;
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, SystemTime};

    const DAY: Duration = Duration::from_secs(86_400);

    #[test]
    fn a_prune_tool_that_cannot_start_is_named_with_what_to_do() {
        let command = PruneCommand {
            tool: "uv",
            program: PathBuf::from("/nonexistent/uv"),
            args: vec!["cache".to_string(), "prune".to_string()],
            cache: PathBuf::from("/nonexistent/cache"),
            env: &[],
        };
        let output = SystemPrune::default().run(&command);
        assert!(!output.success);
        let text = tool_text(&output);
        assert!(
            text.starts_with("uv did not start: ")
                && text.ends_with("Check that uv is installed, then try again."),
            "{text}"
        );
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![7_u8; bytes]).unwrap();
    }

    fn write_aged(path: &Path, age: Duration) {
        write(path, 100);
        File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(SystemTime::now() - age)
            .unwrap();
    }

    fn link(target: &Path, at: &Path) {
        fs::create_dir_all(at.parent().unwrap()).unwrap();
        if fs::symlink_metadata(at).is_err() {
            std::os::unix::fs::symlink(target, at).unwrap();
        }
    }

    const PLANTED_PROTECTED: [&str; 18] = [
        ".claude/settings.json",
        ".claude.json",
        ".claude.json.backup",
        ".config/agents/AGENTS.md",
        ".vault/vault.gpg",
        ".ssh/config",
        ".gnupg/pubring.kbx",
        ".codex/auth.json",
        ".codex/config.toml",
        ".codex/skills/x/SKILL.md",
        ".gemini/settings.json",
        ".ollama/models/blob",
        ".local/share/uv/tools/x/bin",
        ".venv/pyvenv.cfg",
        ".hyperresearch/x",
        ".mcp-servers/x",
        "Library/Application Support/Claude/config.json",
        "Library/Application Support/ai-memory/db",
    ];

    static FIXTURE: Mutex<()> = Mutex::new(());

    fn build_home() -> (MutexGuard<'static, ()>, AiRoots) {
        let fixture = FIXTURE
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let home = scratch("ai-leftovers-home");
        let apps = scratch("ai-leftovers-apps");
        let outside = scratch("ai-leftovers-outside/torch");
        write(&outside.join("weights.bin"), 4_096);
        for cache in [
            ".cache/uv/archive/a.whl",
            ".npm/_npx/1234/package.json",
            ".codex/tmp/t",
            ".codex/cache/c",
            ".gemini/tmp/g",
            "Library/Caches/claude-cli-nodejs/log.txt",
            "Library/Application Support/Claude/Cache/data_0",
            ".firecrawl/page.md",
        ] {
            write(&home.join(cache), 20_000);
        }
        write(&home.join(".cache/whisper/models/base.pt"), 20_000);
        link(&outside, &home.join(".cache/torch"));
        for planted in PLANTED_PROTECTED {
            write(&home.join(planted), 1_000);
        }
        let sessions = home.join(".codex/sessions/2026");
        write_aged(&sessions.join("01/05/a.jsonl"), DAY * 100);
        write_aged(&sessions.join("02/01/b.jsonl"), DAY * 100);
        write_aged(&sessions.join("02/27/c.jsonl"), DAY * 2);
        write_aged(&sessions.join("03/10/d.jsonl"), DAY * 29);
        write_aged(&sessions.join("04/10/e.jsonl"), DAY * 31);
        fs::create_dir_all(apps.join("Zed.app/Contents")).unwrap();
        fs::write(
            apps.join("Zed.app/Contents/Info.plist"),
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>dev.zed.Zed</string></dict></plist>\n",
        )
        .unwrap();
        for data in [
            "Library/Application Support/Zed/db",
            ".config/zed/settings.json",
            "Library/Application Support/dev.warp.Warp-Stable/warp.sqlite",
            ".grokbot/state",
        ] {
            write(&home.join(data), 30_000);
        }
        let roots = AiRoots {
            home,
            app_roots: vec![apps],
            extra_bundles: Vec::new(),
            processes: Arc::new(|| Some(Vec::new())),
        };
        (fixture, roots)
    }

    fn listed(result: &ScanResult<CleanItem>, category: CleanCategory) -> Vec<String> {
        let mut names: Vec<String> = result
            .items
            .iter()
            .filter(|item| item.category == category)
            .map(|item| item.name.clone())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn scan_lists_known_caches_and_missing_apps_with_sizes() {
        let (_fixture, roots) = build_home();
        let result = scan_ai_leftovers_in(&roots, &Control::default());
        assert_eq!(
            listed(&result, CleanCategory::AiCache),
            [
                "~/.cache/uv",
                "~/.codex/cache",
                "~/.codex/tmp",
                "~/.firecrawl",
                "~/.npm/_npx",
                "~/Library/Application Support/Claude/Cache",
                "~/Library/Caches/claude-cli-nodejs",
            ],
            "a cache holding a models folder, a symlink leading out of home, and the folder that holds Gemini chats stay out"
        );
        assert!(
            result.items.iter().all(|item| {
                let shown = item.name.to_lowercase();
                !shown.starts_with("~/.codex/sessions") && !shown.starts_with("~/.gemini/tmp")
            }),
            "saved conversations are listed only under Terminal chats"
        );
        assert_eq!(
            listed(&result, CleanCategory::AiAppData),
            [
                "~/.grokbot",
                "~/Library/Application Support/dev.warp.Warp-Stable"
            ],
            "Zed is installed, so its data stays"
        );
        assert!(result.items.iter().all(|item| !item.selected));
        assert!(result.items.iter().all(|item| item.complete));
        assert!(result
            .items
            .iter()
            .all(|item| item.note.as_deref().is_some_and(|note| !note.is_empty())));
        for item in &result.items {
            assert_eq!(item.bytes, du_bytes(&item.path), "{}", item.name);
            assert!(item.bytes >= 100, "{}", item.name);
        }
    }

    #[test]
    fn protected_paths_never_appear_and_the_guard_refuses_them() {
        let (_fixture, roots) = build_home();
        let result = scan_ai_leftovers_in(&roots, &Control::default());
        let home = &roots.home;
        for item in &result.items {
            let relative = item
                .path
                .strip_prefix(home)
                .unwrap()
                .to_string_lossy()
                .to_lowercase();
            for protected in [
                ".claude", ".config", ".vault", ".ssh", ".gnupg", ".ollama", ".venv", ".local",
            ] {
                assert!(
                    relative != protected && !relative.starts_with(&format!("{protected}/")),
                    "{relative}"
                );
            }
        }
        let mut refused: Vec<PathBuf> = PLANTED_PROTECTED
            .iter()
            .map(|path| home.join(path))
            .collect();
        refused.extend(
            [
                ".claude",
                ".codex",
                ".codex/sessions",
                ".codex/sessions/2026",
                ".codex/sessions/2026/01",
                ".codex/sessions/2026/04",
                ".codex/archived_sessions",
                ".gemini",
                ".gemini/tmp",
                ".gemini/tmp/g",
                ".config",
                ".config/agents",
                ".CLAUDE",
                "Library/Application Support/Claude",
                "Library/Application Support/ai-memory",
                ".cache/whisper",
                ".cache/whisper/models",
                ".cache/torch",
                ".cache/torch/weights.bin",
                ".ollama/models",
                ".local/share/uv/tools",
                ".cache",
                "Library",
                "",
            ]
            .iter()
            .map(|path| home.join(path)),
        );
        for path in &refused {
            for category in [
                CleanCategory::AiCache,
                CleanCategory::AiAppData,
                CleanCategory::TerminalChat,
                CleanCategory::Cache,
            ] {
                assert!(
                    !is_safe_ai_leftover_path_in(path, category, &roots),
                    "{} as {category:?}",
                    path.display()
                );
            }
        }
        assert!(is_safe_ai_leftover_path_in(
            &home.join(".cache/uv"),
            CleanCategory::AiCache,
            &roots
        ));
        assert!(is_safe_ai_leftover_path_in(
            &home.join(".CACHE/UV"),
            CleanCategory::AiCache,
            &roots
        ));
    }

    #[test]
    fn a_symlink_out_of_home_and_a_wrong_kind_are_refused() {
        let (_fixture, roots) = build_home();
        let home = &roots.home;
        assert!(!is_safe_ai_leftover_path_in(
            &home.join(".cache/torch"),
            CleanCategory::AiCache,
            &roots
        ));
        assert!(!is_safe_ai_leftover_path_in(
            &home.join(".cache/uv"),
            CleanCategory::TerminalChat,
            &roots
        ));
        assert!(!is_safe_ai_leftover_path_in(
            &home.join(".cache/uv"),
            CleanCategory::AiAppData,
            &roots
        ));
        let outside = scratch("ai-leftovers-outside/torch");
        assert!(!is_safe_ai_leftover_path_in(
            &outside,
            CleanCategory::AiCache,
            &roots
        ));
    }

    #[test]
    fn app_data_is_listed_only_while_its_app_is_absent() {
        let (_fixture, roots) = build_home();
        let home = &roots.home;
        let warp = home.join("Library/Application Support/dev.warp.Warp-Stable");
        let zed = home.join("Library/Application Support/Zed");
        assert!(is_safe_ai_leftover_path_in(
            &warp,
            CleanCategory::AiAppData,
            &roots
        ));
        assert!(!is_safe_ai_leftover_path_in(
            &zed,
            CleanCategory::AiAppData,
            &roots
        ));

        let mut warp_installed = roots.clone();
        let other_apps = scratch("ai-leftovers-apps-warp");
        write(&other_apps.join("Warp.app/Contents/MacOS/stable"), 10);
        warp_installed.app_roots.push(other_apps);
        assert!(!is_safe_ai_leftover_path_in(
            &warp,
            CleanCategory::AiAppData,
            &warp_installed
        ));
        let result = scan_ai_leftovers_in(&warp_installed, &Control::default());
        assert_eq!(listed(&result, CleanCategory::AiAppData), ["~/.grokbot"]);
    }

    #[test]
    fn warp_lite_counts_as_warp_by_name_or_bundle_id() {
        let (_fixture, roots) = build_home();
        let warp = roots
            .home
            .join("Library/Application Support/dev.warp.Warp-Stable");
        for (folder, bundle) in [
            ("ai-leftovers-apps-warplite", "WarpLite.app"),
            ("ai-leftovers-apps-warplite-renamed", "Terminal Lite.app"),
        ] {
            let apps = scratch(folder);
            fs::create_dir_all(apps.join(bundle).join("Contents")).unwrap();
            fs::write(
                apps.join(bundle).join("Contents/Info.plist"),
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleIdentifier</key><string>dev.warp-lite.WarpLite</string></dict></plist>\n",
            )
            .unwrap();
            let mut installed = roots.clone();
            installed.app_roots.push(apps);
            assert!(
                !is_safe_ai_leftover_path_in(&warp, CleanCategory::AiAppData, &installed),
                "{bundle}"
            );
            let result = scan_ai_leftovers_in(&installed, &Control::default());
            assert_eq!(
                listed(&result, CleanCategory::AiAppData),
                ["~/.grokbot"],
                "{bundle}"
            );
        }
    }

    #[test]
    fn old_codex_session_months_are_left_to_terminal_chats() {
        let (_fixture, roots) = build_home();
        let sessions = roots.home.join(".codex/sessions/2026");
        for month in ["01", "02", "03", "04", "01/05", "01/05/a.jsonl"] {
            let path = sessions.join(month);
            assert!(fs::symlink_metadata(&path).is_ok(), "{month}");
            for category in [CleanCategory::AiCache, CleanCategory::AiAppData] {
                assert!(
                    !is_safe_ai_leftover_path_in(&path, category, &roots),
                    "{month} as {category:?}"
                );
            }
        }
    }

    #[test]
    fn chat_store_roots_add_protection_but_never_cover_a_listed_entry() {
        for relative in [
            ".pi",
            ".pi/agent/sessions",
            ".qwen/projects/x/chats/a.jsonl",
            ".copilot/session-state",
            ".config/manicode/projects",
            ".local/share/kilo/kilo.db",
            ".zcode/cli/db/db.sqlite",
            ".kimi/sessions/a/b",
        ] {
            assert!(is_protected(Path::new(relative)), "{relative}");
        }
        for relative in [".pi-other", ".copilot/config.json", ".qwen/settings.json"] {
            assert!(!is_protected(Path::new(relative)), "{relative}");
        }
        let kept: Vec<PathBuf> = chat_store_roots_kept().collect();
        let dropped: Vec<String> = chat_store_roots()
            .map(str::to_lowercase)
            .filter(|root| !kept.contains(&PathBuf::from(root)))
            .collect();
        assert_eq!(
            dropped,
            ["library/application support/zed/threads/threads.db"]
        );
        let listed = CACHES
            .iter()
            .map(|cache| cache.relative)
            .chain(AI_APPS.iter().flat_map(|app| app.data.iter().copied()));
        for listed in listed {
            let relative = PathBuf::from(listed.to_lowercase());
            assert!(!is_protected(&relative), "{listed}");
        }
    }

    #[test]
    fn a_tampered_item_is_refused_at_move_time() {
        let (_fixture, roots) = build_home();
        let home = &roots.home;
        let item = |path: PathBuf, category, identity_of: &Path| CleanItem {
            id: path.to_string_lossy().into_owned(),
            category,
            name: path.file_name().unwrap().to_string_lossy().into_owned(),
            identity: item_identity(identity_of),
            path,
            bytes: 0,
            selected: true,
            complete: true,
            items: None,
            modified: None,
            note: None,
        };
        let uv = home.join(".cache/uv");
        let items = vec![
            item(
                home.join(".claude"),
                CleanCategory::AiCache,
                &home.join(".claude"),
            ),
            item(uv.clone(), CleanCategory::AiCache, &home.join(".npm/_npx")),
            item(
                home.join(".codex/sessions/2026/03"),
                CleanCategory::AiCache,
                &home.join(".codex/sessions/2026/03"),
            ),
            item(
                home.join(".cache/torch"),
                CleanCategory::AiCache,
                &home.join(".cache/torch"),
            ),
        ];
        let result = trash_items(&items, home);
        assert_eq!(result.moved, 0);
        assert_eq!(result.failures.len(), 4);
        assert_ne!(result, OperationResult::default());
        for item in &items {
            assert!(fs::symlink_metadata(&item.path).is_ok());
        }
    }

    fn cache(relative: &str) -> &'static AiCache {
        cache_for(Path::new(&relative.to_lowercase())).unwrap()
    }

    fn running(commands: &[&str]) -> Vec<String> {
        commands.iter().map(|command| command.to_string()).collect()
    }

    fn processes(commands: &[&str]) -> Vec<ProcessInfo> {
        commands
            .iter()
            .zip(100..)
            .map(|(command, pid)| ProcessInfo {
                pid,
                ppid: 1,
                uid: 501,
                command: command.to_string(),
            })
            .collect()
    }

    const HOME: &str = "/Users/me";

    fn in_use(relative: &str, commands: &[&str]) -> bool {
        let path = Path::new(HOME).join(relative);
        cache_in_use(cache(relative).owners, &path, Some(&processes(commands)))
    }

    #[test]
    fn a_cache_is_in_use_while_a_process_of_its_owner_runs() {
        let codex_daemon = "/Users/me/.codex/packages/app-server-daemon/releases/0.174.0/bin/codex app-server daemon";
        for relative in [".codex/.tmp", ".codex/tmp", ".codex/cache"] {
            assert!(in_use(relative, &[codex_daemon]), "{relative}");
            assert!(in_use(relative, &["node /opt/homebrew/bin/codex exec"]));
            assert!(in_use(
                relative,
                &["/Applications/Codex.app/Contents/MacOS/Codex"]
            ));
        }
        assert!(in_use(
            ".cache/uv",
            &["/Users/me/.local/bin/uv tool uvx mcp-for-blender==2.1.9"]
        ));
        assert!(in_use(".cache/uv", &["uvx ruff"]));
        assert!(in_use(".npm/_npx", &["npm exec context7-mcp"]));
        assert!(in_use("Library/Caches/claude-cli-nodejs", &["claude"]));
        assert!(in_use(
            "Library/Caches/claude-cli-nodejs",
            &["claude --settings {\"a\":1}"]
        ));
        assert!(in_use(
            "Library/Application Support/Claude/Cache",
            &["/Applications/Claude.app/Contents/MacOS/Claude"]
        ));
        assert!(in_use(
            "Library/Application Support/Claude/Cache",
            &["/Applications/Claude.app/Contents/Frameworks/Claude Helper (Renderer).app/Contents/MacOS/Claude Helper (Renderer) --type=renderer"]
        ));
        assert!(in_use(
            ".cache/whisper",
            &["/usr/bin/python3 /Users/me/.local/bin/whisper talk.mp3"]
        ));
        assert!(in_use(
            ".firecrawl",
            &["node /opt/homebrew/bin/firecrawl scrape https://example.com"]
        ));
        assert!(
            !in_use("Library/Application Support/Claude/Cache", &["claude"]),
            "the command-line tool does not use the desktop app's cache"
        );
    }

    #[test]
    fn a_tool_counts_as_running_however_its_interpreter_was_started() {
        let framework_python = "/opt/homebrew/Cellar/python@3.14/3.14.2/Frameworks/Python.framework/Versions/3.14/Resources/Python.app/Contents/MacOS/Python";
        for command in [
            format!("{framework_python} /Users/me/.local/bin/whisper talk.mp3"),
            "python3 -m whisper talk.mp3".to_string(),
            "/usr/bin/python3 -W ignore -m whisper talk.mp3".to_string(),
        ] {
            assert!(in_use(".cache/whisper", &[&command]), "{command}");
        }
        for command in [
            "node --max-old-space-size=8192 /opt/homebrew/bin/codex exec",
            "node --no-warnings --require ./hook.js /opt/homebrew/bin/codex exec",
        ] {
            assert!(in_use(".codex/cache", &[command]), "{command}");
        }
        for (relative, command) in [
            (".cache/uv", "python3 -m uvicorn app:main"),
            (".cache/whisper", "python3 notes.py -m whisper"),
            (".codex/cache", "node server.js codex"),
            (
                ".codex/cache",
                "python3 -m http.server --directory /Users/me/codex",
            ),
        ] {
            assert!(!in_use(relative, &[command]), "{command}");
        }
    }

    #[test]
    fn an_app_in_a_folder_with_a_space_in_its_name_counts_as_running() {
        let cache = "Library/Application Support/Claude/Cache";
        for command in [
            "/Applications/AI Tools/Claude.app/Contents/MacOS/Claude",
            "/Volumes/My Disk/Claude.app/Contents/Frameworks/Claude Helper (Renderer).app/Contents/MacOS/Claude Helper (Renderer) --type=renderer",
        ] {
            assert!(in_use(cache, &[command]), "{command}");
        }
        let names_the_app =
            "/usr/bin/codesign --verify /Applications/Claude.app/Contents/MacOS/Claude";
        assert!(!in_use(cache, &[names_the_app]));
    }

    #[test]
    fn a_tool_counts_as_running_when_an_option_names_a_program_inside_an_app() {
        for (relative, command) in [
            (
                ".codex/cache",
                "/opt/homebrew/bin/codex -c mcp_servers.x.command=/Applications/Foo.app/Contents/MacOS/Foo",
            ),
            (
                ".cache/uv",
                "/opt/homebrew/bin/uv run --python=/opt/homebrew/Python.app/Contents/MacOS/Python server.py",
            ),
            (
                "Library/Caches/claude-cli-nodejs",
                r#"/Users/me/.local/bin/claude --mcp-config {"b":{"command":"/Applications/Blender.app/Contents/MacOS/Blender"}}"#,
            ),
        ] {
            assert!(in_use(relative, &[command]), "{command}");
        }
    }

    #[test]
    fn a_cache_is_in_use_while_a_process_names_a_path_inside_it() {
        assert!(in_use(
            ".npm/_npx",
            &["/opt/homebrew/Cellar/node/26.13.0_2/bin/node /Users/me/.npm/_npx/4c14ca9d614c46a6/node_modules/chrome-devtools-mcp/build/src/main.js --parent-pid=1"]
        ));
        assert!(in_use(
            ".cache/uv",
            &["/Users/me/.cache/uv/archive-v0/qqlX/bin/python /Users/me/.cache/uv/archive-v0/qqlX/bin/mcp-for-blender"]
        ));
        assert!(in_use(
            ".cache/torch",
            &["/usr/bin/python3 /Users/ME/.CACHE/TORCH/hub/run.py"]
        ));
        assert!(in_use(
            ".firecrawl",
            &["/usr/bin/tail -f /Users/me/.firecrawl"]
        ));
        assert!(in_use(
            ".codex/tmp",
            &["/bin/zsh /Users/me/.codex/tmp/arg0/run.sh"]
        ));
    }

    #[test]
    fn a_cache_is_free_when_nothing_running_uses_it() {
        let unrelated = [
            "/sbin/launchd",
            "/usr/bin/vim /tmp/codex",
            "/bin/zsh -c uv-like",
            "node /Users/me/.npm/_npx-old/x.js",
            "/usr/bin/python3 /Users/me/.cache/uvx/run.py",
            "/usr/bin/python3 /Users/me/.cache/torch-notes.txt",
            "/Applications/Claude.app/Contents/MacOS/Claude",
        ];
        for cache in &CACHES {
            let expected = cache.relative == "Library/Application Support/Claude/Cache";
            assert_eq!(
                in_use(cache.relative, &unrelated),
                expected,
                "{}",
                cache.relative
            );
            assert!(!in_use(cache.relative, &[]), "{}", cache.relative);
        }
    }

    #[test]
    fn an_unreadable_process_list_puts_every_cache_in_use() {
        let (_fixture, mut roots) = build_home();
        roots.processes = Arc::new(|| None);
        let result = scan_ai_leftovers_in(&roots, &Control::default());
        assert!(listed(&result, CleanCategory::AiCache).is_empty());
        assert_eq!(listed(&result, CleanCategory::AiCacheInUse).len(), 7);
        assert_eq!(listed(&result, CleanCategory::AiAppData).len(), 2);
        for item in result
            .items
            .iter()
            .filter(|item| item.category == CleanCategory::AiCacheInUse)
        {
            assert!(!item.category.can_move() && !item.selected, "{}", item.name);
            assert!(item.bytes > 0, "{} keeps its size", item.name);
            for category in [CleanCategory::AiCache, CleanCategory::AiCacheInUse] {
                assert!(
                    !is_safe_ai_leftover_path_in(&item.path, category, &roots),
                    "{} as {category:?}",
                    item.name
                );
            }
        }
    }

    #[test]
    fn the_scan_lists_an_in_use_cache_and_the_move_guard_checks_again() {
        let (_fixture, mut roots) = build_home();
        let home = roots.home.to_string_lossy().into_owned();
        let npx = format!("node {home}/.npm/_npx/1234/node_modules/.bin/context7-mcp");
        roots.processes = Arc::new(move || Some(processes(&[&npx, "codex"])));
        let result = scan_ai_leftovers_in(&roots, &Control::default());
        assert_eq!(
            listed(&result, CleanCategory::AiCacheInUse),
            ["~/.codex/cache", "~/.codex/tmp", "~/.npm/_npx"]
        );
        assert_eq!(
            listed(&result, CleanCategory::AiCache),
            [
                "~/.cache/uv",
                "~/.firecrawl",
                "~/Library/Application Support/Claude/Cache",
                "~/Library/Caches/claude-cli-nodejs",
            ]
        );

        let uv = roots.home.join(".cache/uv");
        assert!(is_safe_ai_leftover_path_in(
            &uv,
            CleanCategory::AiCache,
            &roots
        ));
        let mut started = roots.clone();
        started.processes = Arc::new(|| Some(processes(&["/opt/homebrew/bin/uv run x.py"])));
        assert!(
            !is_safe_ai_leftover_path_in(&uv, CleanCategory::AiCache, &started),
            "uv started after the scan"
        );
        let mut unreadable = roots.clone();
        unreadable.processes = Arc::new(|| None);
        assert!(!is_safe_ai_leftover_path_in(
            &uv,
            CleanCategory::AiCache,
            &unreadable
        ));
    }

    struct FakePrune {
        found: Result<PathBuf, String>,
        output: CommandOutput,
        runs: Mutex<Vec<PruneCommand>>,
    }

    impl FakePrune {
        fn new(found: Result<PathBuf, String>, output: CommandOutput) -> Self {
            Self {
                found,
                output,
                runs: Mutex::new(Vec::new()),
            }
        }
    }

    impl PruneRunner for FakePrune {
        fn find(&self, tool: &str, candidates: &[PathBuf]) -> Result<PathBuf, String> {
            assert_eq!(tool, "uv");
            assert_eq!(candidates.len(), 4);
            self.found.clone()
        }

        fn run(&self, command: &PruneCommand) -> CommandOutput {
            self.runs.lock().unwrap().push(command.clone());
            self.output.clone()
        }
    }

    #[test]
    fn prune_is_offered_only_for_a_cache_whose_tool_has_a_prune_command() {
        let (_fixture, roots) = build_home();
        let home = &roots.home;
        let uv = PathBuf::from("/opt/homebrew/bin/uv");
        let runner = FakePrune::new(Ok(uv.clone()), CommandOutput::default());
        let cache = home.join(".cache/uv");
        let command = prune_command(&cache, home, &runner).unwrap().unwrap();
        assert_eq!(command.program, uv);
        assert_eq!(
            command.args,
            [
                "cache",
                "prune",
                "--cache-dir",
                &*cache.to_string_lossy(),
                "--no-config"
            ]
        );
        assert_eq!(
            command.command_line(),
            format!(
                "/opt/homebrew/bin/uv cache prune --cache-dir {} --no-config",
                cache.display()
            )
        );
        assert!(command.warning().contains("do not go to the Trash"));
        for other in [
            ".npm/_npx",
            ".codex/tmp",
            ".codex/cache",
            ".firecrawl",
            "Library/Caches/claude-cli-nodejs",
            "Library/Application Support/Claude/Cache",
            ".cache/torch",
            ".cache/whisper",
            ".cache",
            ".claude",
        ] {
            assert!(
                prune_command(&home.join(other), home, &runner).is_none(),
                "{other}"
            );
        }
        assert_eq!(
            CACHES.iter().filter(|cache| cache.prune.is_some()).count(),
            1
        );
        let missing = FakePrune::new(
            Err("uv was not found.".to_string()),
            CommandOutput::default(),
        );
        assert_eq!(
            prune_command(&cache, home, &missing),
            Some(Err("uv was not found.".to_string()))
        );
        assert!(runner.runs.lock().unwrap().is_empty());
    }

    #[test]
    fn only_a_uv_owned_by_this_user_or_root_is_trusted() {
        let folder = crate::test_support::unique_scratch("ai-prune-tools");
        let uv = folder.join("uv");
        fs::write(&uv, "#!/bin/sh\n").unwrap();
        let link = folder.join("uv-link");
        std::os::unix::fs::symlink(&uv, &link).unwrap();
        // SAFETY: getuid has no preconditions and cannot fail.
        let me = unsafe { libc::getuid() };
        let mine = SystemPrune { uid: me };
        let someone_else = SystemPrune { uid: me + 1 };
        let missing = folder.join("absent/uv");
        assert_eq!(
            mine.find("uv", &[missing.clone(), uv.clone()]),
            Ok(uv.clone())
        );
        assert_eq!(
            mine.find("uv", std::slice::from_ref(&link)),
            Ok(link.clone())
        );
        let refused = someone_else.find("uv", &[link]).unwrap_err();
        assert!(refused.contains("owned by another user"), "{refused}");
        assert!(
            refused.contains(&*uv.to_string_lossy()),
            "symlink resolved: {refused}"
        );
        let absent = mine.find("uv", &[missing]).unwrap_err();
        assert!(absent.starts_with("uv was not found."), "{absent}");
        assert!(
            mine.find("uv", std::slice::from_ref(&folder)).is_err(),
            "a folder is not a tool"
        );
    }

    #[test]
    fn the_prune_process_has_a_cleared_environment_and_separate_arguments() {
        let command = PruneCommand {
            tool: "uv",
            program: PathBuf::from("/opt/homebrew/bin/uv"),
            args: running(&[
                "cache",
                "prune",
                "--cache-dir",
                "/Users/me/.cache/uv; rm -rf ~",
                "--no-config",
            ]),
            cache: PathBuf::from("/Users/me/.cache/uv"),
            env: UV_PRUNE.env,
        };
        let process = prune_process(&command);
        assert!(format!("{process:?}").starts_with("env -i "), "{process:?}");
        assert_eq!(process.get_program(), "/opt/homebrew/bin/uv");
        let args: Vec<String> = process
            .get_args()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect();
        assert_eq!(args, command.args);
        let envs: Vec<(String, String)> = process
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.unwrap_or_default().to_string_lossy().into_owned(),
                )
            })
            .collect();
        let allowed = [
            "HOME",
            "USER",
            "LANG",
            "LC_ALL",
            "TMPDIR",
            "PATH",
            "UV_LOCK_TIMEOUT",
        ];
        assert!(
            envs.iter().all(|(key, _)| allowed.contains(&key.as_str())),
            "{envs:?}"
        );
        assert!(envs.contains(&("PATH".to_string(), PRUNE_PATH.to_string())));
        assert!(envs.contains(&("UV_LOCK_TIMEOUT".to_string(), "30".to_string())));
    }

    #[test]
    fn run_prune_checks_again_runs_once_and_reports_clean_tool_text() {
        let (_fixture, roots) = build_home();
        let home = &roots.home;
        let cache = home.join(".cache/uv");
        let output = CommandOutput {
            success: true,
            code: Some(0),
            stdout: String::new(),
            stderr: "Pruning cache at: x\n\u{1b}[1mRemoved 12 files (3.0MiB)\u{7}\n\n".to_string(),
        };
        let runner = FakePrune::new(Ok(PathBuf::from("/opt/homebrew/bin/uv")), output);
        let reviewed = prune_command(&cache, home, &runner).unwrap().unwrap();
        let report = run_prune(&reviewed, home, &runner);
        assert!(report.success);
        assert_eq!(report.text, "[1mRemoved 12 files (3.0MiB)");
        assert_eq!(report.command, reviewed.command_line());
        assert_eq!(
            *runner.runs.lock().unwrap(),
            std::slice::from_ref(&reviewed)
        );

        let failing = FakePrune::new(
            Ok(PathBuf::from("/opt/homebrew/bin/uv")),
            CommandOutput {
                success: false,
                code: Some(2),
                stdout: String::new(),
                stderr: format!("error: {}\n", "x".repeat(400)),
            },
        );
        let report = run_prune(&reviewed, home, &failing);
        assert!(!report.success);
        assert_eq!(report.text.chars().count(), TOOL_TEXT_CHARS + 1);
        assert!(report.text.starts_with("error: xxx") && report.text.ends_with('…'));

        let moved = FakePrune::new(
            Ok(PathBuf::from("/Users/me/.local/bin/uv")),
            CommandOutput::default(),
        );
        let report = run_prune(&reviewed, home, &moved);
        assert!(
            !report.success && report.text.starts_with("The command changed"),
            "{report:?}"
        );
        assert!(moved.runs.lock().unwrap().is_empty());

        let gone = FakePrune::new(
            Err("uv was not found.".to_string()),
            CommandOutput::default(),
        );
        assert_eq!(run_prune(&reviewed, home, &gone).text, "uv was not found.");
        assert!(gone.runs.lock().unwrap().is_empty());
    }

    #[test]
    fn run_prune_marks_a_lock_timeout_and_only_a_lock_timeout() {
        let (_fixture, roots) = build_home();
        let home = &roots.home;
        let cache = home.join(".cache/uv");
        let failing = |stderr: &str| {
            FakePrune::new(
                Ok(PathBuf::from("/opt/homebrew/bin/uv")),
                CommandOutput {
                    success: false,
                    code: Some(2),
                    stdout: String::new(),
                    stderr: stderr.to_string(),
                },
            )
        };
        let locked = failing("Cache is currently in-use, waiting for other uv processes to finish (use `--force` to override)\nerror: Timeout (30s) when waiting for lock on `/Users/me/.cache/uv` at `~/.cache/uv/.lock`, is another uv process running? You can set `UV_LOCK_TIMEOUT` to increase the timeout.\n");
        let reviewed = prune_command(&cache, home, &locked).unwrap().unwrap();
        let report = run_prune(&reviewed, home, &locked);
        assert!(!report.success && report.lock_timeout, "{report:?}");
        assert!(report.text.starts_with("error: Timeout (30s)"));
        assert!(reviewed
            .env
            .contains(&("UV_LOCK_TIMEOUT", UV_LOCK_WAIT_SECONDS.to_string().as_str())));

        let other = failing("error: failed to remove directory\n");
        let report = run_prune(&reviewed, home, &other);
        assert!(!report.success && !report.lock_timeout, "{report:?}");
    }

    #[test]
    fn uv_lock_holders_names_uvx_tools_uv_run_and_other_uv_commands() {
        let list = |commands: &[&str]| commands.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        assert_eq!(
            uv_lock_holders(&list(&["/bin/zsh", "node /opt/homebrew/bin/codex"])),
            None
        );
        assert_eq!(
            uv_lock_holders(&list(&[
                "/Users/me/.local/bin/uv tool uvx mcp-for-blender==2.1.9",
                "uvx serena start-mcp-server",
                "/opt/homebrew/bin/uv tool run ruff",
                "/usr/bin/python3 -m uvicorn app:main",
                "/Users/me/.venv/bin/python /Users/me/uv/x.py",
            ])),
            Some("uvx is running 3 tools".to_string())
        );
        assert_eq!(
            uv_lock_holders(&list(&[
                "uvx pyright-langserver",
                "/Users/me/.local/bin/uv run --no-project python server.py",
                "uv pip install x",
                "uv sync",
            ])),
            Some(
                "uvx is running 1 tool, uv run is running 1 program, and 2 other uv commands are running"
                    .to_string()
            )
        );
        assert_eq!(
            uv_lock_holders(&list(&["uv pip install x"])),
            Some("1 other uv command is running".to_string())
        );
    }

    #[test]
    #[ignore]
    fn live_ai_leftovers_scan_prints_and_moves_nothing() {
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let started = std::time::Instant::now();
        let result = scan_ai_leftovers(&home, &Control::default());
        for item in &result.items {
            println!(
                "{:?}\t{}\t{}\t{}",
                item.category,
                item.bytes,
                item.path.display(),
                item.note.as_deref().unwrap_or_default()
            );
        }
        println!(
            "{} items, {} errors, {:?}",
            result.items.len(),
            result.errors.len(),
            started.elapsed()
        );
        for error in &result.errors {
            println!("error\t{error}");
        }
        for protected in [".claude", ".vault", ".config/agents"] {
            let protected = home.join(protected);
            assert!(result.items.iter().all(
                |item| !item.path.starts_with(&protected) && !protected.starts_with(&item.path)
            ));
        }
    }

    fn holder(pid: i32, uid: u32, command: &str) -> CacheHolder {
        CacheHolder {
            pid,
            uid,
            short: short_command(command),
            command: command.to_string(),
        }
    }

    fn process(pid: i32, ppid: i32, uid: u32, command: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            ppid,
            uid,
            command: command.to_string(),
        }
    }

    const ME: Identity = Identity {
        uid: 501,
        pid: 900,
        ppid: 800,
    };

    const MCP: &str = "/Users/me/.local/bin/uv tool uvx mcp-for-blender==2.1.9";

    fn now() -> Vec<ProcessInfo> {
        vec![
            process(1, 0, 501, "/sbin/launchd"),
            process(
                700,
                1,
                501,
                "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
            ),
            process(800, 700, 501, "-zsh"),
            process(
                900,
                800,
                501,
                "/Applications/Dasypus.app/Contents/MacOS/Dasypus",
            ),
            process(4812, 1, 501, MCP),
            process(4813, 1, 0, "uvx root-tool"),
        ]
    }

    fn check(target: &CacheHolder, matched: &[CacheHolder]) -> Result<(), SignalRefusal> {
        check_signal(target, matched, Some(&now()), ME)
    }

    #[test]
    fn the_signal_guard_accepts_a_listed_unchanged_process_of_this_user() {
        let target = holder(4812, 501, MCP);
        assert_eq!(
            check(&target, &[holder(77, 501, "uvx x"), target.clone()]),
            Ok(())
        );
    }

    #[test]
    fn the_signal_guard_refuses_a_process_the_latest_scan_did_not_list() {
        let target = holder(4812, 501, MCP);
        assert_eq!(check(&target, &[]), Err(SignalRefusal::NotListed));
        assert_eq!(
            check(&target, &[holder(4812, 501, "uvx other")]),
            Err(SignalRefusal::NotListed)
        );
    }

    #[test]
    fn the_signal_guard_refuses_a_pid_that_ended_or_now_runs_another_command() {
        let reused = holder(4812, 501, "/Users/me/.local/bin/uv tool uvx serena");
        assert_eq!(
            check(&reused, std::slice::from_ref(&reused)),
            Err(SignalRefusal::GoneOrChanged)
        );
        let gone = holder(5000, 501, MCP);
        assert_eq!(
            check(&gone, std::slice::from_ref(&gone)),
            Err(SignalRefusal::GoneOrChanged)
        );
    }

    #[test]
    fn the_signal_guard_refuses_another_users_process() {
        let target = holder(4813, 0, "uvx root-tool");
        assert_eq!(
            check(&target, std::slice::from_ref(&target)),
            Err(SignalRefusal::OtherUser)
        );
        let claims_mine = holder(4813, 501, "uvx root-tool");
        assert_eq!(
            check(&claims_mine, std::slice::from_ref(&claims_mine)),
            Err(SignalRefusal::OtherUser),
            "the uid read now decides"
        );
    }

    #[test]
    fn the_signal_guard_refuses_launchd_and_lower_pids() {
        for target in [
            holder(1, 501, "/sbin/launchd"),
            holder(0, 501, "kernel_task"),
            holder(-4812, 501, MCP),
        ] {
            let mut listed = now();
            listed.push(process(target.pid, 1, 501, &target.command));
            assert_eq!(
                check_signal(&target, std::slice::from_ref(&target), Some(&listed), ME),
                Err(SignalRefusal::Protected),
                "{}",
                target.pid
            );
        }
    }

    #[test]
    fn the_signal_guard_refuses_dasypus_itself() {
        let target = holder(900, 501, "/Applications/Dasypus.app/Contents/MacOS/Dasypus");
        assert_eq!(
            check(&target, std::slice::from_ref(&target)),
            Err(SignalRefusal::Protected)
        );
    }

    #[test]
    fn the_signal_guard_refuses_every_process_that_started_dasypus() {
        let parent = holder(800, 501, "-zsh");
        assert_eq!(
            check(&parent, std::slice::from_ref(&parent)),
            Err(SignalRefusal::Protected)
        );
        let grandparent = holder(
            700,
            501,
            "/System/Applications/Utilities/Terminal.app/Contents/MacOS/Terminal",
        );
        assert_eq!(
            check(&grandparent, std::slice::from_ref(&grandparent)),
            Err(SignalRefusal::Protected)
        );
        let looped = vec![
            process(800, 4812, 501, "-zsh"),
            process(4812, 800, 501, MCP),
        ];
        let target = holder(4812, 501, MCP);
        assert_eq!(
            check_signal(&target, std::slice::from_ref(&target), Some(&looped), ME),
            Err(SignalRefusal::Protected)
        );
    }

    #[test]
    fn the_signal_guard_sends_nothing_when_the_process_list_cannot_be_read() {
        let target = holder(4812, 501, MCP);
        assert_eq!(
            check_signal(&target, std::slice::from_ref(&target), None, ME),
            Err(SignalRefusal::ListUnreadable)
        );
    }

    #[test]
    fn cache_holders_name_each_process_with_a_short_clean_command() {
        let home = Path::new(HOME);
        let list = vec![
            process(4812, 1, 501, MCP),
            process(4900, 1, 501, "/bin/zsh"),
            process(
                4901,
                1,
                501,
                "/usr/bin/python3 /Users/me/.cache/torch/hub/run.py --model \u{202E}large\u{7} extra args",
            ),
            process(4902, 1, 501, &format!("uvx {}", "x".repeat(200))),
        ];
        let holders = ai_cache_holders(home, &list);
        let paths: Vec<&Path> = holders.iter().map(|(path, _)| path.as_path()).collect();
        assert_eq!(paths, [home.join(".cache/uv"), home.join(".cache/torch")]);
        let uv = &holders[0].1;
        assert_eq!(uv.len(), 2);
        assert_eq!(uv[0].pid, 4812);
        assert_eq!(uv[0].short, "uv tool uvx mcp-for-blender==2.1.9");
        assert_eq!(uv[0].command, MCP);
        assert_eq!(uv[1].short.chars().count(), SHORT_CHARS);
        assert!(uv[1].short.ends_with('…'));
        let torch = &holders[1].1[0];
        assert_eq!(torch.short, "python3 run.py --model large");
        assert_eq!(
            torch.shown_command(),
            "/usr/bin/python3 /Users/me/.cache/torch/hub/run.py --model large extra args"
        );
        assert!(torch.command.contains('\u{202E}'), "kept as ps printed it");
    }

    struct TestChild {
        pid: i32,
        child: Arc<Mutex<std::process::Child>>,
        status: Arc<Mutex<Option<std::process::ExitStatus>>>,
        stop: Arc<std::sync::atomic::AtomicBool>,
    }

    impl TestChild {
        fn spawn(mut command: Command) -> Self {
            let child = command.spawn().expect("spawn test child");
            let pid = child.id() as i32;
            let child = Arc::new(Mutex::new(child));
            let status = Arc::new(Mutex::new(None));
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let (reaped, record, halt) =
                (Arc::clone(&child), Arc::clone(&status), Arc::clone(&stop));
            std::thread::spawn(move || {
                while !halt.load(std::sync::atomic::Ordering::SeqCst) {
                    if let Ok(Some(exit)) = reaped.lock().unwrap().try_wait() {
                        *record.lock().unwrap() = Some(exit);
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            Self {
                pid,
                child,
                status,
                stop,
            }
        }

        fn exit_signal(&self) -> Option<i32> {
            use std::os::unix::process::ExitStatusExt;
            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Some(exit) = *self.status.lock().unwrap() {
                    return exit.signal();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        }
    }

    impl Drop for TestChild {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
            let mut child = self
                .child
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    fn holders_of(home: &Path, children: &[&TestChild]) -> Vec<CacheHolder> {
        let pids: Vec<i32> = children.iter().map(|child| child.pid).collect();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let list = running_processes().expect("ps runs");
            let holders: Vec<CacheHolder> = ai_cache_holders(home, &list)
                .into_iter()
                .filter(|(path, _)| *path == home.join(".cache/torch"))
                .flat_map(|(_, holders)| holders)
                .filter(|holder| pids.contains(&holder.pid))
                .collect();
            if holders.len() == pids.len() || Instant::now() >= deadline {
                assert_eq!(holders.len(), pids.len(), "{holders:?}");
                return holders;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn torch_home(name: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!(
            "dasypus-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(home.join(".cache/torch")).unwrap();
        home
    }

    fn quit(home: &Path, holders: Vec<CacheHolder>, signal: QuitSignal) -> Vec<QuitOutcome> {
        let request = QuitRequest {
            cache: home.join(".cache/torch"),
            chosen: holders.clone(),
            matched: holders,
            signal,
        };
        quit_processes(&request, &SystemProcesses, QUIT_WAIT)
    }

    #[test]
    fn quitting_real_child_processes_sends_sigterm_and_waits_for_them_to_end() {
        use std::os::unix::process::CommandExt;
        let home = torch_home("quit-real-term");
        let marker = home.join(".cache/torch/holder");
        let children: Vec<TestChild> = (0..2)
            .map(|_| {
                let mut command = Command::new("/bin/sleep");
                command.arg0(&marker).arg("600");
                TestChild::spawn(command)
            })
            .collect();
        let holders = holders_of(&home, &children.iter().collect::<Vec<_>>());
        assert!(
            holders.iter().all(|holder| holder.short == "holder 600"),
            "{holders:?}"
        );
        let outcomes = quit(&home, holders, QuitSignal::Term);
        assert_eq!(outcomes.len(), 2);
        for outcome in &outcomes {
            assert_eq!(outcome.result, QuitResult::Quit, "{outcome:?}");
            assert_eq!(outcome.signal, QuitSignal::Term);
        }
        for child in &children {
            assert_eq!(
                child.exit_signal(),
                Some(libc::SIGTERM),
                "pid {}",
                child.pid
            );
        }
    }

    #[test]
    fn a_real_child_that_ignores_sigterm_is_reported_running_and_force_quit_ends_it() {
        use std::io::{BufRead, BufReader};
        let home = torch_home("quit-real-kill");
        let marker = home.join(".cache/torch/holder");
        let mut command = Command::new("/bin/sh");
        command
            .args(["-c", "trap '' TERM; echo ready; read line"])
            .arg(&marker)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let child = TestChild::spawn(command);
        let stdout = child.child.lock().unwrap().stdout.take().unwrap();
        let mut ready = String::new();
        BufReader::new(stdout).read_line(&mut ready).unwrap();
        assert_eq!(ready.trim(), "ready");

        let holders = holders_of(&home, &[&child]);
        let started = Instant::now();
        let outcomes = quit(&home, holders, QuitSignal::Term);
        assert_eq!(outcomes[0].result, QuitResult::StillRunning);
        assert!(started.elapsed() >= QUIT_WAIT, "it waited the full time");
        assert!(child.status.lock().unwrap().is_none(), "still running");

        let holders = holders_of(&home, &[&child]);
        let outcomes = quit(&home, holders, QuitSignal::Kill);
        assert_eq!(outcomes[0].result, QuitResult::Quit, "{outcomes:?}");
        assert_eq!(outcomes[0].signal, QuitSignal::Kill);
        assert_eq!(child.exit_signal(), Some(libc::SIGKILL));
    }
}
