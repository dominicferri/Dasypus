//! Homebrew: what `brew cleanup` would remove, taps nothing comes from,
//! cask records whose app is gone, and large formulae nothing depends on.
//! Removal runs `brew` itself; nothing goes to the Trash.

use crate::layout::app_folders;
use crate::scanner::{measure_all, Control, ScanResult};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};

/// Where `brew` is looked for, in order.
const BREW_PATHS: [&str; 2] = ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"];

// ADR-0005: Homebrew uninstall
const BREW_ENV: [(&str, &str); 4] = [
    ("HOMEBREW_NO_AUTO_UPDATE", "1"),
    ("HOMEBREW_NO_ANALYTICS", "1"),
    ("HOMEBREW_NO_INSTALL_CLEANUP", "1"),
    ("HOMEBREW_NO_AUTOREMOVE", "1"),
];

pub(crate) const PASSED_ENV: [&str; 5] = ["HOME", "USER", "LANG", "LC_ALL", "TMPDIR"];

const BREW_PATH_ARM: &str = "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/bin:/bin:/usr/sbin:/sbin";

const BREW_PATH_INTEL: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

const CASKROOMS: [&str; 2] = ["/opt/homebrew/Caskroom", "/usr/local/Caskroom"];

const FALSY_VALUES: [&str; 5] = ["false", "no", "off", "nil", "0"];

const LARGE_FORMULA_BYTES: u64 = 200_000_000;

// ADR-0005: Homebrew uninstall
const PROTECTED: [&str; 30] = [
    "gnupg",
    "pinentry",
    "pinentry-mac",
    "gpgme",
    "git",
    "gh",
    "gitleaks",
    "git-lfs",
    "git-delta",
    "git-filter-repo",
    "openssl@3",
    "python@*",
    "sqlite",
    "icu4c@*",
    "node",
    "ripgrep",
    "ffmpeg",
    "poppler",
    "pandoc",
    "libreoffice",
    "tailscale*",
    "protonvpn",
    "wireguard-tools",
    "autossh",
    "mosh",
    "sshpass",
    "rsync",
    "openssh",
    "homebrew/core",
    "homebrew/cask",
];

const LIST_REASON: &str =
    "On the protected list: signing, access tools and shared runtimes stay installed.";
const INCOMPLETE_REASON: &str =
    "Some installed items could not be read, so Dasypus cannot tell what depends on this.";
const OUTPUT_LINES: usize = 12;
const OUTPUT_LINE_CHARS: usize = 300;

/// What a row removes, in the order removals run.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Kind {
    /// An installed formula, removed with `brew uninstall --formula`.
    Formula,
    /// An installed cask, removed with `brew uninstall --cask`.
    Cask,
    /// A tap, removed with `brew untap`.
    Tap,
    /// Old versions and downloads, removed with `brew cleanup`.
    Cleanup,
}

impl Kind {
    /// Returns the kind's name as shown on the Homebrew page.
    pub fn label(self) -> &'static str {
        match self {
            Kind::Formula => "Formula",
            Kind::Cask => "Cask",
            Kind::Tap => "Tap",
            Kind::Cleanup => "Cleanup",
        }
    }
}

/// The groups of the Homebrew page, in page order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Group {
    /// What `brew cleanup` would remove.
    Cleanup,
    /// Taps no installed formula or cask comes from, and that add no brew commands.
    UnusedTaps,
    /// Casks whose recorded app is missing.
    CasksWithoutApp,
    /// Formulae at least `HomebrewRoots::large_bytes` in size that nothing depends on.
    LargeFormulae,
    /// Installed items on the protected list, shown but never ticked.
    Protected,
}

impl Group {
    /// Every group, in page order.
    pub const ALL: [Group; 5] = [
        Group::Cleanup,
        Group::UnusedTaps,
        Group::CasksWithoutApp,
        Group::LargeFormulae,
        Group::Protected,
    ];

    /// Returns the heading shown above the group on the Homebrew page.
    pub fn title(self) -> &'static str {
        match self {
            Group::Cleanup => "Cleanup",
            Group::UnusedTaps => "Unused taps",
            Group::CasksWithoutApp => "Casks with no app",
            Group::LargeFormulae => "Large formulae nothing depends on",
            Group::Protected => "Protected",
        }
    }
}

/// One row of the Homebrew page. `protected` holds the reason a row can
/// never be ticked. `tap` is the tap a formula or cask came from at scan
/// time; an uninstall is refused when it comes from another tap by then.
#[derive(Clone, Debug, PartialEq)]
pub struct BrewItem {
    /// What the row removes, which decides the `brew` command.
    pub kind: Kind,
    /// Group of the Homebrew page the row is listed under.
    pub group: Group,
    /// Formula, cask, or tap name passed to `brew`, or a description for cleanup.
    pub name: String,
    /// Tap the formula or cask came from at scan time.
    pub tap: Option<String>,
    /// Space the row frees, in bytes, as measured or as `brew cleanup` estimated.
    pub bytes: u64,
    /// Paths the row covers, such as the keg, Caskroom entry, tap folder, or cleanup files.
    pub paths: Vec<PathBuf>,
    /// Sentence that explains why the row is listed.
    pub detail: String,
    /// Reason the row can never be ticked, or None when it can.
    pub protected: Option<String>,
    /// What the cask's uninstall step does besides removing files, one line
    /// each. Empty for everything but casks.
    pub uninstall_steps: Vec<String>,
    /// True when the row is ticked for removal.
    pub selected: bool,
}

impl BrewItem {
    /// The arguments passed to `brew` to remove this item.
    pub fn command(&self) -> Vec<String> {
        let args: Vec<&str> = match self.kind {
            Kind::Formula => vec!["uninstall", "--formula", "--", &self.name],
            Kind::Cask => vec!["uninstall", "--cask", "--", &self.name],
            Kind::Tap => vec!["untap", "--", &self.name],
            Kind::Cleanup => vec!["cleanup"],
        };
        args.into_iter().map(str::to_string).collect()
    }
}

/// The command as it reads in a terminal.
pub fn command_line(args: &[String]) -> String {
    format!("brew {}", args.join(" "))
}

/// Result of a Homebrew scan: rows of the Homebrew page, sorted by group,
/// then by size, and messages about what the scan could not read or chose
/// not to offer.
pub type HomebrewScan = ScanResult<BrewItem>;

/// What one `brew` run printed. `code` is None when it did not start or
/// was ended by a signal.
#[derive(Clone, Debug, Default)]
pub struct CommandOutput {
    /// True when `brew` ran and exited with status 0.
    pub success: bool,
    /// Exit status of `brew`.
    pub code: Option<i32>,
    /// Standard output of `brew`, decoded lossily as UTF-8.
    pub stdout: String,
    /// Standard error of `brew`, or the reason it was not run.
    pub stderr: String,
}

/// Runs `brew` with the given arguments. Tests pass a fake.
pub trait BrewRunner: Send + Sync {
    /// Runs `brew` with `args` and returns what it printed.
    fn run(&self, args: &[String]) -> CommandOutput;
}

/// The installed `brew`, run directly with its arguments, never through a
/// shell.
#[derive(Clone, Debug)]
pub struct SystemBrew {
    path: PathBuf,
    askpass: Option<PathBuf>,
}

impl SystemBrew {
    /// Returns the first `brew` in `BREW_PATHS` that is a file and passes
    /// the ownership check, or None.
    pub fn find() -> Option<Self> {
        find_brew().ok()
    }

    /// When brew runs `sudo`, sudo starts `program` with its prompt to ask
    /// for the administrator password, unless Touch ID answers first.
    pub fn with_askpass(self, program: PathBuf) -> Self {
        Self {
            askpass: Some(program),
            ..self
        }
    }

    #[cfg(test)]
    fn path(&self) -> &Path {
        &self.path
    }
}

/// Finds `brew` like `SystemBrew::find`, and says why there is none: either
/// it is not installed, or the file found is not owned by this user or root.
pub fn find_brew() -> Result<SystemBrew, String> {
    // SAFETY: getuid has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let paths: Vec<PathBuf> = BREW_PATHS.iter().map(PathBuf::from).collect();
    find_trusted_brew_in(&paths, uid).map(|path| SystemBrew {
        path,
        askpass: None,
    })
}

fn find_brew_in(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().find(|path| path.is_file()).cloned()
}

fn find_trusted_brew_in(paths: &[PathBuf], uid: u32) -> Result<PathBuf, String> {
    let mut problems = Vec::new();
    for path in paths {
        let Some(path) = find_brew_in(std::slice::from_ref(path)) else {
            continue;
        };
        match brew_trust_problem(&path, uid) {
            None => return Ok(path),
            Some(problem) => problems.push(format!(
                "Dasypus did not use the brew at {}: {problem}",
                path.display()
            )),
        }
    }
    if problems.is_empty() {
        Err("Dasypus looks for brew in /opt/homebrew/bin and /usr/local/bin.".to_string())
    } else {
        Err(problems.join(" "))
    }
}

fn owner_problem(owner: u32, mode: u32, uid: u32) -> Option<String> {
    if owner != uid && owner != 0 {
        return Some("it is owned by another user.".to_string());
    }
    if owner != uid && mode & 0o022 != 0 {
        return Some("it is owned by root and others can write to it.".to_string());
    }
    None
}

pub(crate) fn brew_trust_problem(path: &Path, uid: u32) -> Option<String> {
    let resolved = match fs::canonicalize(path) {
        Ok(resolved) => resolved,
        Err(error) => return Some(format!("it could not be resolved: {error}")),
    };
    match fs::metadata(&resolved) {
        Ok(metadata) => owner_problem(metadata.uid(), metadata.mode(), uid)
            .map(|problem| format!("{} {problem}", resolved.display())),
        Err(error) => Some(format!("{} could not be read: {error}", resolved.display())),
    }
}

pub const PASSWORD_REASON: &str = "Homebrew needs your administrator password to finish. Dasypus hands it to sudo and does not keep it.";

const PASSWORD_DIALOG: [&str; 3] = [
    "on run argv",
    "return text returned of (display dialog (item 1 of argv) default answer \"\" with hidden answer with title \"Dasypus\" with icon caution buttons {\"Cancel\", \"OK\"} default button \"OK\" cancel button \"Cancel\")",
    "end run",
];

/// Shows the password dialog with `osascript` and returns what was typed.
/// `PASSWORD_REASON` goes to the script as an argument, never as script text.
pub fn ask_password(osascript: &Path) -> Result<String, String> {
    let mut command = Command::new(osascript);
    for line in PASSWORD_DIALOG {
        command.arg("-e").arg(line);
    }
    let output = command
        .arg(PASSWORD_REASON)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("{} did not start: {error}", osascript.display()))?;
    if !output.status.success() {
        return Err(
            "No password was given, so Homebrew did not get administrator rights.".to_string(),
        );
    }
    let mut password =
        String::from_utf8(output.stdout).map_err(|_| "The password was not text.".to_string())?;
    if password.ends_with('\n') {
        password.pop();
    }
    Ok(password)
}

fn brew_command(path: &Path, askpass: Option<&Path>, args: &[String]) -> Command {
    let mut command = Command::new(path);
    command.args(args).env_clear().stdin(Stdio::null());
    for name in PASSED_ENV {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    if let Some(program) = askpass {
        command.env("SUDO_ASKPASS", program);
    }
    let search_path = if path.starts_with("/usr/local") {
        BREW_PATH_INTEL
    } else {
        BREW_PATH_ARM
    };
    command.env("PATH", search_path).envs(BREW_ENV);
    command
}

fn brew_env_files(brew: &Path) -> Vec<PathBuf> {
    let mut files = vec![PathBuf::from("/etc/homebrew/brew.env")];
    if let Some(prefix) = brew.parent().and_then(Path::parent) {
        files.push(prefix.join("etc/homebrew/brew.env"));
    }
    for variable in ["XDG_CONFIG_HOME", "HOMEBREW_XDG_CONFIG_HOME"] {
        if let Some(folder) = std::env::var_os(variable).filter(|folder| !folder.is_empty()) {
            files.push(PathBuf::from(folder).join("homebrew/brew.env"));
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        files.push(PathBuf::from(home).join(".homebrew/brew.env"));
    }
    files
}

fn env_file_override(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find_map(|line| {
        let (key, value) = line.split_once('=')?;
        let value = value.trim();
        let overrides = match key {
            "HOMEBREW_NO_AUTOREMOVE" => {
                value.is_empty() || FALSY_VALUES.contains(&value.to_ascii_lowercase().as_str())
            }
            "HOMEBREW_DEVELOPER" => !value.is_empty(),
            _ => false,
        };
        overrides.then_some(key)
    })
}

fn env_file_problem(files: &[PathBuf]) -> Option<String> {
    for file in files {
        match fs::read_to_string(file) {
            Ok(text) => {
                if let Some(key) = env_file_override(&text) {
                    return Some(format!(
                        "{} sets {key}, which brew would use in place of Dasypus's setting.",
                        file.display()
                    ));
                }
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Some(format!("{} could not be read: {error}", file.display())),
        }
    }
    None
}

impl BrewRunner for SystemBrew {
    fn run(&self, args: &[String]) -> CommandOutput {
        if let Some(problem) = env_file_problem(&brew_env_files(&self.path)) {
            return CommandOutput {
                stderr: format!("brew was not run: {problem}"),
                ..CommandOutput::default()
            };
        }
        let output = brew_command(&self.path, self.askpass.as_deref(), args).output();
        match output {
            Ok(output) => CommandOutput {
                success: output.status.success(),
                code: output.status.code(),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            },
            Err(error) => CommandOutput {
                stderr: format!(
                    "brew did not start: {error}. Check that Homebrew is installed, then try again."
                ),
                ..CommandOutput::default()
            },
        }
    }
}

/// Where cask apps are looked for, and the keg size from which a leaf
/// formula is listed.
#[derive(Clone, Debug)]
pub struct HomebrewRoots {
    /// Folders searched for the app a cask installed.
    pub app_folders: Vec<PathBuf>,
    /// Smallest keg size, in bytes, at which a leaf formula is listed.
    pub large_bytes: u64,
}

impl HomebrewRoots {
    /// Returns the app folders `/Applications` and `Applications` in `home`, with `LARGE_FORMULA_BYTES`.
    pub fn for_home(home: &Path) -> Self {
        Self {
            app_folders: app_folders(home).to_vec(),
            large_bytes: LARGE_FORMULA_BYTES,
        }
    }
}

fn is_valid_part(part: &str) -> bool {
    let mut chars = part.chars();
    chars
        .next()
        .is_some_and(|first| first.is_ascii_lowercase() || first.is_ascii_digit())
        && chars.all(|character| {
            character.is_ascii_lowercase()
                || character.is_ascii_digit()
                || "@+._-".contains(character)
        })
        && !part.contains("..")
}

// ADR-0005: Homebrew uninstall
fn is_valid_name(kind: Kind, name: &str) -> bool {
    match kind {
        Kind::Formula | Kind::Cask => is_valid_part(name) && !name.ends_with(".rb"),
        Kind::Tap => name
            .split_once('/')
            .is_some_and(|(user, repository)| is_valid_part(user) && is_valid_part(repository)),
        Kind::Cleanup => true,
    }
}

// ADR-0005: Homebrew uninstall
fn normalized_tap(name: &str) -> String {
    let name = name.to_ascii_lowercase();
    let Some((user, repository)) = name.split_once('/') else {
        return name;
    };
    let repository = repository
        .strip_prefix("homebrew-")
        .or_else(|| repository.strip_prefix("linuxbrew-"))
        .unwrap_or(repository);
    match (user, repository) {
        ("homebrew" | "linuxbrew", "core" | "homebrew") => "homebrew/core".to_string(),
        _ => format!("{user}/{repository}"),
    }
}

fn is_on_protected_list(kind: Kind, name: &str) -> bool {
    let name = match kind {
        Kind::Tap => normalized_tap(name),
        _ => short_name(name).to_string(),
    };
    kind != Kind::Cleanup
        && PROTECTED.iter().any(|entry| {
            entry.contains('/') == (kind == Kind::Tap)
                && match entry.strip_suffix('*') {
                    Some(prefix) => name.starts_with(prefix),
                    None => name == *entry,
                }
        })
}

#[derive(Clone, Debug, Default)]
struct UninstallPlan {
    steps: Vec<String>,
    refusal: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct Package {
    tap: Option<String>,
    pinned: bool,
    other_names: Vec<String>,
    apps: Vec<String>,
    app_paths: Vec<PathBuf>,
    uninstall: UninstallPlan,
}

#[derive(Clone, Debug, Default)]
struct Inventory {
    formulae: BTreeMap<String, Package>,
    casks: BTreeMap<String, Package>,
    dependents: HashMap<(Kind, String), BTreeSet<String>>,
    used_taps: HashSet<String>,
    unreadable: Vec<String>,
    cellar: Option<PathBuf>,
    caskroom: Option<PathBuf>,
    repository: Option<PathBuf>,
}

fn exists_or_unknown(path: &Path) -> bool {
    !matches!(fs::symlink_metadata(path), Err(error) if error.kind() == ErrorKind::NotFound)
}

fn app_present(package: &Package, roots: &HomebrewRoots) -> bool {
    package.app_paths.iter().any(|path| exists_or_unknown(path))
        || package.apps.iter().any(|app| {
            roots
                .app_folders
                .iter()
                .any(|folder| exists_or_unknown(&folder.join(app)))
        })
}

fn tap_has_commands(folder: &Path) -> bool {
    match fs::read_dir(folder.join("cmd")) {
        Ok(mut entries) => entries.any(|entry| match entry {
            Ok(entry) => !entry.file_name().to_string_lossy().starts_with('.'),
            Err(_) => true,
        }),
        Err(error) => error.kind() != ErrorKind::NotFound,
    }
}

impl Inventory {
    fn add_dependent(&mut self, kind: Kind, name: &str, dependent: String) {
        let short = short_name(name).to_string();
        self.dependents
            .entry((kind, short))
            .or_default()
            .insert(dependent);
    }

    fn package(&self, kind: Kind, name: &str) -> Option<&Package> {
        match kind {
            Kind::Formula => self.formulae.get(name),
            Kind::Cask => self.casks.get(name),
            Kind::Tap | Kind::Cleanup => None,
        }
    }

    fn names(&self, kind: Kind, name: &str) -> Vec<String> {
        let mut names = vec![match kind {
            Kind::Tap => normalized_tap(name),
            _ => short_name(name).to_string(),
        }];
        if let Some(package) = self.package(kind, name) {
            names.extend(package.other_names.iter().cloned());
        }
        names
    }

    fn dependents(&self, kind: Kind, name: &str) -> BTreeSet<String> {
        self.names(kind, name)
            .iter()
            .filter_map(|name| self.dependents.get(&(kind, short_name(name).to_string())))
            .flatten()
            .cloned()
            .collect()
    }

    fn protection(&self, kind: Kind, name: &str) -> Option<String> {
        if kind == Kind::Cleanup {
            return None;
        }
        if !is_valid_name(kind, name) {
            return Some("The name has characters Dasypus does not pass to brew.".to_string());
        }
        let names = self.names(kind, name);
        if names.iter().any(|name| is_on_protected_list(kind, name)) {
            return Some(LIST_REASON.to_string());
        }
        if self
            .package(kind, name)
            .is_some_and(|package| package.pinned)
        {
            return Some("Pinned in Homebrew.".to_string());
        }
        if kind == Kind::Cask {
            if let Some(reason) = self
                .package(kind, name)
                .and_then(|package| package.uninstall.refusal.clone())
            {
                return Some(reason);
            }
        }
        let dependents = self.dependents(kind, name);
        if !dependents.is_empty() {
            return Some(needed_by(&dependents));
        }
        if kind == Kind::Tap && self.used_taps.contains(&normalized_tap(name)) {
            return Some("Installed formulae or casks come from this tap.".to_string());
        }
        (!self.unreadable.is_empty()).then(|| INCOMPLETE_REASON.to_string())
    }

    fn tap_folder(&self, tap: &str) -> Option<PathBuf> {
        self.repository
            .as_deref()
            .and_then(|repository| tap_folder(repository, tap))
    }

    fn refusal(&self, item: &BrewItem, roots: &HomebrewRoots) -> Option<String> {
        if let Some(reason) = self.protection(item.kind, &item.name) {
            return Some(reason);
        }
        match item.kind {
            Kind::Formula | Kind::Cask => {
                let Some(package) = self.package(item.kind, &item.name) else {
                    return Some("brew info no longer lists it as installed.".to_string());
                };
                if package.tap != item.tap {
                    return Some(format!(
                        "It came from {} at scan time and comes from {} now.",
                        item.tap.as_deref().unwrap_or("no tap"),
                        package.tap.as_deref().unwrap_or("no tap")
                    ));
                }
                if package.uninstall.steps != item.uninstall_steps {
                    return Some("What its uninstall does changed since the scan.".to_string());
                }
                if item.kind == Kind::Cask {
                    if package.apps.is_empty() && package.app_paths.is_empty() {
                        return Some("brew info no longer lists an app for it.".to_string());
                    }
                    if app_present(package, roots) {
                        return Some("Its app is in place now.".to_string());
                    }
                }
                None
            }
            Kind::Tap => match self.tap_folder(&item.name) {
                None => Some("The Homebrew folder could not be read.".to_string()),
                Some(folder) if tap_has_commands(&folder) => {
                    Some("The tap adds brew commands.".to_string())
                }
                Some(_) => None,
            },
            Kind::Cleanup => None,
        }
    }

    fn removal_target(&self, item: &BrewItem) -> Option<PathBuf> {
        match item.kind {
            Kind::Formula => self.cellar.as_ref().map(|cellar| cellar.join(&item.name)),
            Kind::Cask => self
                .caskroom
                .as_ref()
                .map(|caskroom| caskroom.join(&item.name)),
            Kind::Tap => self.tap_folder(&item.name),
            Kind::Cleanup => None,
        }
    }
}

fn needed_by(dependents: &BTreeSet<String>) -> String {
    let names: Vec<&str> = dependents.iter().map(String::as_str).collect();
    match names.as_slice() {
        [one] => format!("Needed by {one}."),
        [first, second] => format!("Needed by {first} and {second}."),
        [first, second, third] => format!("Needed by {first}, {second} and {third}."),
        [first, second, third, rest @ ..] => format!(
            "Needed by {first}, {second}, {third} and {} more.",
            rest.len()
        ),
        [] => String::new(),
    }
}

fn short_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

fn strings(value: Option<&Value>) -> impl Iterator<Item = &str> {
    array(value).iter().filter_map(Value::as_str)
}

fn file_name(path: &str) -> Option<String> {
    Path::new(path)
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
}

fn app_names(artifacts: Option<&Value>) -> Vec<String> {
    let mut names = Vec::new();
    for artifact in array(artifacts) {
        let Some(apps) = artifact.get("app").and_then(Value::as_array) else {
            continue;
        };
        for app in apps {
            if let Some(name) = app
                .as_str()
                .or_else(|| text(app, "target"))
                .and_then(file_name)
            {
                names.push(name);
            }
        }
        if let Some(name) = text(artifact, "target").and_then(file_name) {
            names.push(name);
        }
    }
    names.sort();
    names.dedup();
    names
}

fn app_paths(artifacts: Option<&Value>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for artifact in array(artifacts) {
        let Some(apps) = artifact.get("app") else {
            continue;
        };
        if let Some(apps) = apps.as_array() {
            for app in apps {
                if let Some(target) = text(app, "target") {
                    let path = PathBuf::from(target);
                    if path.is_absolute() {
                        paths.push(path);
                    }
                }
            }
        }
        if let Some(target) = text(artifact, "target") {
            let path = PathBuf::from(target);
            if path.is_absolute() {
                paths.push(path);
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn directive_values(value: &Value) -> Option<Vec<String>> {
    match value {
        Value::String(one) => Some(vec![one.clone()]),
        Value::Array(many) => many
            .iter()
            .map(|entry| entry.as_str().map(str::to_string))
            .collect(),
        _ => None,
    }
}

fn path_is_own(path: &str, token: &str, apps: &[String]) -> bool {
    let path = Path::new(path);
    path.is_absolute()
        && path
            .components()
            .all(|part| !matches!(part, Component::ParentDir | Component::CurDir))
        && (CASKROOMS
            .iter()
            .any(|root| path.starts_with(Path::new(root).join(token)))
            || apps
                .iter()
                .any(|app| path.starts_with(Path::new("/Applications").join(app))))
}

fn shown(text: &str) -> String {
    text.chars().take(60).collect()
}

fn uninstall_plan(artifacts: Option<&Value>, token: &str, apps: &[String]) -> UninstallPlan {
    let mut plan = UninstallPlan::default();
    fn refuse(plan: &mut UninstallPlan, reason: String) {
        plan.refusal.get_or_insert(reason);
    }
    for artifact in array(artifacts) {
        for block in ["uninstall_preflight", "uninstall_postflight"] {
            if artifact.get(block).is_some() {
                refuse(
                    &mut plan,
                    format!("Its uninstall step runs a {block} block."),
                );
            }
        }
        let Some(stanza) = artifact.get("uninstall") else {
            continue;
        };
        let Some(entries) = stanza.as_array() else {
            refuse(
                &mut plan,
                "Its uninstall step could not be read.".to_string(),
            );
            continue;
        };
        for entry in entries {
            let Some(directives) = entry.as_object() else {
                refuse(
                    &mut plan,
                    "Its uninstall step could not be read.".to_string(),
                );
                continue;
            };
            for (name, value) in directives {
                let name = name.as_str();
                let forbidden = match name {
                    "script" | "early_script" => Some("runs a script"),
                    "signal" => Some("sends signals to processes"),
                    "kext" => Some("unloads a kernel extension"),
                    _ => None,
                };
                if let Some(what) = forbidden {
                    plan.steps.push(what.to_string());
                    refuse(&mut plan, format!("Its uninstall step {what}."));
                    continue;
                }
                let Some(values) = directive_values(value) else {
                    refuse(
                        &mut plan,
                        format!("Its uninstall step {} could not be read.", shown(name)),
                    );
                    continue;
                };
                let list = values.join(", ");
                match name {
                    "quit" => plan.steps.push(format!("quits {list}")),
                    "launchctl" => plan.steps.push(format!("unloads launch job {list}")),
                    "pkgutil" => plan.steps.push(format!("removes package receipts {list}")),
                    "login_item" => plan.steps.push(format!("removes login item {list}")),
                    "delete" | "trash" | "rmdir" => {
                        let verb = match name {
                            "delete" => "deletes",
                            "trash" => "moves to the Trash",
                            _ => "removes folder",
                        };
                        for path in &values {
                            plan.steps.push(format!("{verb} {path}"));
                            if !path_is_own(path, token, apps) {
                                refuse(
                                    &mut plan,
                                    format!(
                                        "Its uninstall step touches {}, outside its own folders.",
                                        shown(path)
                                    ),
                                );
                            }
                        }
                    }
                    other => refuse(
                        &mut plan,
                        format!(
                            "Its uninstall step uses {}, which Dasypus does not know.",
                            shown(other)
                        ),
                    ),
                }
            }
        }
    }
    plan
}

fn other_names(value: &Value, keys: &[&str]) -> Vec<String> {
    keys.iter()
        .flat_map(|key| strings(value.get(*key)))
        .map(str::to_string)
        .collect()
}

fn package_tap(value: &Value, label: &str, inventory: &mut Inventory) -> Option<String> {
    match text(value, "tap") {
        Some(tap) => {
            let tap = normalized_tap(tap);
            inventory.used_taps.insert(tap.clone());
            Some(tap)
        }
        None => {
            inventory.unreadable.push(format!(
                "brew info does not say which tap {label} comes from."
            ));
            None
        }
    }
}

fn pinned(value: &Value, label: &str, inventory: &mut Inventory) -> bool {
    match value.get("pinned").and_then(Value::as_bool) {
        Some(pinned) => pinned,
        None => {
            inventory
                .unreadable
                .push(format!("brew info does not say whether {label} is pinned."));
            true
        }
    }
}

fn parse_info(json: &str) -> Result<Inventory, String> {
    let value: Value = serde_json::from_str(json)
        .map_err(|error| format!("The brew info output could not be read: {error}"))?;
    let (Some(formulae), Some(casks)) = (
        value.get("formulae").and_then(Value::as_array),
        value.get("casks").and_then(Value::as_array),
    ) else {
        return Err("The brew info output has no formula or cask list.".to_string());
    };
    let mut inventory = Inventory::default();
    for formula in formulae {
        let Some(name) = text(formula, "name") else {
            inventory
                .unreadable
                .push("brew info listed a formula without a name.".to_string());
            continue;
        };
        let package = Package {
            tap: package_tap(formula, name, &mut inventory),
            pinned: pinned(formula, name, &mut inventory),
            other_names: other_names(formula, &["aliases", "oldnames"]),
            ..Package::default()
        };
        inventory.formulae.insert(name.to_string(), package);
        let mut dependencies: Vec<String> = strings(formula.get("dependencies"))
            .map(str::to_string)
            .collect();
        let installed = array(formula.get("installed"));
        if installed
            .iter()
            .any(|keg| keg.get("poured_from_bottle").and_then(Value::as_bool) != Some(true))
        {
            dependencies.extend(strings(formula.get("build_dependencies")).map(str::to_string));
        }
        for keg in installed {
            let Some(runtime) = keg.get("runtime_dependencies").and_then(Value::as_array) else {
                inventory.unreadable.push(format!(
                    "brew info has no runtime dependency list for {name}."
                ));
                continue;
            };
            for dependency in runtime {
                match text(dependency, "full_name") {
                    Some(dependency) => dependencies.push(dependency.to_string()),
                    None => inventory.unreadable.push(format!(
                        "brew info lists a runtime dependency of {name} without a name."
                    )),
                }
            }
        }
        for dependency in dependencies {
            inventory.add_dependent(Kind::Formula, &dependency, name.to_string());
        }
    }
    for cask in casks {
        let Some(token) = text(cask, "token") else {
            inventory
                .unreadable
                .push("brew info listed a cask without a token.".to_string());
            continue;
        };
        if text(cask, "url").is_none() {
            inventory.unreadable.push(format!(
                "brew info describes {token} without a download, so its dependencies are unknown."
            ));
        }
        let depends_on = cask.get("depends_on");
        for (kind, key) in [(Kind::Formula, "formula"), (Kind::Cask, "cask")] {
            for dependency in strings(depends_on.and_then(|depends| depends.get(key))) {
                inventory.add_dependent(kind, dependency, format!("{token} (cask)"));
            }
        }
        let apps = app_names(cask.get("artifacts"));
        let package = Package {
            tap: package_tap(cask, token, &mut inventory),
            pinned: pinned(cask, token, &mut inventory),
            other_names: other_names(cask, &["old_tokens"]),
            uninstall: uninstall_plan(cask.get("artifacts"), token, &apps),
            apps,
            app_paths: app_paths(cask.get("artifacts")),
        };
        inventory.casks.insert(token.to_string(), package);
    }
    Ok(inventory)
}

fn read_receipt(path: &Path) -> Result<(String, Vec<String>), String> {
    let contents = fs::read_to_string(path.join("INSTALL_RECEIPT.json"))
        .map_err(|error| format!("its install receipt could not be read: {error}"))?;
    let receipt: Value = serde_json::from_str(&contents)
        .map_err(|error| format!("its install receipt could not be parsed: {error}"))?;
    let tap = receipt
        .pointer("/source/tap")
        .and_then(Value::as_str)
        .filter(|tap| !tap.is_empty())
        .ok_or("its install receipt does not name a tap")?;
    let runtime = receipt
        .get("runtime_dependencies")
        .and_then(Value::as_array)
        .ok_or("its install receipt has no runtime dependency list")?;
    let dependencies = runtime
        .iter()
        .map(|dependency| text(dependency, "full_name").map(str::to_string))
        .collect::<Option<Vec<String>>>()
        .ok_or("its install receipt lists a dependency without a name")?;
    Ok((normalized_tap(tap), dependencies))
}

fn add_unlisted_kegs(inventory: &mut Inventory, cellar: &Path) {
    let entries = match fs::read_dir(cellar) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return,
        Err(error) => {
            inventory
                .unreadable
                .push(format!("{} could not be read: {error}", cellar.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                inventory.unreadable.push(format!(
                    "An entry of {} could not be read: {error}",
                    cellar.display()
                ));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || inventory.formulae.contains_key(&name) {
            continue;
        }
        let unlisted = |reason: String| {
            format!("{name} is in the Cellar and brew info does not describe it; {reason}.")
        };
        let versions = match fs::read_dir(entry.path()) {
            Ok(versions) => versions,
            Err(error) => {
                inventory
                    .unreadable
                    .push(unlisted(format!("its folder could not be read: {error}")));
                continue;
            }
        };
        let mut found = false;
        for version in versions {
            let version = match version {
                Ok(version) => version,
                Err(error) => {
                    inventory
                        .unreadable
                        .push(unlisted(format!("a version could not be read: {error}")));
                    continue;
                }
            };
            if version.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            found = true;
            match read_receipt(&version.path()) {
                Ok((tap, dependencies)) => {
                    inventory.used_taps.insert(tap);
                    for dependency in dependencies {
                        inventory.add_dependent(Kind::Formula, &dependency, name.clone());
                    }
                }
                Err(reason) => inventory.unreadable.push(unlisted(format!(
                    "for version {}, {reason}",
                    version.file_name().to_string_lossy()
                ))),
            }
        }
        if !found {
            inventory
                .unreadable
                .push(unlisted("it holds no version".to_string()));
        }
    }
}

fn check_caskroom(inventory: &mut Inventory, caskroom: &Path) {
    let entries = match fs::read_dir(caskroom) {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return,
        Err(error) => {
            inventory
                .unreadable
                .push(format!("{} could not be read: {error}", caskroom.display()));
            return;
        }
    };
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                inventory.unreadable.push(format!(
                    "An entry of {} could not be read: {error}",
                    caskroom.display()
                ));
                continue;
            }
        };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with('.') && !inventory.casks.contains_key(&name) {
            inventory.unreadable.push(format!(
                "{name} is in the Caskroom, but brew info does not describe it."
            ));
        }
    }
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| arg.to_string()).collect()
}

fn read(runner: &dyn BrewRunner, args: &[&str], errors: &mut Vec<String>) -> Option<String> {
    let args = owned(args);
    let output = runner.run(&args);
    if output.success {
        return Some(output.stdout);
    }
    let reason = output
        .stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("no message");
    errors.push(format!("{} failed: {reason}", command_line(&args)));
    None
}

fn read_path(runner: &dyn BrewRunner, args: &[&str], errors: &mut Vec<String>) -> Option<PathBuf> {
    read(runner, args, errors)
        .map(|text| PathBuf::from(text.trim()))
        .filter(|path| path.is_absolute())
}

fn read_inventory(runner: &dyn BrewRunner, errors: &mut Vec<String>) -> Option<Inventory> {
    let info = read(runner, &["info", "--json=v2", "--installed"], errors)?;
    let mut inventory = match parse_info(&info) {
        Ok(inventory) => inventory,
        Err(error) => {
            errors.push(error);
            return None;
        }
    };
    inventory.cellar = read_path(runner, &["--cellar"], errors);
    inventory.caskroom = read_path(runner, &["--caskroom"], errors);
    inventory.repository = read_path(runner, &["--repository"], errors);
    match inventory.cellar.clone() {
        Some(cellar) => add_unlisted_kegs(&mut inventory, &cellar),
        None => inventory
            .unreadable
            .push("The Cellar location could not be read.".to_string()),
    }
    match inventory.caskroom.clone() {
        Some(caskroom) => check_caskroom(&mut inventory, &caskroom),
        None => inventory
            .unreadable
            .push("The Caskroom location could not be read.".to_string()),
    }
    Some(inventory)
}

fn lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

fn parse_size(text: &str) -> Option<u64> {
    let text = text.trim();
    let split = text.find(|character: char| character.is_ascii_alphabetic())?;
    let (number, unit) = text.split_at(split);
    let number: f64 = number.trim().replace(',', "").parse().ok()?;
    let scale: u64 = match unit {
        "B" => 1,
        "KB" => 1 << 10,
        "MB" => 1 << 20,
        "GB" => 1 << 30,
        "TB" => 1 << 40,
        _ => return None,
    };
    Some((number * scale as f64).round() as u64)
}

fn parse_cleanup(text: &str) -> Option<BrewItem> {
    let mut paths = Vec::new();
    let mut listed: u64 = 0;
    let mut total = None;
    for line in text.lines().map(str::trim) {
        if let Some(rest) = line.strip_prefix("Would remove") {
            let Some((_, rest)) = rest.split_once(": ") else {
                continue;
            };
            let sized = rest
                .strip_suffix(')')
                .and_then(|inner| inner.rsplit_once(" ("))
                .and_then(|(path, inside)| Some((path, parse_size(inside.rsplit(", ").next()?)?)));
            let (path, bytes) = sized.unwrap_or((rest, 0));
            paths.push(PathBuf::from(path));
            listed = listed.saturating_add(bytes);
        } else if let Some((_, rest)) = line.split_once("would free approximately ") {
            total = rest.split_whitespace().next().and_then(parse_size);
        }
    }
    if paths.is_empty() {
        return None;
    }
    let count = paths.len();
    Some(BrewItem {
        kind: Kind::Cleanup,
        group: Group::Cleanup,
        name: "Old versions and downloads".to_string(),
        tap: None,
        bytes: total.unwrap_or(listed),
        paths,
        detail: format!(
            "{count} {} that brew cleanup would remove: old versions, cached downloads and broken links.",
            if count == 1 { "item" } else { "items" }
        ),
        protected: None,
        uninstall_steps: Vec::new(),
        selected: false,
    })
}

fn tap_folder(repository: &Path, tap: &str) -> Option<PathBuf> {
    let (user, repo) = tap.split_once('/')?;
    Some(
        repository
            .join("Library/Taps")
            .join(user)
            .join(format!("homebrew-{repo}")),
    )
}

/// Reads Homebrew and lists the four groups plus the protected items that
/// are installed. Runs read-only `brew` commands only. Nothing is ticked.
pub fn scan_homebrew(
    runner: &dyn BrewRunner,
    roots: &HomebrewRoots,
    control: &Control,
) -> HomebrewScan {
    let mut scan = HomebrewScan::default();
    let errors = &mut scan.errors;
    let taps = read(runner, &["tap"], errors)
        .map(|text| lines(&text))
        .unwrap_or_default();
    let leaves = read(runner, &["leaves"], errors)
        .map(|text| lines(&text))
        .unwrap_or_default();
    let cleanup = read(runner, &["cleanup", "--dry-run"], errors);
    if control.is_stopped() {
        return scan;
    }
    let Some(inventory) = read_inventory(runner, errors) else {
        return scan;
    };
    if control.is_stopped() {
        return scan;
    }
    scan.errors.extend(inventory.unreadable.iter().cloned());

    let item =
        |kind: Kind, group: Group, name: &str, paths: Vec<PathBuf>, detail: String| BrewItem {
            kind,
            group,
            name: name.to_string(),
            tap: inventory
                .package(kind, name)
                .and_then(|package| package.tap.clone()),
            bytes: 0,
            paths,
            detail,
            protected: inventory.protection(kind, name),
            uninstall_steps: inventory
                .package(kind, name)
                .filter(|_| kind == Kind::Cask)
                .map(|package| package.uninstall.steps.clone())
                .unwrap_or_default(),
            selected: false,
        };
    let mut items: Vec<BrewItem> = Vec::new();
    match cleanup.as_deref() {
        Some(text) if text.lines().any(|line| line.contains("autoremove")) => {
            scan.errors.push(
                "brew cleanup --dry-run says it would also autoremove formulae, so cleanup is not offered."
                    .to_string(),
            );
        }
        Some(text) => items.extend(parse_cleanup(text)),
        None => {}
    }

    if let Some(repository) = inventory.repository.as_deref() {
        for tap in taps
            .iter()
            .filter(|tap| !inventory.used_taps.contains(&normalized_tap(tap)))
        {
            let Some(folder) = tap_folder(repository, tap) else {
                continue;
            };
            if tap_has_commands(&folder) {
                continue;
            }
            items.push(item(
                Kind::Tap,
                Group::UnusedTaps,
                tap,
                vec![folder],
                "No installed formula or cask comes from this tap, and it adds no brew commands."
                    .to_string(),
            ));
        }
    }

    for (token, cask) in &inventory.casks {
        if (cask.apps.is_empty() && cask.app_paths.is_empty()) || app_present(cask, roots) {
            continue;
        }
        let paths = inventory
            .caskroom
            .iter()
            .map(|caskroom| caskroom.join(token))
            .collect();
        let places: Vec<String> = cask
            .app_paths
            .iter()
            .map(|path| path.display().to_string())
            .chain(
                roots
                    .app_folders
                    .iter()
                    .map(|folder| folder.display().to_string()),
            )
            .collect();
        let detail = format!(
            "The cask record says it installed {}, which is not in {}. An app that was renamed or moved counts as missing, and brew uninstall --cask removes the rest of the cask.",
            cask.apps.join(", "),
            places.join(" or ")
        );
        items.push(item(
            Kind::Cask,
            Group::CasksWithoutApp,
            token,
            paths,
            detail,
        ));
    }

    let mut leaf_names: Vec<&str> = leaves
        .iter()
        .map(|leaf| short_name(leaf))
        .filter(|leaf| inventory.formulae.contains_key(*leaf))
        .collect();
    leaf_names.sort_unstable();
    leaf_names.dedup();
    if let Some(cellar) = &inventory.cellar {
        for leaf in leaf_names {
            items.push(item(
                Kind::Formula,
                Group::LargeFormulae,
                leaf,
                vec![cellar.join(leaf)],
                "Installed on its own; no installed formula or cask depends on it.".to_string(),
            ));
        }
    }

    let measured: Vec<usize> = (0..items.len())
        .filter(|&index| matches!(items[index].kind, Kind::Tap | Kind::Cask | Kind::Formula))
        .collect();
    let paths: Vec<PathBuf> = measured
        .iter()
        .filter_map(|&index| items[index].paths.first().cloned())
        .collect();
    let sizes = measure_all(&paths, control);
    let mut sizes = sizes.into_iter();
    for &index in &measured {
        if !items[index].paths.is_empty() {
            items[index].bytes = sizes.next().map_or(0, |size| size.bytes);
        }
    }
    items.retain(|item| item.group != Group::LargeFormulae || item.bytes >= roots.large_bytes);

    let listed: HashSet<(Kind, String)> = items
        .iter()
        .map(|item| (item.kind, item.name.clone()))
        .collect();
    let installed = inventory
        .formulae
        .keys()
        .map(|name| (Kind::Formula, name))
        .chain(inventory.casks.keys().map(|token| (Kind::Cask, token)))
        .chain(taps.iter().map(|tap| (Kind::Tap, tap)));
    for (kind, name) in installed {
        if is_on_protected_list(kind, name) && !listed.contains(&(kind, name.clone())) {
            items.push(item(
                kind,
                Group::Protected,
                name,
                Vec::new(),
                format!("Installed {}.", kind.label().to_lowercase()),
            ));
        }
    }

    items.sort_by(|a, b| {
        a.group.cmp(&b.group).then_with(|| match a.group {
            Group::Protected => a.name.cmp(&b.name),
            _ => b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)),
        })
    });
    scan.items = items;
    scan
}

/// Why a removal was refused before anything ran.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Refusal(pub String);

fn checked_items<'a>(
    scan: &'a [BrewItem],
    chosen: &[BrewItem],
) -> Result<Vec<&'a BrewItem>, Refusal> {
    if chosen.is_empty() {
        return Err(Refusal("Select at least one item first.".to_string()));
    }
    let mut checked: Vec<&BrewItem> = Vec::new();
    for item in chosen {
        if !is_valid_name(item.kind, &item.name) {
            return Err(Refusal(format!(
                "\"{}\" is not a Homebrew name Dasypus passes to brew. Nothing ran.",
                item.name
            )));
        }
        let Some(found) = scan
            .iter()
            .find(|found| found.kind == item.kind && found.name == item.name)
        else {
            return Err(Refusal(format!(
                "{} was not in the last scan. Scan again. Nothing ran.",
                item.name
            )));
        };
        let reason = found
            .protected
            .clone()
            .or_else(|| item.protected.clone())
            .or_else(|| {
                (found.group == Group::Protected || is_on_protected_list(item.kind, &item.name))
                    .then(|| LIST_REASON.to_string())
            });
        if let Some(reason) = reason {
            return Err(Refusal(format!(
                "{} is protected. {reason} Nothing ran.",
                item.name
            )));
        }
        if !checked.contains(&found) {
            checked.push(found);
        }
    }
    checked.sort_by_key(|item| item.kind);
    Ok(checked)
}

/// The exact `brew` arguments for the chosen items, formulae first and
/// cleanup last. Refuses the whole set if any item has a name brew should
/// not receive, was not in `scan`, or is protected.
pub fn uninstall_commands(
    scan: &[BrewItem],
    chosen: &[BrewItem],
) -> Result<Vec<Vec<String>>, Refusal> {
    Ok(checked_items(scan, chosen)?
        .into_iter()
        .map(BrewItem::command)
        .collect())
}

/// One command that ran, for the activity log.
#[derive(Clone, Debug, PartialEq)]
pub struct CommandRecord {
    /// Command as it reads in a terminal, such as `brew untap -- name`.
    pub command: String,
    /// True when the command exited 0 and, except for cleanup, the removed item is gone.
    pub success: bool,
    /// Exit status text, with a reason when the item is still there.
    pub status: String,
    /// Last 12 non-empty output lines, each cut to 300 characters.
    pub output: Vec<String>,
}

/// Outcome of `run_uninstall`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UninstallReport {
    /// One message per removal that was refused, skipped, or not run.
    pub refused: Vec<String>,
    /// Commands that ran, in run order.
    pub ran: Vec<CommandRecord>,
    /// The scanned size of the items whose removal was confirmed: the keg,
    /// Caskroom entry or tap folder is gone, or `brew cleanup` exited 0.
    pub bytes: u64,
}

fn trimmed(output: &CommandOutput) -> Vec<String> {
    let lines: Vec<String> = output
        .stdout
        .lines()
        .chain(output.stderr.lines())
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.chars().take(OUTPUT_LINE_CHARS).collect())
        .collect();
    let skip = lines.len().saturating_sub(OUTPUT_LINES);
    lines.into_iter().skip(skip).collect()
}

/// Checks the chosen items again and runs each removal. Before each item it
/// reads what depends on what once more; a formula or cask that gained a
/// dependent, was pinned, now comes from another tap, has other uninstall
/// steps, or whose app is back, and a tap that gained an installed item or
/// brew commands, is skipped.
/// When that read fails, the item and every later one are reported as not
/// run. A failed command does not stop the others. A removal counts only
/// when the keg, Caskroom entry or tap folder is gone afterwards.
pub fn run_uninstall(
    runner: &dyn BrewRunner,
    scan: &[BrewItem],
    chosen: &[BrewItem],
    roots: &HomebrewRoots,
) -> UninstallReport {
    let mut report = UninstallReport::default();
    let items = match checked_items(scan, chosen) {
        Ok(items) => items,
        Err(Refusal(reason)) => {
            report.refused.push(reason);
            return report;
        }
    };
    let mut stopped = false;
    for item in items {
        if stopped {
            report.refused.push(format!(
                "{} was not run: an earlier check of what depends on what failed.",
                item.name
            ));
            continue;
        }
        let mut errors = Vec::new();
        let Some(current) = read_inventory(runner, &mut errors) else {
            report.refused.push(format!(
                "{} was skipped: what depends on it could not be checked again ({}).",
                item.name,
                errors.join("; ")
            ));
            stopped = true;
            continue;
        };
        if let Some(reason) = current.refusal(item, roots) {
            report
                .refused
                .push(format!("{} was skipped. {reason}", item.name));
            continue;
        }
        let args = item.command();
        let output = runner.run(&args);
        let mut status = match output.code {
            Some(code) => format!("exit {code}"),
            None => "did not finish".to_string(),
        };
        let mut success = output.success;
        if success && item.kind != Kind::Cleanup {
            match current.removal_target(item) {
                Some(target) if !exists_or_unknown(&target) => {}
                Some(target) => {
                    success = false;
                    status.push_str(&format!(", but {} is still there", target.display()));
                }
                None => {
                    success = false;
                    status.push_str(", but Dasypus could not check that it is gone");
                }
            }
        }
        if success {
            report.bytes = report.bytes.saturating_add(item.bytes);
        }
        report.ran.push(CommandRecord {
            command: command_line(&args),
            success,
            status,
            output: trimmed(&output),
        });
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::unique_scratch as scratch;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Mutex;

    #[test]
    fn brew_that_cannot_start_is_named_with_what_to_do() {
        let brew = SystemBrew {
            path: PathBuf::from("/nonexistent/brew"),
            askpass: None,
        };
        let mut errors = Vec::new();
        assert!(read(&brew, &["leaves"], &mut errors).is_none());
        assert_eq!(errors.len(), 1);
        assert!(
            errors[0].starts_with("brew leaves failed: brew did not start: ")
                && errors[0].ends_with("Check that Homebrew is installed, then try again."),
            "{errors:?}"
        );
    }

    fn fixture(name: &str) -> String {
        fs::read_to_string(
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/homebrew")
                .join(name),
        )
        .unwrap()
    }

    struct FakeBrew {
        base: PathBuf,
        info: Mutex<String>,
        cleanup: Mutex<String>,
        fail: Vec<String>,
        inert: Vec<String>,
        calls: Mutex<Vec<Vec<String>>>,
    }

    impl FakeBrew {
        fn new(base: &Path) -> Self {
            Self {
                base: base.to_path_buf(),
                info: Mutex::new(fixture("info.json")),
                cleanup: Mutex::new(fixture("cleanup.txt")),
                fail: Vec::new(),
                inert: Vec::new(),
                calls: Mutex::new(Vec::new()),
            }
        }

        fn set_info(&self, info: &Value) {
            *self.info.lock().unwrap() = info.to_string();
        }

        fn calls(&self) -> Vec<Vec<String>> {
            self.calls.lock().unwrap().clone()
        }

        fn changes(&self) -> Vec<Vec<String>> {
            self.calls()
                .into_iter()
                .filter(|call| matches!(call[0].as_str(), "uninstall" | "untap" | "cleanup"))
                .filter(|call| call.len() != 2 || call[1] != "--dry-run")
                .collect()
        }

        fn info(&self) -> String {
            let apps = format!("\"{}/", self.base.join("apps").display());
            self.info.lock().unwrap().replace("\"/Applications/", &apps)
        }

        fn removal(&self, args: &[String]) -> Option<(PathBuf, PathBuf)> {
            let aside = self.base.join("removed");
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            match args.as_slice() {
                ["uninstall", "--formula", "--", name] => Some((
                    self.base.join("Cellar").join(name),
                    aside.join("Cellar").join(name),
                )),
                ["uninstall", "--cask", "--", name] => Some((
                    self.base.join("Caskroom").join(name),
                    aside.join("Caskroom").join(name),
                )),
                ["untap", "--", tap] => Some((
                    tap_folder(&self.base.join("repo"), tap)?,
                    aside.join("Taps").join(tap),
                )),
                _ => None,
            }
        }
    }

    impl BrewRunner for FakeBrew {
        fn run(&self, args: &[String]) -> CommandOutput {
            self.calls.lock().unwrap().push(args.to_vec());
            let joined = args.join(" ");
            let ok = |stdout: String| CommandOutput {
                success: true,
                code: Some(0),
                stdout,
                stderr: String::new(),
            };
            let failed = |stderr: &str| CommandOutput {
                success: false,
                code: Some(1),
                stdout: String::new(),
                stderr: stderr.to_string(),
            };
            if self.fail.contains(&joined) {
                return failed("Error: fake failure\n");
            }
            if let Some((from, to)) = self.removal(args) {
                if !self.inert.contains(&joined) {
                    fs::create_dir_all(to.parent().unwrap()).unwrap();
                    if fs::rename(&from, &to).is_err() {
                        return failed("Error: nothing to remove\n");
                    }
                }
                return ok(format!("Uninstalling {joined}\n"));
            }
            match joined.as_str() {
                "info --json=v2 --installed" => ok(self.info()),
                "leaves" => ok(fixture("leaves.txt")),
                "tap" => ok(fixture("tap.txt")),
                "cleanup --dry-run" => ok(self.cleanup.lock().unwrap().clone()),
                "--cellar" => ok(format!("{}\n", self.base.join("Cellar").display())),
                "--caskroom" => ok(format!("{}\n", self.base.join("Caskroom").display())),
                "--repository" => ok(format!("{}\n", self.base.join("repo").display())),
                "cleanup" => ok("Removing old versions\n".to_string()),
                _ => failed("Error: the fake does not know this command\n"),
            }
        }
    }

    const KEGS: [(&str, usize); 11] = [
        ("bat", 10_000),
        ("crush", 10_000),
        ("ghidra", 400_000),
        ("git", 300_000),
        ("gmp", 10_000),
        ("gnupg", 10_000),
        ("gpgme", 10_000),
        ("libassuan", 10_000),
        ("opencode-v2", 250_000),
        ("pandoc", 350_000),
        ("python@3.14", 10_000),
    ];
    const CASKS: [&str; 6] = [
        "1password-cli",
        "azure-cli",
        "brave-browser",
        "obsidian",
        "protonvpn",
        "tailscale-app",
    ];

    fn build(base: &Path) {
        for (name, bytes) in KEGS {
            let keg = base.join("Cellar").join(name).join("1.0");
            fs::create_dir_all(&keg).unwrap();
            fs::write(keg.join("payload"), vec![1_u8; bytes]).unwrap();
        }
        let unlisted = base.join("Cellar/opencode/1.19.5");
        fs::create_dir_all(&unlisted).unwrap();
        fs::write(
            unlisted.join("INSTALL_RECEIPT.json"),
            fixture("INSTALL_RECEIPT.json"),
        )
        .unwrap();
        for cask in CASKS {
            fs::create_dir_all(base.join("Caskroom").join(cask).join("1.0")).unwrap();
        }
        fs::create_dir_all(base.join("apps/Brave Browser.app")).unwrap();
        fs::create_dir_all(base.join("home-apps")).unwrap();
        let tap = base.join("repo/Library/Taps/exoscale/homebrew-tap");
        fs::create_dir_all(&tap).unwrap();
        fs::write(tap.join("formula.rb"), vec![2_u8; 50_000]).unwrap();
    }

    fn roots(base: &Path) -> HomebrewRoots {
        HomebrewRoots {
            app_folders: vec![base.join("apps"), base.join("home-apps")],
            large_bytes: 200_000,
        }
    }

    fn scanned(name: &str) -> (PathBuf, FakeBrew, HomebrewScan) {
        let base = scratch(name);
        build(&base);
        let brew = FakeBrew::new(&base);
        let scan = scan_homebrew(&brew, &roots(&base), &Control::default());
        (base, brew, scan)
    }

    fn names(scan: &HomebrewScan, group: Group) -> Vec<&str> {
        scan.items
            .iter()
            .filter(|item| item.group == group)
            .map(|item| item.name.as_str())
            .collect()
    }

    fn find<'a>(scan: &'a HomebrewScan, kind: Kind, name: &str) -> &'a BrewItem {
        scan.items
            .iter()
            .find(|item| item.kind == kind && item.name == name)
            .unwrap_or_else(|| panic!("{name} not in scan"))
    }

    fn args(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    #[test]
    fn each_fixture_parses() {
        let inventory = parse_info(&fixture("info.json")).unwrap();
        assert_eq!(inventory.formulae.len(), 11);
        assert_eq!(inventory.casks.len(), 6);
        assert!(inventory.unreadable.is_empty());
        assert!(inventory
            .dependents(Kind::Formula, "gnupg")
            .contains("gpgme"));
        assert!(inventory
            .dependents(Kind::Formula, "python@3.14")
            .contains("azure-cli (cask)"));
        assert!(inventory.dependents(Kind::Formula, "ghidra").is_empty());
        assert_eq!(inventory.casks["obsidian"].apps, ["Obsidian.app"]);
        assert_eq!(
            inventory.casks["obsidian"].app_paths,
            [PathBuf::from("/Applications/Obsidian.app")]
        );
        assert_eq!(inventory.casks["brave-browser"].apps, ["Brave Browser.app"]);
        assert!(inventory.casks["1password-cli"].apps.is_empty());
        assert!(inventory.used_taps.contains("charmbracelet/tap"));

        let leaves: Vec<String> = lines(&fixture("leaves.txt"));
        assert!(leaves.contains(&"charmbracelet/tap/crush".to_string()));
        assert_eq!(short_name("charmbracelet/tap/crush"), "crush");
        assert_eq!(lines(&fixture("tap.txt")).len(), 9);

        let cleanup = parse_cleanup(&fixture("cleanup.txt")).unwrap();
        assert_eq!(cleanup.paths.len(), 17);
        assert_eq!(cleanup.bytes, (166.7_f64 * 1_048_576.0).round() as u64);
        assert_eq!(
            cleanup.paths[0],
            PathBuf::from("/opt/homebrew/Cellar/ripgrep/15.2.0")
        );
        assert!(cleanup
            .paths
            .contains(&PathBuf::from("/opt/homebrew/bin/orbctl")));
        assert!(!cleanup.selected);
        assert_eq!(parse_cleanup("Already clean\n"), None);
        assert_eq!(parse_size("1,128KB"), Some(1_128 * 1_024));
        assert_eq!(parse_size("files"), None);

        let base = scratch("homebrew-receipt");
        let keg = base.join("Cellar/opencode/1.19.5");
        fs::create_dir_all(&keg).unwrap();
        fs::write(
            keg.join("INSTALL_RECEIPT.json"),
            fixture("INSTALL_RECEIPT.json"),
        )
        .unwrap();
        let mut inventory = Inventory::default();
        add_unlisted_kegs(&mut inventory, &base.join("Cellar"));
        assert!(inventory.used_taps.contains("anomalyco/tap"));
        assert!(inventory
            .dependents(Kind::Formula, "ripgrep")
            .contains("opencode"));
        assert!(inventory.unreadable.is_empty());
    }

    #[test]
    fn scan_lists_the_four_groups_and_installed_protected_items() {
        let (base, brew, scan) = scanned("homebrew-scan");
        assert!(scan.errors.is_empty(), "{:?}", scan.errors);
        assert_eq!(names(&scan, Group::Cleanup), ["Old versions and downloads"]);
        assert_eq!(
            names(&scan, Group::UnusedTaps),
            [
                "exoscale/tap",
                "gauthierpiarrette/highball",
                "local/oldversions",
                "powershell/tap",
                "stacklok/tap",
                "steipete/tap",
            ]
        );
        assert_eq!(
            names(&scan, Group::CasksWithoutApp),
            ["obsidian", "protonvpn"]
        );
        assert_eq!(
            names(&scan, Group::LargeFormulae),
            ["ghidra", "pandoc", "git", "opencode-v2"],
            "leaves at or over the size, largest first"
        );
        assert_eq!(
            names(&scan, Group::Protected),
            [
                "gnupg",
                "gpgme",
                "homebrew/cask",
                "python@3.14",
                "tailscale-app"
            ]
        );
        assert!(scan.items.iter().all(|item| !item.selected));
        assert!(find(&scan, Kind::Tap, "exoscale/tap").bytes >= 50_000);
        assert_eq!(
            find(&scan, Kind::Cask, "obsidian").paths,
            [base.join("Caskroom/obsidian")]
        );
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn protected_and_depended_on_items_are_never_tickable() {
        let (_, _, scan) = scanned("homebrew-protected");
        for (kind, name) in [
            (Kind::Formula, "gnupg"),
            (Kind::Formula, "gpgme"),
            (Kind::Formula, "git"),
            (Kind::Formula, "pandoc"),
            (Kind::Formula, "python@3.14"),
            (Kind::Cask, "protonvpn"),
            (Kind::Cask, "tailscale-app"),
            (Kind::Tap, "homebrew/cask"),
        ] {
            assert!(find(&scan, kind, name).protected.is_some(), "{name}");
        }
        assert_eq!(
            find(&scan, Kind::Formula, "gnupg").protected.as_deref(),
            Some(LIST_REASON)
        );
        assert!(scan
            .items
            .iter()
            .all(|item| item.name != "libassuan" && item.name != "gmp"));
        for (kind, name) in [
            (Kind::Formula, "ghidra"),
            (Kind::Formula, "opencode-v2"),
            (Kind::Cask, "obsidian"),
            (Kind::Tap, "exoscale/tap"),
        ] {
            assert_eq!(find(&scan, kind, name).protected, None, "{name}");
        }

        let mut inventory = parse_info(&fixture("info.json")).unwrap();
        assert_eq!(
            inventory.protection(Kind::Formula, "libassuan").as_deref(),
            Some("Needed by gnupg and gpgme.")
        );
        assert!(inventory.protection(Kind::Formula, "python@3.14").is_some());
        assert!(is_on_protected_list(Kind::Formula, "python@3.12"));
        assert!(is_on_protected_list(Kind::Cask, "tailscale-app"));
        assert!(is_on_protected_list(Kind::Formula, "icu4c@79"));
        assert!(!is_on_protected_list(Kind::Formula, "homebrew/core"));
        assert!(is_on_protected_list(Kind::Tap, "homebrew/core"));
        assert!(!is_on_protected_list(Kind::Tap, "git"));
        assert!(!is_on_protected_list(Kind::Formula, "gitx"));
        inventory.unreadable.push("x".to_string());
        assert_eq!(
            inventory.protection(Kind::Formula, "ghidra").as_deref(),
            Some(INCOMPLETE_REASON)
        );
        assert_eq!(inventory.protection(Kind::Cleanup, "anything"), None);
    }

    #[test]
    fn a_tap_counts_as_used_through_info_or_an_install_receipt() {
        let (_, _, scan) = scanned("homebrew-taps");
        let unused = names(&scan, Group::UnusedTaps);
        assert!(
            !unused.contains(&"charmbracelet/tap"),
            "crush comes from it"
        );
        assert!(
            !unused.contains(&"anomalyco/tap"),
            "the opencode receipt names it even though brew info leaves it out"
        );
        assert!(!unused.contains(&"homebrew/cask"));

        let base = scratch("homebrew-taps-unknown");
        build(&base);
        fs::create_dir_all(base.join("Caskroom/ghost-cask")).unwrap();
        fs::create_dir_all(base.join("Cellar/mystery/1.0")).unwrap();
        let scan = scan_homebrew(&FakeBrew::new(&base), &roots(&base), &Control::default());
        assert!(scan
            .items
            .iter()
            .filter(|item| item.kind != Kind::Cleanup)
            .all(|item| item.protected.is_some()));
        assert_eq!(
            find(&scan, Kind::Tap, "exoscale/tap").protected.as_deref(),
            Some(INCOMPLETE_REASON)
        );
        assert_eq!(scan.errors.len(), 2, "{:?}", scan.errors);
        assert_eq!(
            find(&scan, Kind::Cleanup, "Old versions and downloads").protected,
            None
        );
    }

    #[test]
    fn a_cask_is_listed_only_when_every_declared_app_is_missing() {
        let base = scratch("homebrew-casks");
        build(&base);
        let roots = roots(&base);
        let scan = scan_homebrew(&FakeBrew::new(&base), &roots, &Control::default());
        assert!(names(&scan, Group::CasksWithoutApp).contains(&"obsidian"));
        assert!(!names(&scan, Group::CasksWithoutApp).contains(&"brave-browser"));
        assert!(
            !names(&scan, Group::CasksWithoutApp).contains(&"1password-cli"),
            "a cask without an app artifact is never listed"
        );

        let moved = base.join("home-apps/Obsidian.app");
        fs::create_dir_all(&moved).unwrap();
        let scan = scan_homebrew(&FakeBrew::new(&base), &roots, &Control::default());
        assert!(
            !names(&scan, Group::CasksWithoutApp).contains(&"obsidian"),
            "an app in the second folder counts"
        );
        fs::rename(&moved, base.join("home-apps/Obsidian.aside")).unwrap();
    }

    #[test]
    fn commands_are_built_in_order_with_separate_arguments() {
        let (_, _, scan) = scanned("homebrew-commands");
        let chosen = [
            find(&scan, Kind::Cleanup, "Old versions and downloads").clone(),
            find(&scan, Kind::Tap, "exoscale/tap").clone(),
            find(&scan, Kind::Cask, "obsidian").clone(),
            find(&scan, Kind::Formula, "ghidra").clone(),
            find(&scan, Kind::Formula, "ghidra").clone(),
        ];
        assert_eq!(
            uninstall_commands(&scan.items, &chosen).unwrap(),
            [
                args(&["uninstall", "--formula", "--", "ghidra"]),
                args(&["uninstall", "--cask", "--", "obsidian"]),
                args(&["untap", "--", "exoscale/tap"]),
                args(&["cleanup"]),
            ]
        );
        assert_eq!(
            command_line(&chosen[1].command()),
            "brew untap -- exoscale/tap"
        );
    }

    #[test]
    fn commands_are_refused_for_bad_unknown_or_protected_items() {
        let (_, _, scan) = scanned("homebrew-refusals");
        let ghidra = find(&scan, Kind::Formula, "ghidra").clone();
        let renamed = |name: &str| BrewItem {
            name: name.to_string(),
            ..ghidra.clone()
        };
        for name in [
            "ghidra; rm -rf ~",
            "-force",
            "--ignore-dependencies",
            "Ghidra",
            "ghidra name",
            "",
            "ghidra\n",
        ] {
            let refusal = uninstall_commands(&scan.items, &[renamed(name)]).unwrap_err();
            assert!(
                refusal.0.contains("is not a Homebrew name"),
                "{name:?}: {refusal:?}"
            );
        }
        let refusal = uninstall_commands(&scan.items, &[renamed("not-scanned")]).unwrap_err();
        assert!(refusal.0.contains("was not in the last scan"));
        for (kind, name) in [
            (Kind::Formula, "git"),
            (Kind::Formula, "gnupg"),
            (Kind::Formula, "python@3.14"),
            (Kind::Tap, "homebrew/cask"),
            (Kind::Cask, "protonvpn"),
        ] {
            let mut item = find(&scan, kind, name).clone();
            item.protected = None;
            let refusal = uninstall_commands(&scan.items, &[ghidra.clone(), item]).unwrap_err();
            assert!(refusal.0.contains("is protected"), "{name}: {refusal:?}");
        }
        let mut tampered = scan.clone();
        let index = tampered
            .items
            .iter()
            .position(|item| item.name == "ghidra")
            .unwrap();
        tampered.items[index].name = "gnupg".to_string();
        tampered.items[index].protected = None;
        let mut gnupg = ghidra.clone();
        gnupg.name = "gnupg".to_string();
        gnupg.protected = None;
        assert!(uninstall_commands(&tampered.items, &[gnupg]).is_err());
        assert!(uninstall_commands(&scan.items, &[]).is_err());
    }

    #[test]
    fn uninstall_skips_an_item_that_gained_a_dependent_and_runs_the_rest() {
        let (base, brew, scan) = scanned("homebrew-run");
        let chosen = [
            find(&scan, Kind::Formula, "ghidra").clone(),
            find(&scan, Kind::Formula, "opencode-v2").clone(),
            find(&scan, Kind::Cask, "obsidian").clone(),
            find(&scan, Kind::Cleanup, "Old versions and downloads").clone(),
        ];
        let mut gained: Value = serde_json::from_str(&fixture("info.json")).unwrap();
        gained["formulae"][0]["dependencies"]
            .as_array_mut()
            .unwrap()
            .push(Value::from("ghidra"));
        assert_eq!(gained["formulae"][0]["name"], "bat");
        brew.set_info(&gained);
        let mut brew = brew;
        brew.fail = vec!["uninstall --cask -- obsidian".to_string()];
        let report = run_uninstall(&brew, &scan.items, &chosen, &roots(&base));
        assert_eq!(report.refused.len(), 1, "{:?}", report.refused);
        assert!(report.refused[0].starts_with("ghidra was skipped. Needed by"));
        assert_eq!(
            brew.changes(),
            [
                args(&["uninstall", "--formula", "--", "opencode-v2"]),
                args(&["uninstall", "--cask", "--", "obsidian"]),
                args(&["cleanup"]),
            ],
            "a failed command does not stop the next"
        );
        let commands: Vec<(&str, bool, &str)> = report
            .ran
            .iter()
            .map(|record| {
                (
                    record.command.as_str(),
                    record.success,
                    record.status.as_str(),
                )
            })
            .collect();
        assert_eq!(
            commands,
            [
                ("brew uninstall --formula -- opencode-v2", true, "exit 0"),
                ("brew uninstall --cask -- obsidian", false, "exit 1"),
                ("brew cleanup", true, "exit 0"),
            ]
        );
        assert_eq!(report.ran[1].output, ["Error: fake failure"]);
        assert_eq!(
            report.bytes,
            find(&scan, Kind::Formula, "opencode-v2").bytes
                + find(&scan, Kind::Cleanup, "Old versions and downloads").bytes
        );
    }

    #[test]
    fn uninstall_runs_nothing_when_the_check_cannot_be_repeated() {
        let (base, brew, scan) = scanned("homebrew-run-unreadable");
        let roots = roots(&base);
        let mut brew = brew;
        brew.fail = vec!["info --json=v2 --installed".to_string()];
        let chosen = [find(&scan, Kind::Formula, "ghidra").clone()];
        let report = run_uninstall(&brew, &scan.items, &chosen, &roots);
        assert_eq!(report.ran, Vec::new());
        assert!(report.refused[0].contains("could not be checked again"));
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());

        let refused = run_uninstall(
            &brew,
            &scan.items,
            &[find(&scan, Kind::Formula, "git").clone()],
            &roots,
        );
        assert!(refused.refused[0].contains("is protected"));
        assert!(brew.calls().iter().all(|call| call[0] != "uninstall"));
    }

    #[test]
    fn brew_is_found_only_where_it_is_installed() {
        let base = scratch("homebrew-find");
        let missing = [base.join("none/brew"), base.join("also-none/brew")];
        assert_eq!(find_brew_in(&missing), None);
        fs::create_dir_all(base.join("bin")).unwrap();
        fs::write(base.join("bin/brew"), "").unwrap();
        let found = [base.join("none/brew"), base.join("bin/brew")];
        assert_eq!(find_brew_in(&found), Some(base.join("bin/brew")));
        assert!(is_valid_name(Kind::Formula, "node@22"));
        assert!(is_valid_name(Kind::Tap, "anomalyco/tap"));
        assert!(is_valid_name(Kind::Formula, "libxml++3"));
    }

    fn edited(edit: impl FnOnce(&mut Value)) -> Value {
        let mut info: Value = serde_json::from_str(&fixture("info.json")).unwrap();
        edit(&mut info);
        info
    }

    fn entry<'a>(info: &'a mut Value, list: &str, key: &str, name: &str) -> &'a mut Value {
        info[list]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|entry| entry[key] == name)
            .unwrap_or_else(|| panic!("{name} not in the fixture"))
    }

    fn formula<'a>(info: &'a mut Value, name: &str) -> &'a mut Value {
        entry(info, "formulae", "name", name)
    }

    fn cask<'a>(info: &'a mut Value, token: &str) -> &'a mut Value {
        entry(info, "casks", "token", token)
    }

    fn scanned_with(name: &str, info: &Value) -> (PathBuf, FakeBrew, HomebrewScan) {
        let base = scratch(name);
        build(&base);
        let brew = FakeBrew::new(&base);
        brew.set_info(info);
        let scan = scan_homebrew(&brew, &roots(&base), &Control::default());
        (base, brew, scan)
    }

    fn reason<'a>(scan: &'a HomebrewScan, kind: Kind, name: &str) -> Option<&'a str> {
        find(scan, kind, name).protected.as_deref()
    }

    #[test]
    fn every_brew_command_turns_off_autoremove_and_developer_mode() {
        for arguments in [
            args(&["info", "--json=v2", "--installed"]),
            args(&["uninstall", "--formula", "--", "ghidra"]),
            args(&["uninstall", "--cask", "--", "obsidian"]),
            args(&["untap", "--", "exoscale/tap"]),
            args(&["cleanup"]),
        ] {
            let command = brew_command(Path::new("/opt/homebrew/bin/brew"), None, &arguments);
            let envs: Vec<(String, Option<String>)> = command
                .get_envs()
                .map(|(key, value)| {
                    (
                        key.to_string_lossy().into_owned(),
                        value.map(|value| value.to_string_lossy().into_owned()),
                    )
                })
                .collect();
            assert!(envs.contains(&("HOMEBREW_NO_AUTOREMOVE".to_string(), Some("1".to_string()))));
            for (key, value) in [
                ("HOMEBREW_NO_AUTO_UPDATE", "1"),
                ("HOMEBREW_NO_ANALYTICS", "1"),
                ("HOMEBREW_NO_INSTALL_CLEANUP", "1"),
                ("HOMEBREW_NO_AUTOREMOVE", "1"),
            ] {
                assert!(
                    envs.contains(&(key.to_string(), Some(value.to_string()))),
                    "{key}"
                );
            }
            assert!(!envs
                .iter()
                .any(|(key, value)| key == "HOMEBREW_DEVELOPER" && value.is_some()));
            assert!(!envs.iter().any(|(key, _)| key == "SUDO_ASKPASS"));
            let passed: Vec<String> = command
                .get_args()
                .map(|arg| arg.to_string_lossy().into_owned())
                .collect();
            assert_eq!(passed, arguments);
        }
    }

    #[test]
    fn sudo_gets_the_askpass_program_only_when_one_is_set() {
        let askpass = Path::new("/Applications/Dasypus.app/Contents/MacOS/Dasypus");
        let command = brew_command(
            Path::new("/opt/homebrew/bin/brew"),
            Some(askpass),
            &["uninstall".to_string()],
        );
        let value = command
            .get_envs()
            .find(|(key, _)| *key == "SUDO_ASKPASS")
            .and_then(|(_, value)| value);
        assert_eq!(value, Some(askpass.as_os_str()));

        let brew = SystemBrew {
            path: PathBuf::from("/opt/homebrew/bin/brew"),
            askpass: None,
        }
        .with_askpass(askpass.to_path_buf());
        assert_eq!(brew.askpass.as_deref(), Some(askpass));
    }

    fn fake_osascript(name: &str, body: &str) -> PathBuf {
        let script = scratch(name).join("osascript");
        fs::write(&script, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    #[test]
    fn the_password_comes_back_without_the_newline_and_the_reason_is_an_argument() {
        assert!(!PASSWORD_REASON.contains('\''));
        let script = fake_osascript(
            "askpass-typed",
            &format!(
                "[ $# = 7 ] && [ \"$1\" = -e ] && [ \"$2\" = 'on run argv' ] && [ \"$7\" = '{PASSWORD_REASON}' ] && printf 'pa ss\\n'"
            ),
        );
        assert_eq!(ask_password(&script), Ok("pa ss".to_string()));
        let wrong = fake_osascript("askpass-wrong", "[ \"$7\" = 'other' ] && printf 'x\\n'");
        assert!(ask_password(&wrong).is_err());
    }

    #[test]
    fn a_cancelled_or_missing_dialog_gives_no_password() {
        let cancelled = fake_osascript("askpass-cancel", "echo 'User canceled.' >&2; exit 1");
        assert!(ask_password(&cancelled)
            .unwrap_err()
            .contains("No password was given"));
        let missing = ask_password(Path::new("/nonexistent/osascript")).unwrap_err();
        assert!(
            missing.starts_with("/nonexistent/osascript did not start"),
            "{missing}"
        );
    }

    #[test]
    fn a_brew_env_file_that_could_override_the_settings_stops_brew() {
        for text in [
            "HOMEBREW_NO_AUTOREMOVE=0",
            "HOMEBREW_NO_AUTOREMOVE=",
            "HOMEBREW_NO_AUTOREMOVE=False",
            "HOMEBREW_NO_AUTOREMOVE=off",
            "  HOMEBREW_NO_AUTOREMOVE=nil  ",
            "HOMEBREW_NO_ANALYTICS=1\nHOMEBREW_DEVELOPER=1",
        ] {
            assert!(env_file_override(text).is_some(), "{text:?}");
        }
        for text in [
            "HOMEBREW_NO_AUTOREMOVE=1",
            "HOMEBREW_DEVELOPER=",
            "# HOMEBREW_DEVELOPER=1",
            "HOMEBREW_NO_ANALYTICS=0",
            "",
        ] {
            assert_eq!(env_file_override(text), None, "{text:?}");
        }

        let base = scratch("homebrew-env-file");
        let file = base.join("etc/homebrew/brew.env");
        assert_eq!(env_file_problem(std::slice::from_ref(&file)), None);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "HOMEBREW_DEVELOPER=1\n").unwrap();
        let problem = env_file_problem(std::slice::from_ref(&file)).unwrap();
        assert!(problem.contains("sets HOMEBREW_DEVELOPER"), "{problem}");

        fs::create_dir_all(base.join("bin")).unwrap();
        fs::write(base.join("bin/brew"), "").unwrap();
        let brew = SystemBrew {
            path: base.join("bin/brew"),
            askpass: None,
        };
        assert!(brew_env_files(brew.path()).contains(&file));
        let output = brew.run(&args(&["--version"]));
        assert!(!output.success);
        assert_eq!(output.code, None);
        assert!(
            output.stderr.starts_with("brew was not run: ")
                && output.stderr.contains(&file.display().to_string()),
            "{}",
            output.stderr
        );
    }

    #[test]
    fn cleanup_is_not_offered_when_its_dry_run_would_autoremove() {
        let base = scratch("homebrew-cleanup-autoremove");
        build(&base);
        let brew = FakeBrew::new(&base);
        let before = scan_homebrew(&brew, &roots(&base), &Control::default());
        let cleanup = find(&before, Kind::Cleanup, "Old versions and downloads").clone();
        *brew.cleanup.lock().unwrap() = format!(
            "{}==> Would autoremove 1 unneeded formula:\nlibassuan\n",
            fixture("cleanup.txt")
        );
        let scan = scan_homebrew(&brew, &roots(&base), &Control::default());
        assert!(names(&scan, Group::Cleanup).is_empty());
        assert!(
            scan.errors.iter().any(|error| error.contains("autoremove")),
            "{:?}",
            scan.errors
        );
        let refusal = uninstall_commands(&scan.items, &[cleanup]).unwrap_err();
        assert!(refusal.0.contains("was not in the last scan"));
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn an_unreadable_install_receipt_keeps_everything_from_being_offered() {
        let cases: [(&str, Option<&str>, &str); 5] = [
            (
                "legacy/1.0",
                Some(r#"{"source":{"tap":"homebrew/core"},"runtime_dependencies":null}"#),
                "no runtime dependency list",
            ),
            (
                "legacy/1.0",
                Some(r#"{"source":{},"runtime_dependencies":[]}"#),
                "does not name a tap",
            ),
            (
                "legacy/1.0",
                Some(
                    r#"{"source":{"tap":"homebrew/core"},"runtime_dependencies":[{"version":"1"}]}"#,
                ),
                "a dependency without a name",
            ),
            (
                "opencode/2.0.0",
                Some("not json"),
                "for version 2.0.0, its install receipt could not be parsed",
            ),
            ("legacy/1.0", None, "its install receipt could not be read"),
        ];
        for (keg, receipt, expected) in cases {
            let base = scratch("homebrew-receipt-unreadable");
            build(&base);
            let folder = base.join("Cellar").join(keg);
            fs::create_dir_all(&folder).unwrap();
            if let Some(receipt) = receipt {
                fs::write(folder.join("INSTALL_RECEIPT.json"), receipt).unwrap();
            }
            let scan = scan_homebrew(&FakeBrew::new(&base), &roots(&base), &Control::default());
            assert!(
                scan.errors.iter().any(|error| error.contains(expected)),
                "{expected}: {:?}",
                scan.errors
            );
            for (kind, name) in [
                (Kind::Formula, "ghidra"),
                (Kind::Cask, "obsidian"),
                (Kind::Tap, "exoscale/tap"),
            ] {
                assert_eq!(reason(&scan, kind, name), Some(INCOMPLETE_REASON), "{name}");
            }
        }

        let base = scratch("homebrew-receipt-readable");
        build(&base);
        let folder = base.join("Cellar/legacy/1.0");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("INSTALL_RECEIPT.json"),
            r#"{"source":{"tap":"homebrew/core"},"runtime_dependencies":[{"full_name":"ghidra"}]}"#,
        )
        .unwrap();
        let scan = scan_homebrew(&FakeBrew::new(&base), &roots(&base), &Control::default());
        assert!(scan.errors.is_empty(), "{:?}", scan.errors);
        assert_eq!(
            reason(&scan, Kind::Formula, "ghidra"),
            Some("Needed by legacy.")
        );
        assert_eq!(reason(&scan, Kind::Cask, "obsidian"), None);
    }

    #[test]
    fn info_without_runtime_dependencies_pinned_state_or_tap_fails_closed() {
        for expected in [
            "runtime dependency list",
            "whether ghidra is pinned",
            "which tap crush comes from",
        ] {
            let info = edited(|info| match expected {
                "runtime dependency list" => {
                    formula(info, "bat")["installed"][0]["runtime_dependencies"] = Value::Null;
                }
                "whether ghidra is pinned" => {
                    formula(info, "ghidra")
                        .as_object_mut()
                        .unwrap()
                        .remove("pinned");
                }
                _ => formula(info, "crush")["tap"] = Value::Null,
            });
            let (_, _, scan) = scanned_with("homebrew-info-incomplete", &info);
            assert!(
                scan.errors.iter().any(|error| error.contains(expected)),
                "{expected}: {:?}",
                scan.errors
            );
            assert!(find(&scan, Kind::Formula, "ghidra").protected.is_some());
            assert!(find(&scan, Kind::Cask, "obsidian").protected.is_some());
        }
    }

    #[test]
    fn a_stub_cask_without_a_download_keeps_everything_from_being_offered() {
        let info = edited(|info| {
            let stub = cask(info, "obsidian");
            stub["url"] = Value::Null;
            stub["artifacts"] = Value::Array(Vec::new());
            stub["depends_on"] = serde_json::json!({});
        });
        let (_, _, scan) = scanned_with("homebrew-stub-cask", &info);
        assert!(
            scan.errors
                .iter()
                .any(|error| error.contains("obsidian without a download")),
            "{:?}",
            scan.errors
        );
        assert!(!names(&scan, Group::CasksWithoutApp).contains(&"obsidian"));
        for (kind, name) in [
            (Kind::Formula, "ghidra"),
            (Kind::Formula, "opencode-v2"),
            (Kind::Tap, "exoscale/tap"),
        ] {
            assert_eq!(reason(&scan, kind, name), Some(INCOMPLETE_REASON), "{name}");
        }
    }

    #[test]
    fn names_are_checked_for_their_kind() {
        for (kind, name, valid) in [
            (Kind::Formula, "ghidra", true),
            (Kind::Formula, "python@3.14", true),
            (Kind::Formula, "-ghidra", false),
            (Kind::Formula, "--force", false),
            (Kind::Formula, "homebrew/core/gnupg", false),
            (Kind::Formula, "gnupg/x", false),
            (Kind::Formula, "local.rb", false),
            (Kind::Formula, "a..b", false),
            (Kind::Formula, "..", false),
            (Kind::Formula, ".hidden", false),
            (Kind::Cask, "brave-browser", true),
            (Kind::Cask, "-brave", false),
            (Kind::Cask, "homebrew/cask/protonvpn", false),
            (Kind::Tap, "exoscale/tap", true),
            (Kind::Tap, "exoscale", false),
            (Kind::Tap, "a/b/c", false),
            (Kind::Tap, "-a/b", false),
            (Kind::Tap, "a/-b", false),
            (Kind::Tap, "../b", false),
            (Kind::Tap, "a/..b", false),
            (Kind::Tap, "a/", false),
            (Kind::Tap, "/b", false),
        ] {
            assert_eq!(is_valid_name(kind, name), valid, "{kind:?} {name}");
        }
        for (tap, normal) in [
            ("Homebrew/homebrew-core", "homebrew/core"),
            ("homebrew/homebrew", "homebrew/core"),
            ("linuxbrew/core", "homebrew/core"),
            ("homebrew/homebrew-cask", "homebrew/cask"),
            ("exoscale/homebrew-tap", "exoscale/tap"),
            ("exoscale/tap", "exoscale/tap"),
        ] {
            assert_eq!(normalized_tap(tap), normal, "{tap}");
        }
        for tap in [
            "homebrew/homebrew-core",
            "homebrew/homebrew-cask",
            "linuxbrew/core",
        ] {
            assert!(is_on_protected_list(Kind::Tap, tap), "{tap}");
        }
        assert!(is_on_protected_list(Kind::Formula, "homebrew/core/gnupg"));

        let (_, brew, scan) = scanned("homebrew-names");
        let ghidra = find(&scan, Kind::Formula, "ghidra").clone();
        for (kind, name) in [
            (Kind::Formula, "-ghidra"),
            (Kind::Formula, "homebrew/core/gnupg"),
            (Kind::Cask, "homebrew/cask/protonvpn"),
            (Kind::Tap, "-exoscale/tap"),
        ] {
            let item = BrewItem {
                kind,
                name: name.to_string(),
                ..ghidra.clone()
            };
            let refusal = uninstall_commands(&scan.items, &[item]).unwrap_err();
            assert!(refusal.0.contains("is not a Homebrew name"), "{name}");
        }
        let inventory = parse_info(&fixture("info.json")).unwrap();
        assert!(inventory
            .protection(Kind::Formula, "homebrew/core/libassuan")
            .is_some());
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn every_removal_puts_a_double_dash_before_the_name() {
        let (_, _, scan) = scanned("homebrew-double-dash");
        for item in scan.items.iter().filter(|item| item.kind != Kind::Cleanup) {
            let command = item.command();
            assert_eq!(command[command.len() - 2], "--", "{command:?}");
            assert_eq!(command[command.len() - 1], item.name);
        }
    }

    #[test]
    fn a_cask_whose_app_came_back_is_not_uninstalled() {
        let (base, brew, scan) = scanned("homebrew-app-back");
        let obsidian = find(&scan, Kind::Cask, "obsidian").clone();
        assert_eq!(obsidian.protected, None);
        fs::create_dir_all(base.join("apps/Obsidian.app")).unwrap();
        let report = run_uninstall(&brew, &scan.items, &[obsidian], &roots(&base));
        assert_eq!(
            report.refused,
            ["obsidian was skipped. Its app is in place now."]
        );
        assert_eq!(report.ran, Vec::new());
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
        assert!(base.join("Caskroom/obsidian").exists());
    }

    #[test]
    fn a_cask_app_in_its_recorded_folder_counts_as_present() {
        let info = edited(|info| {
            cask(info, "obsidian")["artifacts"][0]["target"] =
                Value::from("/Applications/Utilities/Obsidian.app");
        });
        let (base, _, scan) = scanned_with("homebrew-app-target", &info);
        assert!(names(&scan, Group::CasksWithoutApp).contains(&"obsidian"));
        fs::create_dir_all(base.join("apps/Utilities/Obsidian.app")).unwrap();
        let brew = FakeBrew::new(&base);
        brew.set_info(&info);
        let scan = scan_homebrew(&brew, &roots(&base), &Control::default());
        assert!(!names(&scan, Group::CasksWithoutApp).contains(&"obsidian"));
    }

    #[test]
    fn an_unreadable_folder_counts_as_present_and_fails_closed() {
        let base = scratch("homebrew-unreadable-folder");
        build(&base);
        let locked = base.join("locked-apps");
        fs::create_dir_all(&locked).unwrap();
        let keg = base.join("Cellar/legacy");
        fs::create_dir_all(keg.join("1.0")).unwrap();
        let mut roots = roots(&base);
        roots.app_folders.push(locked.clone());
        for folder in [&locked, &keg] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let scan = scan_homebrew(&FakeBrew::new(&base), &roots, &Control::default());
        for folder in [&locked, &keg] {
            fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert!(
            names(&scan, Group::CasksWithoutApp).is_empty(),
            "an app folder that cannot be read may hold the app"
        );
        assert!(
            scan.errors
                .iter()
                .any(|error| error.contains("legacy is in the Cellar")
                    && error.contains("its folder could not be read")),
            "{:?}",
            scan.errors
        );
        assert_eq!(
            reason(&scan, Kind::Formula, "ghidra"),
            Some(INCOMPLETE_REASON)
        );
    }

    #[test]
    fn a_pinned_item_is_protected_at_scan_and_at_run() {
        let info = edited(|info| {
            formula(info, "ghidra")["pinned"] = Value::Bool(true);
            cask(info, "obsidian")["pinned"] = Value::Bool(true);
        });
        let (_, _, scan) = scanned_with("homebrew-pinned", &info);
        assert_eq!(
            reason(&scan, Kind::Formula, "ghidra"),
            Some("Pinned in Homebrew.")
        );
        assert_eq!(
            reason(&scan, Kind::Cask, "obsidian"),
            Some("Pinned in Homebrew.")
        );

        let (base, brew, scan) = scanned("homebrew-pinned-later");
        let ghidra = find(&scan, Kind::Formula, "ghidra").clone();
        assert_eq!(ghidra.protected, None);
        brew.set_info(&info);
        let report = run_uninstall(&brew, &scan.items, &[ghidra], &roots(&base));
        assert_eq!(report.refused, ["ghidra was skipped. Pinned in Homebrew."]);
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_removal_counts_only_when_the_folder_is_gone() {
        let (base, brew, scan) = scanned("homebrew-post-check");
        let chosen = [
            find(&scan, Kind::Formula, "ghidra").clone(),
            find(&scan, Kind::Formula, "opencode-v2").clone(),
            find(&scan, Kind::Cask, "obsidian").clone(),
            find(&scan, Kind::Tap, "exoscale/tap").clone(),
        ];
        let mut brew = brew;
        brew.inert = vec![
            "uninstall --formula -- ghidra".to_string(),
            "uninstall --cask -- obsidian".to_string(),
            "untap -- exoscale/tap".to_string(),
        ];
        let report = run_uninstall(&brew, &scan.items, &chosen, &roots(&base));
        assert!(report.refused.is_empty(), "{:?}", report.refused);
        let outcome: Vec<(bool, String)> = report
            .ran
            .iter()
            .map(|record| (record.success, record.status.clone()))
            .collect();
        let still =
            |path: &str| format!("exit 0, but {} is still there", base.join(path).display());
        assert_eq!(
            outcome,
            [
                (false, still("Cellar/ghidra")),
                (true, "exit 0".to_string()),
                (false, still("Caskroom/obsidian")),
                (false, still("repo/Library/Taps/exoscale/homebrew-tap")),
            ]
        );
        assert_eq!(
            report.bytes,
            find(&scan, Kind::Formula, "opencode-v2").bytes
        );
        assert!(base.join("removed/Cellar/opencode-v2/1.0/payload").exists());
        assert!(base.join("Cellar/ghidra/1.0/payload").exists());
    }

    #[test]
    fn other_names_of_an_item_count_for_protection_and_dependents() {
        let info = edited(|info| {
            formula(info, "ghidra")["aliases"] = serde_json::json!(["python@3"]);
            formula(info, "bat")["oldnames"] = serde_json::json!(["old-bat"]);
            cask(info, "obsidian")["old_tokens"] = serde_json::json!(["obsidian-old"]);
            cask(info, "brave-browser")["depends_on"] =
                serde_json::json!({"cask": ["obsidian-old"]});
        });
        let base = scratch("homebrew-other-names");
        build(&base);
        let folder = base.join("Cellar/legacy/1.0");
        fs::create_dir_all(&folder).unwrap();
        fs::write(
            folder.join("INSTALL_RECEIPT.json"),
            r#"{"source":{"tap":"homebrew/core"},"runtime_dependencies":[{"full_name":"old-bat"}]}"#,
        )
        .unwrap();
        let brew = FakeBrew::new(&base);
        brew.set_info(&info);
        let scan = scan_homebrew(&brew, &roots(&base), &Control::default());
        assert!(scan.errors.is_empty(), "{:?}", scan.errors);
        assert_eq!(reason(&scan, Kind::Formula, "ghidra"), Some(LIST_REASON));
        assert_eq!(
            reason(&scan, Kind::Cask, "obsidian"),
            Some("Needed by brave-browser (cask).")
        );
        let inventory = parse_info(&brew.info()).unwrap();
        assert!(inventory.dependents(Kind::Formula, "bat").is_empty());
        let mut with_receipt = inventory;
        add_unlisted_kegs(&mut with_receipt, &base.join("Cellar"));
        assert_eq!(
            with_receipt.protection(Kind::Formula, "bat").as_deref(),
            Some("Needed by legacy.")
        );
    }

    #[test]
    fn a_build_dependency_of_a_formula_built_from_source_is_not_offered() {
        let built = edited(|info| {
            let bat = formula(info, "bat");
            bat["installed"][0]["poured_from_bottle"] = Value::Bool(false);
            bat["build_dependencies"] = serde_json::json!(["ghidra"]);
        });
        let (_, _, scan) = scanned_with("homebrew-build-deps", &built);
        assert_eq!(
            reason(&scan, Kind::Formula, "ghidra"),
            Some("Needed by bat.")
        );

        let poured = edited(|info| {
            formula(info, "bat")["build_dependencies"] = serde_json::json!(["ghidra"]);
        });
        let (_, _, scan) = scanned_with("homebrew-build-deps-bottle", &poured);
        assert_eq!(reason(&scan, Kind::Formula, "ghidra"), None);
    }

    #[test]
    fn an_item_that_comes_from_another_tap_by_run_time_is_refused() {
        let (base, brew, scan) = scanned("homebrew-tap-changed");
        let ghidra = find(&scan, Kind::Formula, "ghidra").clone();
        assert_eq!(ghidra.tap.as_deref(), Some("homebrew/core"));
        brew.set_info(&edited(|info| {
            formula(info, "ghidra")["tap"] = Value::from("someone/tap");
        }));
        let report = run_uninstall(&brew, &scan.items, &[ghidra], &roots(&base));
        assert_eq!(
            report.refused,
            ["ghidra was skipped. It came from homebrew/core at scan time and comes from someone/tap now."]
        );
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());

        let gone = edited(|info| {
            info["formulae"]
                .as_array_mut()
                .unwrap()
                .retain(|formula| formula["name"] != "opencode-v2");
        });
        brew.set_info(&gone);
        let report = run_uninstall(
            &brew,
            &scan.items,
            &[find(&scan, Kind::Formula, "opencode-v2").clone()],
            &roots(&base),
        );
        assert_eq!(report.refused.len(), 1, "{:?}", report.refused);
        assert!(report.refused[0].starts_with("opencode-v2 was skipped."));
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_cask_whose_uninstall_steps_changed_after_the_scan_is_refused() {
        let (base, brew, scan) = scanned("homebrew-steps-changed");
        let obsidian = find(&scan, Kind::Cask, "obsidian").clone();
        brew.set_info(&edited(|info| {
            cask(info, "obsidian")["artifacts"]
                .as_array_mut()
                .unwrap()
                .push(serde_json::json!({ "uninstall": [{ "pkgutil": "com.vendor.*" }] }));
        }));
        let report = run_uninstall(&brew, &scan.items, &[obsidian], &roots(&base));
        assert_eq!(
            report.refused,
            ["obsidian was skipped. What its uninstall does changed since the scan."]
        );
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_tap_that_adds_brew_commands_is_not_offered() {
        let base = scratch("homebrew-tap-commands");
        build(&base);
        let commands = base.join("repo/Library/Taps/exoscale/homebrew-tap/cmd");
        fs::create_dir_all(&commands).unwrap();
        fs::write(commands.join("brew-sync.rb"), "").unwrap();
        let scan = scan_homebrew(&FakeBrew::new(&base), &roots(&base), &Control::default());
        assert!(!names(&scan, Group::UnusedTaps).contains(&"exoscale/tap"));

        let (base, brew, scan) = scanned("homebrew-tap-commands-later");
        let tap = find(&scan, Kind::Tap, "exoscale/tap").clone();
        let commands = base.join("repo/Library/Taps/exoscale/homebrew-tap/cmd");
        fs::create_dir_all(&commands).unwrap();
        fs::write(commands.join("brew-sync.rb"), "").unwrap();
        let report = run_uninstall(&brew, &scan.items, &[tap], &roots(&base));
        assert_eq!(
            report.refused,
            ["exoscale/tap was skipped. The tap adds brew commands."]
        );
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn a_scan_reads_taps_leaves_and_cleanup_before_what_is_installed() {
        let (_, brew, _) = scanned("homebrew-scan-order");
        assert_eq!(
            brew.calls()[..4],
            [
                args(&["tap"]),
                args(&["leaves"]),
                args(&["cleanup", "--dry-run"]),
                args(&["info", "--json=v2", "--installed"]),
            ]
        );
    }

    #[test]
    fn what_is_installed_is_read_again_before_every_item() {
        let (base, brew, scan) = scanned("homebrew-read-each");
        let chosen = [
            find(&scan, Kind::Formula, "ghidra").clone(),
            find(&scan, Kind::Cask, "obsidian").clone(),
            find(&scan, Kind::Cleanup, "Old versions and downloads").clone(),
        ];
        let before = brew.calls().len();
        let report = run_uninstall(&brew, &scan.items, &chosen, &roots(&base));
        assert!(report.refused.is_empty(), "{:?}", report.refused);
        let info = args(&["info", "--json=v2", "--installed"]);
        let run: Vec<Vec<String>> = brew.calls()[before..]
            .iter()
            .filter(|call| **call == info || brew.changes().contains(call))
            .cloned()
            .collect();
        assert_eq!(
            run,
            [
                info.clone(),
                args(&["uninstall", "--formula", "--", "ghidra"]),
                info.clone(),
                args(&["uninstall", "--cask", "--", "obsidian"]),
                info.clone(),
                args(&["cleanup"]),
            ]
        );

        let (base, brew, scan) = scanned("homebrew-cleanup-unchecked");
        let mut brew = brew;
        brew.fail = vec!["info --json=v2 --installed".to_string()];
        let report = run_uninstall(
            &brew,
            &scan.items,
            &[find(&scan, Kind::Cleanup, "Old versions and downloads").clone()],
            &roots(&base),
        );
        assert_eq!(report.ran, Vec::new());
        assert!(report.refused[0].contains("could not be checked again"));
        assert_eq!(brew.changes(), Vec::<Vec<String>>::new());
    }

    #[test]
    fn brew_runs_with_a_cleared_environment() {
        let base = scratch("homebrew-env-clear");
        fs::create_dir_all(base.join("bin")).unwrap();
        let script = base.join("bin/brew");
        fs::write(&script, "#!/bin/sh\n/usr/bin/env\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let brew = SystemBrew {
            path: script,
            askpass: None,
        };
        let output = brew.run(&args(&["--version"]));
        assert!(output.success, "{}", output.stderr);
        let asked = brew
            .with_askpass(PathBuf::from(
                "/Applications/Dasypus.app/Contents/MacOS/Dasypus",
            ))
            .run(&args(&["--version"]));
        assert!(asked
            .stdout
            .lines()
            .any(|line| line == "SUDO_ASKPASS=/Applications/Dasypus.app/Contents/MacOS/Dasypus"));
        let keys: Vec<&str> = output
            .stdout
            .lines()
            .filter_map(|line| line.split_once('=').map(|(key, _)| key))
            .collect();
        let allowed = [
            "HOME",
            "USER",
            "LANG",
            "LC_ALL",
            "TMPDIR",
            "PATH",
            "PWD",
            "SHLVL",
            "_",
            "OLDPWD",
            "__CF_USER_TEXT_ENCODING",
        ];
        for key in &keys {
            assert!(
                allowed.contains(key) || key.starts_with("HOMEBREW_"),
                "{key} reached brew"
            );
        }
        for (key, value) in BREW_ENV {
            assert!(
                output
                    .stdout
                    .lines()
                    .any(|line| line == format!("{key}={value}")),
                "{key}"
            );
        }
        assert!(!keys.contains(&"HOMEBREW_DEVELOPER"));
        let path = output
            .stdout
            .lines()
            .find_map(|line| line.strip_prefix("PATH="))
            .unwrap();
        assert_eq!(
            path,
            "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/bin:/bin:/usr/sbin:/sbin"
        );
    }

    fn cask_with_uninstall(stanza: Value) -> (HomebrewScan, Vec<String>) {
        let mut info = edited(|_| {});
        cask(&mut info, "obsidian")["artifacts"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!({ "uninstall": [stanza] }));
        let (_base, _brew, scan) = scanned_with("homebrew-uninstall-stanza", &info);
        let errors = scan.errors.clone();
        (scan, errors)
    }

    #[test]
    fn a_cask_without_an_uninstall_stanza_stays_tickable() {
        let (_base, _brew, scan) = scanned("homebrew-no-stanza");
        assert_eq!(reason(&scan, Kind::Cask, "obsidian"), None);
        assert!(find(&scan, Kind::Cask, "obsidian")
            .uninstall_steps
            .is_empty());
        let (scan, errors) = cask_with_uninstall(serde_json::json!({}));
        assert_eq!(errors, Vec::<String>::new());
        assert_eq!(reason(&scan, Kind::Cask, "obsidian"), None);
    }

    #[test]
    fn quit_and_pkgutil_stay_tickable() {
        let (scan, _) = cask_with_uninstall(serde_json::json!({
            "quit": "com.vendor.app",
            "pkgutil": "com.vendor.*",
            "launchctl": ["com.vendor.helper"],
            "login_item": "Vendor"
        }));
        assert_eq!(reason(&scan, Kind::Cask, "obsidian"), None);
        let mut steps = find(&scan, Kind::Cask, "obsidian").uninstall_steps.clone();
        steps.sort();
        assert_eq!(
            steps,
            [
                "quits com.vendor.app",
                "removes login item Vendor",
                "removes package receipts com.vendor.*",
                "unloads launch job com.vendor.helper",
            ]
        );
    }

    #[test]
    fn script_signal_kext_and_unknown_directives_refuse_the_cask() {
        for stanza in [
            serde_json::json!({ "script": { "executable": "/x/uninstall" } }),
            serde_json::json!({ "early_script": { "executable": "/x/uninstall" } }),
            serde_json::json!({ "signal": ["TERM", "com.vendor.app"] }),
            serde_json::json!({ "kext": "com.vendor.kext" }),
            serde_json::json!({ "frobnicate": "yes" }),
        ] {
            let (scan, _) = cask_with_uninstall(stanza.clone());
            assert!(
                reason(&scan, Kind::Cask, "obsidian").is_some(),
                "{stanza} must not be tickable"
            );
        }
    }

    #[test]
    fn delete_outside_the_caskroom_and_its_app_refuses_the_cask() {
        for stanza in [
            serde_json::json!({ "delete": ["/Library/Vendor/helper"] }),
            serde_json::json!({ "trash": "/Applications/Other.app" }),
            serde_json::json!({ "rmdir": "~/Library/Vendor" }),
            serde_json::json!({ "delete": "/Applications/Obsidian.app/../Other.app" }),
            serde_json::json!({ "delete": { "odd": 1 } }),
        ] {
            let (scan, _) = cask_with_uninstall(stanza.clone());
            assert!(
                reason(&scan, Kind::Cask, "obsidian").is_some(),
                "{stanza} must not be tickable"
            );
        }
        let stanza = serde_json::json!({ "trash": ["/opt/homebrew/Caskroom/obsidian/1.15.0/x"] });
        let (scan, _) = cask_with_uninstall(stanza.clone());
        assert_eq!(reason(&scan, Kind::Cask, "obsidian"), None, "{stanza}");
        let apps = vec!["Obsidian.app".to_string()];
        for own in [
            "/Applications/Obsidian.app",
            "/Applications/Obsidian.app/Contents/x",
            "/usr/local/Caskroom/obsidian/1.0",
        ] {
            assert!(path_is_own(own, "obsidian", &apps), "{own}");
        }
        for other in [
            "/Applications/Other.app",
            "/Applications/Obsidian.app/../Other.app",
            "/opt/homebrew/Caskroom/other/1.0",
            "/opt/homebrew/Caskroom/*",
            "Obsidian.app",
            "~/Applications/Obsidian.app",
        ] {
            assert!(!path_is_own(other, "obsidian", &apps), "{other}");
        }
    }

    #[test]
    fn a_malformed_uninstall_artifact_refuses_without_panicking() {
        for artifact in [
            serde_json::json!({ "uninstall": "script" }),
            serde_json::json!({ "uninstall": [7] }),
            serde_json::json!({ "uninstall": [{ "quit": { "a": 1 } }] }),
            serde_json::json!({ "uninstall": null }),
        ] {
            let mut info = edited(|_| {});
            cask(&mut info, "obsidian")["artifacts"]
                .as_array_mut()
                .unwrap()
                .push(artifact.clone());
            let (_base, _brew, scan) = scanned_with("homebrew-malformed-uninstall", &info);
            assert!(
                reason(&scan, Kind::Cask, "obsidian").is_some(),
                "{artifact} must not be tickable"
            );
        }
    }

    #[test]
    fn a_brew_owned_by_someone_else_is_not_used() {
        assert_eq!(owner_problem(501, 0o755, 501), None);
        assert_eq!(owner_problem(501, 0o775, 501), None);
        assert_eq!(owner_problem(0, 0o755, 501), None);
        assert!(owner_problem(0, 0o775, 501).is_some());
        assert!(owner_problem(0, 0o757, 501).is_some());
        assert!(owner_problem(502, 0o755, 501).is_some());
        assert!(owner_problem(502, 0o777, 0).is_some());

        let base = scratch("homebrew-trust");
        fs::create_dir_all(base.join("real")).unwrap();
        fs::create_dir_all(base.join("bin")).unwrap();
        fs::write(base.join("real/brew"), "").unwrap();
        std::os::unix::fs::symlink(base.join("real/brew"), base.join("bin/brew")).unwrap();
        let mine = fs::metadata(base.join("real/brew")).unwrap().uid();
        let link = vec![base.join("bin/brew")];
        assert_eq!(find_trusted_brew_in(&link, mine), Ok(base.join("bin/brew")));
        if mine != 0 {
            let reason = find_trusted_brew_in(&link, mine + 1).unwrap_err();
            assert!(
                reason.contains("owned by another user") && reason.contains("real/brew"),
                "{reason}"
            );
        }
        let none = vec![base.join("missing/brew")];
        assert!(find_trusted_brew_in(&none, mine)
            .unwrap_err()
            .starts_with("Dasypus looks for brew in"));
    }

    #[test]
    fn app_paths_reads_nested_target_inside_app_array() {
        let artifacts = serde_json::json!([
            {
                "app": [
                    "Source.app",
                    { "target": "/Applications/Subdir/Target.app" }
                ]
            }
        ]);
        assert_eq!(
            app_paths(Some(&artifacts)),
            vec![PathBuf::from("/Applications/Subdir/Target.app")]
        );
    }

    #[test]
    #[ignore]
    fn live_homebrew_scan_prints_and_changes_nothing() {
        let Some(brew) = SystemBrew::find() else {
            println!("Homebrew is not installed on this Mac.");
            return;
        };
        let home = PathBuf::from(std::env::var("HOME").unwrap());
        let started = std::time::Instant::now();
        let scan = scan_homebrew(&brew, &HomebrewRoots::for_home(&home), &Control::default());
        for group in Group::ALL {
            println!("== {}", group.title());
            for item in scan.items.iter().filter(|item| item.group == group) {
                println!(
                    "{}\t{}\t{}\t{}\t{}",
                    item.kind.label(),
                    item.name,
                    item.bytes,
                    item.protected.as_deref().unwrap_or("tickable"),
                    item.detail
                );
                if item.kind == Kind::Cleanup {
                    for path in &item.paths {
                        println!("\t{}", path.display());
                    }
                }
            }
        }
        println!("{} items, {:?}", scan.items.len(), started.elapsed());
        for error in &scan.errors {
            println!("error\t{error}");
        }
    }
}
