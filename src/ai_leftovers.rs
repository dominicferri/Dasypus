//! AI leftovers: caches and temporary files of AI tools, and data of AI
//! apps that are not installed.

use crate::installed_apps::{app_roots, installed_owners, running_bundle, Owners};
use crate::model::{CleanCategory, CleanItem};
use crate::scanner::{
    finish_items, home_relative_lowercase, is_plain_absolute_path, sort_largest_first, Control,
    Found, ScanResult,
};
use crate::terminal_chats::chat_store_roots;
use std::fs;
use std::path::{Path, PathBuf};

/// Where the scan looks. Production values come from `for_home`; tests pass
/// fixture folders.
#[derive(Clone, Debug)]
pub struct AiRoots {
    /// Home folder that the known cache and app data paths are relative to.
    pub home: PathBuf,
    /// Where installed apps are looked for.
    pub app_roots: Vec<PathBuf>,
    /// Bundles that count as installed wherever they are.
    pub extra_bundles: Vec<PathBuf>,
}

impl AiRoots {
    /// Returns the production roots for `home`, with the same app folders as `LeftoverRoots::for_home`.
    pub fn for_home(home: &Path) -> Self {
        Self {
            home: home.to_path_buf(),
            app_roots: app_roots(home),
            extra_bundles: running_bundle().into_iter().collect(),
        }
    }
}

const CACHES: [(&str, &str); 10] = [
    (
        ".cache/uv",
        "Package cache for uv. Packages download again when needed.",
    ),
    (
        ".npm/_npx",
        "npx cache. Tools started with npx, including MCP servers, start slowly the first time.",
    ),
    (
        ".codex/.tmp",
        "Temporary files Codex left behind. Codex makes new ones when it needs them.",
    ),
    (
        ".codex/tmp",
        "Temporary files Codex left behind. Codex makes new ones when it needs them.",
    ),
    (
        ".codex/cache",
        "Codex cache. Codex fills it again as it runs.",
    ),
    (
        ".cache/whisper",
        "Downloaded Whisper speech models. Whisper downloads them again the next time it runs.",
    ),
    (
        ".cache/torch",
        "PyTorch download cache. PyTorch downloads the files again when it needs them.",
    ),
    (
        "Library/Caches/claude-cli-nodejs",
        "Cache and logs of the Claude command-line tool. It makes them again as it runs.",
    ),
    (
        "Library/Application Support/Claude/Cache",
        "Cache of the Claude desktop app. The app makes it again when it needs it.",
    ),
    (
        ".firecrawl",
        "Saved copies of web pages from Firecrawl. Scraping the pages again makes new copies.",
    ),
];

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
        .map(|(listed, _)| *listed)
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
    (!is_protected(&relative) && fs::symlink_metadata(path.join("models")).is_err())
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

/// Lists the known AI caches and data of AI apps that are not installed,
/// largest first. Nothing is selected. Saved conversations are listed in
/// the Terminal chats section instead.
pub fn scan_ai_leftovers_in(roots: &AiRoots, control: &Control) -> ScanResult<CleanItem> {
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

    for (relative, reason) in CACHES {
        let path = home.join(relative);
        if listable(&path, home).is_some() {
            add(path, CleanCategory::AiCache, reason.to_string());
        }
    }

    let owners = installed_owners(&roots.app_roots, &roots.extra_bundles, control);
    for app in AI_APPS
        .iter()
        .filter(|app| !is_installed(app, &owners, roots))
    {
        for data in app.data {
            let path = home.join(data);
            if listable(&path, home).is_some() {
                let note = format!(
                    "{} is not installed on this Mac. Nothing makes this again; installing {} again starts it fresh.",
                    app.name, app.name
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
pub fn is_safe_ai_leftover_path_in(path: &Path, category: CleanCategory, roots: &AiRoots) -> bool {
    let Some(relative) = listable(path, &roots.home) else {
        return false;
    };
    match category {
        CleanCategory::AiCache => CACHES.iter().any(|(listed, _)| same(listed, &relative)),
        CleanCategory::AiAppData => {
            missing_app_for(&relative, roots, &Control::default()).is_some()
        }
        _ => false,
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
            .map(|(listed, _)| *listed)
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
}
