//! Skills: packages in the `SKILL.md` format of the WorkBuddy skill store
//! (a frontmatter header plus instructions, with optional references,
//! scripts and templates). The same package runs inside AutoClaw — the
//! system prompt lists every installed skill in one line, the agent reads
//! a matching `SKILL.md` and runs its scripts with its normal tools — and
//! on other agents.
//!
//! The built-in skills are embedded in the executable and unpacked into
//! `~/.autoclaw/cache/skills/` when they are first needed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

use serde_json::Value;

use crate::config::AppConfig;
use crate::zip::{self, ZipEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkillSource {
    Builtin,
    User,
    Project,
}

impl SkillSource {
    pub fn as_str(self) -> &'static str {
        match self {
            SkillSource::Builtin => "builtin",
            SkillSource::User => "user",
            SkillSource::Project => "project",
        }
    }
}

/// One directory of skills. On a name collision a later scope wins.
#[derive(Debug, Clone)]
pub struct SkillScope {
    pub dir: PathBuf,
    pub source: SkillSource,
}

#[derive(Debug, Clone)]
pub struct SkillMeta {
    pub name: String,
    // The fields below are part of the package format; the setup wizard
    // and doctor will show them.
    #[allow(dead_code)]
    pub display_name: Option<String>,
    pub description: String,
    pub description_zh: Option<String>,
    pub description_en: Option<String>,
    pub version: Option<String>,
    #[allow(dead_code)]
    pub author: Option<String>,
    #[allow(dead_code)]
    pub category: Option<String>,
    pub disable_model_invocation: Option<bool>,
    #[allow(dead_code)]
    pub user_invocable: Option<bool>,
    pub source: SkillSource,
    pub dir: PathBuf,
    pub skill_md_path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSkillMd {
    /// Flat `key: value` pairs; a repeated key keeps its last value.
    pub frontmatter: BTreeMap<String, String>,
    pub body: String,
}

// ---- SKILL.md parsing (a YAML subset: flat `key: value` lines) ----

/// Splits a `SKILL.md` into its frontmatter and body. `None` when the file
/// does not open with a `---` block.
pub fn parse_skill_md(raw: &str) -> Option<ParsedSkillMd> {
    let rest = raw.strip_prefix("---")?;
    let rest = rest
        .strip_prefix("\r\n")
        .or_else(|| rest.strip_prefix('\n'))?;
    // The block ends at the first line that starts with `---`.
    let close = rest.find("\n---")?;
    let header = rest[..close].strip_suffix('\r').unwrap_or(&rest[..close]);
    let after = &rest[close + 4..];
    let body = after
        .strip_prefix("\r\n")
        .or_else(|| after.strip_prefix('\n'))
        .unwrap_or(after);

    let mut frontmatter = BTreeMap::new();
    for line in header.split('\n') {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let is_key = !key.is_empty()
            && key
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-');
        if !is_key {
            continue;
        }
        frontmatter.insert(key.to_string(), unquote(value.trim()).to_string());
    }
    Some(ParsedSkillMd {
        frontmatter,
        body: body.to_string(),
    })
}

fn unquote(value: &str) -> &str {
    let quoted = |quote: char| value.starts_with(quote) && value.ends_with(quote);
    if value.len() >= 2 && (quoted('"') || quoted('\'')) {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn to_meta(frontmatter: &BTreeMap<String, String>, dir: PathBuf, source: SkillSource) -> SkillMeta {
    let text = |key: &str| {
        frontmatter
            .get(key)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let boolean = |key: &str| match frontmatter.get(key).map(String::as_str) {
        Some("true") => Some(true),
        Some("false") => Some(false),
        _ => None,
    };
    let name = text("name").unwrap_or_else(|| {
        dir.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let description = text("description")
        .or_else(|| text("description_zh"))
        .or_else(|| text("description_en"))
        .unwrap_or_default();
    SkillMeta {
        skill_md_path: dir.join("SKILL.md"),
        name,
        display_name: text("display_name"),
        description,
        description_zh: text("description_zh"),
        description_en: text("description_en"),
        version: text("version"),
        author: text("author"),
        category: text("category"),
        disable_model_invocation: boolean("disable-model-invocation"),
        user_invocable: boolean("user-invocable"),
        source,
        dir,
    }
}

// ---- discovery ----

pub struct DiscoveryResult {
    pub skills: Vec<SkillMeta>,
    pub warnings: Vec<String>,
}

/// Later scopes win on name collisions. Directories starting with `.`
/// are skipped, and so is anything that is not a usable skill (each with
/// a warning).
pub fn discover_skills(scopes: &[SkillScope]) -> DiscoveryResult {
    let mut skills: Vec<SkillMeta> = Vec::new();
    let mut warnings = Vec::new();
    for scope in scopes {
        let Ok(entries) = std::fs::read_dir(&scope.dir) else {
            continue; // a missing scope is fine
        };
        let mut names: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            names.push(name);
        }
        names.sort();
        for name in names {
            let dir = scope.dir.join(&name);
            let skill_md_path = dir.join("SKILL.md");
            let raw = match std::fs::read_to_string(&skill_md_path) {
                Ok(raw) => raw,
                Err(_) => {
                    warnings.push(format!("skipped {}: no SKILL.md", dir.display()));
                    continue;
                }
            };
            let Some(parsed) = parse_skill_md(&raw) else {
                warnings.push(format!(
                    "skipped {}: missing YAML frontmatter",
                    skill_md_path.display()
                ));
                continue;
            };
            let meta = to_meta(&parsed.frontmatter, dir, scope.source);
            if meta.description.is_empty() {
                warnings.push(format!(
                    "skipped {}: empty description",
                    skill_md_path.display()
                ));
                continue;
            }
            match skills.iter_mut().find(|skill| skill.name == meta.name) {
                // Keeps the position of the first scope that had the name.
                Some(existing) => *existing = meta,
                None => skills.push(meta),
            }
        }
    }
    DiscoveryResult { skills, warnings }
}

// ---- the system-prompt manifest (one line per skill) ----

/// Collapses whitespace and cuts the text to `max` characters, ending it
/// with an ellipsis when something was cut.
fn truncate(text: &str, max: usize) -> String {
    let mut flat = String::with_capacity(text.len());
    let mut space = false;
    for character in text.chars() {
        if character.is_whitespace() {
            space = true;
        } else {
            if space && !flat.is_empty() {
                flat.push(' ');
            }
            space = false;
            flat.push(character);
        }
    }
    if flat.chars().count() > max {
        flat.chars().take(max - 1).collect::<String>() + "…"
    } else {
        flat
    }
}

fn skills_enabled(config: &AppConfig) -> bool {
    !matches!(config.values.get("skillsEnabled"), Some(Value::Bool(false)))
}

/// The manifests of the default scopes, by scope list.
#[derive(Default)]
struct ManifestCache {
    entries: BTreeMap<String, Option<String>>,
}

impl ManifestCache {
    const fn new() -> ManifestCache {
        ManifestCache {
            entries: BTreeMap::new(),
        }
    }

    fn get(&self, key: &str) -> Option<Option<String>> {
        self.entries.get(key).cloned()
    }

    fn insert(&mut self, key: String, manifest: Option<String>) {
        self.entries.insert(key, manifest);
    }
}

static MANIFEST_CACHE: Mutex<ManifestCache> = Mutex::new(ManifestCache::new());

fn manifest_cache() -> std::sync::MutexGuard<'static, ManifestCache> {
    MANIFEST_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Forgets the cached manifest, after a skill was installed or removed.
pub fn clear_skills_manifest_cache() {
    manifest_cache().entries.clear();
}

fn cache_key(scopes: &[SkillScope]) -> String {
    scopes
        .iter()
        .map(|scope| {
            let dir = if scope.dir.is_absolute() {
                scope.dir.clone()
            } else {
                std::env::current_dir().unwrap_or_default().join(&scope.dir)
            };
            format!("{}:{}", scope.source.as_str(), dir.display())
        })
        .collect::<Vec<_>>()
        .join("|")
}

/// The lines that tell the model which skills exist, or `None` when there
/// is nothing to list. With the default scopes the result is cached for
/// the life of the process: a large batch builds one agent per task and
/// would otherwise rescan every skill directory each time. Explicit
/// scopes are always read from disk.
pub fn build_skills_manifest(config: &AppConfig, scopes: Option<&[SkillScope]>) -> Option<String> {
    if !skills_enabled(config) {
        return None;
    }
    match scopes {
        Some(explicit) => manifest_for(explicit),
        None => {
            let mut cache = manifest_cache();
            cached_manifest(&default_skill_scopes(), &mut cache)
        }
    }
}

/// The manifest of `scopes`, from the cache when it is there. `cache` is
/// a parameter so a test can use one of its own.
fn cached_manifest(scopes: &[SkillScope], cache: &mut ManifestCache) -> Option<String> {
    let key = cache_key(scopes);
    if let Some(cached) = cache.get(&key) {
        return cached;
    }
    let manifest = manifest_for(scopes);
    cache.insert(key, manifest.clone());
    manifest
}

/// Reads the scopes and renders what is visible to the model.
fn manifest_for(scopes: &[SkillScope]) -> Option<String> {
    let discovered = discover_skills(scopes);
    let visible: Vec<&SkillMeta> = discovered
        .skills
        .iter()
        .filter(|skill| skill.disable_model_invocation != Some(true))
        .collect();
    (!visible.is_empty()).then(|| render_manifest(&visible))
}

fn render_manifest(visible: &[&SkillMeta]) -> String {
    let mut lines = vec![
        "INSTALLED SKILL PACKAGES (procedural capabilities bundling instructions, scripts and templates).".to_string(),
        "When a task matches a skill, first read its SKILL.md and follow it — skills run through your normal file and shell tools, no special API:".to_string(),
    ];
    for skill in visible {
        let version = skill
            .version
            .as_ref()
            .map(|version| format!(" (v{version})"))
            .unwrap_or_default();
        lines.push(format!(
            "- {}{}: {} [read {}]",
            skill.name,
            version,
            truncate(&skill.description, 400),
            skill.skill_md_path.display()
        ));
    }
    lines.join("\n")
}

// ---- scopes ----

/// Where the tests want the default scopes to be; `None` outside tests.
#[cfg(test)]
static TEST_SCOPES: OnceLock<Mutex<Option<Vec<SkillScope>>>> = OnceLock::new();

/// Holds the default scopes still while a test uses them: they are one
/// process-wide setting, so tests that change it take turns.
#[cfg(test)]
pub(crate) fn lock_default_scopes() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Points the default scopes at test directories (or back at the real
/// ones) and forgets the cached manifest, so no test reads the
/// developer's own skills or unpacks the built-in ones.
#[cfg(test)]
pub(crate) fn set_default_scopes_for_tests(scopes: Option<Vec<SkillScope>>) {
    *TEST_SCOPES.get_or_init(|| Mutex::new(None)).lock().unwrap() = scopes;
    clear_skills_manifest_cache();
}

/// The three places skills are looked for, in order of rising precedence.
pub fn default_skill_scopes() -> Vec<SkillScope> {
    #[cfg(test)]
    if let Some(scopes) = TEST_SCOPES
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap()
        .clone()
    {
        return scopes;
    }
    let mut scopes = Vec::new();
    if let Some(dir) = builtin_skills_dir() {
        scopes.push(SkillScope {
            dir,
            source: SkillSource::Builtin,
        });
    }
    scopes.push(SkillScope {
        dir: user_skills_dir(),
        source: SkillSource::User,
    });
    scopes.push(SkillScope {
        dir: std::env::current_dir()
            .unwrap_or_default()
            .join(".autoclaw")
            .join("skills"),
        source: SkillSource::Project,
    });
    scopes
}

pub fn user_skills_dir() -> PathBuf {
    crate::config::autoclaw_dir().join("skills")
}

/// The built-in skills, built into the executable as one zip archive.
static BUILTIN_SKILLS_ZIP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/builtin-skills.zip"));

static BUILTIN_DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// The directory the built-in skills of this executable were unpacked into,
/// unpacking them first if needed. `None` when that failed: a warning has
/// been printed, and the run goes on without the built-in skills.
pub fn builtin_skills_dir() -> Option<PathBuf> {
    BUILTIN_DIR.get_or_init(unpack_builtin_skills).clone()
}

/// Identifies the embedded archive, so every build unpacks into a
/// directory of its own and a running older build keeps its files.
fn builtin_fingerprint() -> String {
    format!(
        "{:08x}-{}",
        zip::crc32(BUILTIN_SKILLS_ZIP),
        BUILTIN_SKILLS_ZIP.len()
    )
}

fn unpack_builtin_skills() -> Option<PathBuf> {
    if BUILTIN_SKILLS_ZIP.is_empty() {
        return None;
    }
    let root = crate::config::autoclaw_dir().join("cache").join("skills");
    let dest = root.join(builtin_fingerprint());
    if builtin_unpacked(&dest) {
        return Some(dest);
    }
    // Unpacked beside the destination and moved into place as a whole, so
    // a directory that exists is always complete.
    let staging = root.join(format!(".unpacking-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    let unpacked: Result<(), String> = unpack_builtin_into(&staging).and_then(|()| {
        std::fs::create_dir_all(&root)
            .and_then(|()| std::fs::rename(&staging, &dest))
            .map_err(|err| err.to_string())
    });
    if let Err(err) = unpacked {
        // Another process may have finished the same unpack meanwhile, or
        // one that died may have left this directory without its mark.
        if !builtin_unpacked(&dest) {
            let stale = root.join(format!(".stale-{}", std::process::id()));
            let _ = std::fs::rename(&dest, &stale);
            let _ = std::fs::rename(&staging, &dest);
            let _ = std::fs::remove_dir_all(&stale);
        }
        if !builtin_unpacked(&dest) {
            eprintln!(
                "{}",
                crate::ui::yellow(format!(
                    "Warning: the built-in skills could not be unpacked into {}/{}/{dest_name}: {err}",
                    root.display(),
                    builtin_fingerprint(),
                    dest_name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                ))
            );
            let _ = std::fs::remove_dir_all(&staging);
            return None;
        }
    }
    Some(dest)
}

/// Writes the embedded archive into `staging` and marks it complete.
fn unpack_builtin_into(staging: &Path) -> Result<(), String> {
    zip::extract_zip(BUILTIN_SKILLS_ZIP, staging).map_err(|err| err.to_string())?;
    std::fs::write(staging.join(".unpacked"), builtin_fingerprint()).map_err(|err| err.to_string())
}

fn builtin_unpacked(dir: &Path) -> bool {
    std::fs::read_to_string(dir.join(".unpacked"))
        .is_ok_and(|mark| mark.trim() == builtin_fingerprint())
}

// ---- install / remove ----

const INSTALL_SKIP: &[&str] = &["node_modules", ".git", "__MACOSX"];

fn is_junk_path(rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').collect();
    parts.last() == Some(&".DS_Store") || parts.iter().any(|part| INSTALL_SKIP.contains(part))
}

/// Skill directory names come from untrusted frontmatter, so they are
/// restricted to letters (of any script), digits, dot, underscore and
/// dash — no separators and no leading dot — and bounded in length.
fn is_safe_skill_name(name: &str) -> bool {
    let mut characters = name.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    (first.is_alphabetic() || first.is_numeric())
        && name.chars().count() <= 64
        && characters
            .all(|c| c.is_alphabetic() || c.is_numeric() || c == '.' || c == '_' || c == '-')
}

fn pick_safe_name(primary: Option<&str>, fallback: &str) -> Result<String, String> {
    let candidate = match primary {
        Some(primary) if is_safe_skill_name(primary) => primary,
        _ => fallback,
    };
    if !is_safe_skill_name(candidate) {
        let shown = primary
            .filter(|primary| !primary.is_empty())
            .unwrap_or(fallback);
        return Err(format!(
            "unsafe skill name: {}",
            Value::String(shown.to_string())
        ));
    }
    Ok(candidate.to_string())
}

fn copy_tree(src: &Path, dest: &Path) -> std::io::Result<usize> {
    std::fs::create_dir_all(dest)?;
    let mut count = 0;
    for entry in std::fs::read_dir(src)?.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if INSTALL_SKIP.contains(&name.as_str()) || name == ".DS_Store" {
            continue;
        }
        let from = src.join(&name);
        let to = dest.join(&name);
        let file_type = entry.file_type()?;
        if file_type.is_dir() {
            count += copy_tree(&from, &to)?;
        } else if file_type.is_file() {
            std::fs::copy(&from, &to)?;
            count += 1;
        }
    }
    Ok(count)
}

#[derive(Debug)]
pub struct Installed {
    pub name: String,
    pub dir: PathBuf,
    pub files: usize,
}

/// Resolves `rel` (slash-separated) under `base` the way a path is
/// resolved: `..` goes up one level. `None` when that leaves `base` or
/// the path is absolute.
fn resolve_under(base: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if !path.pop() {
                    return None;
                }
            }
            other => path.push(other),
        }
    }
    path.strip_prefix(base).ok()?;
    Some(path)
}

/// The file name of a zip without its `.zip` suffix.
fn zip_stem(target: &str) -> String {
    let file = Path::new(target)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match file.len().checked_sub(4) {
        Some(end)
            if file
                .get(end..)
                .is_some_and(|tail| tail.eq_ignore_ascii_case(".zip")) =>
        {
            file[..end].to_string()
        }
        _ => file,
    }
}

/// The frontmatter `name` of a `SKILL.md`, when it has one.
fn frontmatter_name(raw: &str) -> Option<String> {
    parse_skill_md(raw).and_then(|parsed| {
        parsed
            .frontmatter
            .get("name")
            .map(String::as_str)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    })
}

/// Installs a skill from a directory, a zip archive or an https URL into
/// `user_dir` (by default the user scope, `~/.autoclaw/skills/`). The
/// installed directory is named after the skill's frontmatter `name`, or
/// after the folder or zip when there is none, which is the name
/// discovery and the manifest go by.
pub fn install_skill(target: &Path, user_dir: Option<&Path>) -> Result<Installed, String> {
    let user_dir = user_dir.map_or_else(user_skills_dir, Path::to_path_buf);
    let target_text = target.display().to_string();
    let metadata = std::fs::symlink_metadata(target)
        .map_err(|_| format!("target not found: {target_text}"))?;
    if metadata.is_dir() {
        let skill_md_path = target.join("SKILL.md");
        let raw = std::fs::read_to_string(&skill_md_path)
            .map_err(|_| format!("{target_text} is not a skill (no SKILL.md)"))?;
        let fallback = target
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let name = pick_safe_name(frontmatter_name(&raw).as_deref(), &fallback)?;
        let dest = user_dir.join(&name);
        let files = copy_tree(target, &dest)
            .map_err(|err| format!("cannot install into {}: {err}", dest.display()))?;
        clear_skills_manifest_cache();
        return Ok(Installed {
            name,
            dir: dest,
            files,
        });
    }
    let bytes = std::fs::read(target).map_err(|err| format!("cannot read {target_text}: {err}"))?;
    install_zip(&bytes, &target_text, &user_dir)
}

/// Installs from a zip archive: the `SKILL.md` entry nearest to the root
/// names the skill, and its directory becomes the installed directory.
/// This accepts third-party layouts — `SKILL.md` at the archive root, a
/// plain folder, or a `skills/<name>/` wrapper — whichever name the
/// frontmatter and the folder use.
pub fn install_zip(bytes: &[u8], target: &str, user_dir: &Path) -> Result<Installed, String> {
    let entries = zip::read_zip(bytes).map_err(|err| err.to_string())?;
    let entries: Vec<ZipEntry> = entries
        .into_iter()
        .map(|entry| ZipEntry {
            path: entry.path.replace('\\', "/"),
            data: entry.data,
        })
        .collect();
    let mut candidates: Vec<&ZipEntry> = entries
        .iter()
        .filter(|entry| entry.path == "SKILL.md" || entry.path.ends_with("/SKILL.md"))
        .collect();
    // The shallowest first; ties keep the archive's order.
    candidates.sort_by_key(|entry| entry.path.matches('/').count());
    let Some(pick) = candidates.first() else {
        return Err("zip contains no SKILL.md — not a skill package".to_string());
    };
    let root_dir = match pick.path.rfind('/') {
        Some(slash) => &pick.path[..slash],
        None => "",
    };
    let parsed = String::from_utf8_lossy(&pick.data);
    let fallback = match root_dir.rsplit('/').find(|part| !part.is_empty()) {
        Some(name) => name.to_string(),
        None => zip_stem(target),
    };
    let name = pick_safe_name(frontmatter_name(&parsed).as_deref(), &fallback)?;
    let dest = user_dir.join(&name);
    let prefix = if root_dir.is_empty() {
        String::new()
    } else {
        format!("{root_dir}/")
    };
    let wanted: Vec<(&str, &[u8])> = entries
        .iter()
        .filter(|entry| prefix.is_empty() || entry.path.starts_with(&prefix))
        .map(|entry| (&entry.path[prefix.len()..], entry.data.as_slice()))
        .filter(|(rel, _)| !rel.is_empty() && !rel.ends_with('/') && !is_junk_path(rel))
        .collect();
    // Every target is checked before anything is written: one hostile
    // entry rejects the whole archive instead of half-installing it.
    let mut files = Vec::new();
    for (rel, data) in wanted {
        let Some(dest_file) = resolve_under(&dest, rel) else {
            return Err(format!("unsafe zip entry: {rel}"));
        };
        files.push((dest_file, data));
    }
    for (path, data) in &files {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("cannot install into {}: {err}", dest.display()))?;
        }
        std::fs::write(path, data)
            .map_err(|err| format!("cannot write {}: {err}", path.display()))?;
    }
    let count = files.len();
    clear_skills_manifest_cache();
    Ok(Installed {
        name,
        dir: dest,
        files: count,
    })
}

/// Downloads a skill package from an https URL and installs it. Only
/// https is accepted, and a package may be at most 100 MB.
pub async fn install_skill_from_url(
    url: &str,
    user_dir: Option<&Path>,
) -> Result<Installed, String> {
    if !url.starts_with("https://") {
        return Err("only https URLs are supported".to_string());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .map_err(|err| format!("download failed: {err}"))?;
    let response = client
        .get(url)
        .send()
        .await
        .map_err(|err| format!("download failed: {err}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "download failed: HTTP {} for {url}",
            response.status().as_u16()
        ));
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|err| format!("download failed: {err}"))?;
    if bytes.len() > 100 * 1024 * 1024 {
        return Err("skill package exceeds 100 MB limit".to_string());
    }
    let user_dir = user_dir.map_or_else(user_skills_dir, Path::to_path_buf);
    install_zip(&bytes, url, &user_dir)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveResult {
    Removed,
    NotFound,
    Builtin,
    Project,
}

/// Removes a skill from the user scope. Built-in and project skills are
/// reported, never deleted, and nothing outside the user scope is.
pub fn remove_skill(
    name: &str,
    user_dir: Option<&Path>,
    scopes: Option<&[SkillScope]>,
) -> RemoveResult {
    let owned;
    let scopes: &[SkillScope] = match scopes {
        Some(scopes) => scopes,
        None => {
            owned = default_skill_scopes();
            &owned
        }
    };
    let Some(skill) = discover_skills(scopes)
        .skills
        .into_iter()
        .find(|s| s.name == name)
    else {
        return RemoveResult::NotFound;
    };
    match skill.source {
        SkillSource::Builtin => return RemoveResult::Builtin,
        SkillSource::Project => return RemoveResult::Project,
        SkillSource::User => {}
    }
    let user_dir = user_dir.map_or_else(user_skills_dir, Path::to_path_buf);
    if !skill.dir.starts_with(&user_dir) || skill.dir == user_dir {
        return RemoveResult::NotFound;
    }
    if std::fs::remove_dir_all(&skill.dir).is_err() {
        return RemoveResult::NotFound;
    }
    clear_skills_manifest_cache();
    RemoveResult::Removed
}

// ---- pack (the store upload: `SKILL.md` at the zip root) ----

#[derive(Debug)]
pub struct Packed {
    pub zip_path: PathBuf,
    pub file_count: usize,
    pub name: String,
    /// The frontmatter version, which named the zip.
    #[allow(dead_code)]
    pub version: Option<String>,
}

/// Packages a skill directory for the store. Without `out` the zip is
/// `<name>-skill-<version>.zip` in the current directory.
pub fn pack_skill(dir: &Path, out: Option<&Path>) -> Result<Packed, String> {
    let dir_text = dir.display().to_string();
    let skill_md_path = dir.join("SKILL.md");
    let raw = std::fs::read_to_string(&skill_md_path)
        .map_err(|_| format!("{dir_text} is not a skill (no SKILL.md)"))?;
    let parsed = parse_skill_md(&raw);
    let name = parsed
        .as_ref()
        .and_then(|parsed| parsed.frontmatter.get("name").cloned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| {
            dir.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
    if !is_safe_skill_name(&name) {
        return Err(format!(
            "unsafe skill name: {}",
            Value::String(name.clone())
        ));
    }
    let version = parsed.and_then(|parsed| parsed.frontmatter.get("version").cloned());
    let version_tag = version
        .as_ref()
        .map(|version| {
            version
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-' {
                        c
                    } else {
                        '-'
                    }
                })
                .collect::<String>()
        })
        .filter(|tag| !tag.is_empty())
        .map(|tag| format!("-{tag}"));

    let mut files = Vec::new();
    collect_files(dir, "", &mut files)?;
    let default_name = match &version_tag {
        Some(tag) => format!("{name}-skill{tag}.zip"),
        None => format!("{name}-skill.zip"),
    };
    let zip_path = out.map(Path::to_path_buf).unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_default()
            .join(default_name)
    });
    let archive = zip::create_zip(&files).map_err(|err| err.to_string())?;
    std::fs::write(&zip_path, archive)
        .map_err(|err| format!("cannot write {}: {err}", zip_path.display()))?;
    Ok(Packed {
        zip_path,
        file_count: files.len(),
        name,
        version,
    })
}

fn collect_files(dir: &Path, prefix: &str, files: &mut Vec<ZipEntry>) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|err| format!("cannot read {}: {err}", dir.display()))?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if INSTALL_SKIP.contains(&name.as_str()) || name == ".DS_Store" {
            continue;
        }
        let path = dir.join(&name);
        let child = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let file_type = entry
            .file_type()
            .map_err(|err| format!("cannot read {}: {err}", path.display()))?;
        if file_type.is_dir() {
            collect_files(&path, &child, files)?;
        } else if file_type.is_file() {
            files.push(ZipEntry {
                path: child,
                data: std::fs::read(&path)
                    .map_err(|err| format!("cannot read {}: {err}", path.display()))?,
            });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_SKILL_MD: &str = "---\nname: demo-skill\ndisplay_name: 演示技能\ndescription: Renders demo cards from HTML templates. 触发词: 生成卡片\ndescription_zh: 用 HTML 模板渲染演示卡片\nversion: 1.2.0\nauthor: AutoClaw\ndisable-model-invocation: false\n---\n\n# Demo Skill\n\nWhen the user asks for a demo card, write HTML and run scripts/render.mjs.\n";

    fn write_skill(root: &Path, name: &str, skill_md: &str) -> PathBuf {
        write_skill_with(root, name, skill_md, &[])
    }

    fn write_skill_with(
        root: &Path,
        name: &str,
        skill_md: &str,
        extra: &[(&str, &str)],
    ) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("SKILL.md"), skill_md).unwrap();
        for (rel, content) in extra {
            let file = dir.join(rel);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, content).unwrap();
        }
        dir
    }

    fn named(skill_md: &str, name: &str) -> String {
        skill_md.replace("demo-skill", name)
    }

    fn zip_of(entries: &[(&str, &str)]) -> Vec<u8> {
        let entries: Vec<ZipEntry> = entries
            .iter()
            .map(|(path, data)| ZipEntry {
                path: path.to_string(),
                data: data.as_bytes().to_vec(),
            })
            .collect();
        zip::create_zip(&entries).unwrap()
    }

    struct Scopes {
        // Read by nothing: it keeps the directories alive.
        #[allow(dead_code)]
        dir: tempfile::TempDir,
        scopes: Vec<SkillScope>,
    }

    fn scopes() -> Scopes {
        let dir = tempfile::tempdir().unwrap();
        let scopes = [
            SkillSource::Builtin,
            SkillSource::User,
            SkillSource::Project,
        ]
        .into_iter()
        .map(|source| {
            let path = dir.path().join(source.as_str());
            std::fs::create_dir_all(&path).unwrap();
            SkillScope { dir: path, source }
        })
        .collect();
        Scopes { dir, scopes }
    }

    // ---- parsing ----

    #[test]
    fn parses_frontmatter_keys_strips_quotes_and_keeps_the_body() {
        let parsed = parse_skill_md(SAMPLE_SKILL_MD).expect("frontmatter");
        assert_eq!(parsed.frontmatter["name"], "demo-skill");
        assert_eq!(parsed.frontmatter["version"], "1.2.0");
        assert_eq!(parsed.frontmatter["disable-model-invocation"], "false");
        assert!(parsed.frontmatter["description"].contains("触发词"));
        assert_eq!(parsed.frontmatter["display_name"], "演示技能");
        assert!(parsed.body.contains("# Demo Skill"));
    }

    #[test]
    fn supports_quoted_values_comments_and_blank_lines() {
        let parsed =
            parse_skill_md("---\n# a comment\nname: \"quoted name\"\n\nversion: 2.0\n---\nbody")
                .expect("frontmatter");
        assert_eq!(parsed.frontmatter["name"], "quoted name");
        assert_eq!(parsed.frontmatter["version"], "2.0");
        assert_eq!(parsed.body, "body");
    }

    #[test]
    fn returns_none_when_the_frontmatter_is_missing() {
        assert!(parse_skill_md("# just markdown").is_none());
        // An empty block is still a block; one that never closes is not.
        assert!(parse_skill_md("---\n\n---\nbody").is_some());
        assert!(parse_skill_md("---\nname: x").is_none());
    }

    #[test]
    fn a_crlf_file_parses_like_an_lf_one() {
        let lf = parse_skill_md(SAMPLE_SKILL_MD).expect("frontmatter");
        let crlf = parse_skill_md(&SAMPLE_SKILL_MD.replace('\n', "\r\n")).expect("frontmatter");
        assert_eq!(crlf.frontmatter, lf.frontmatter);
        // Only the body keeps the file's own line endings.
        assert_eq!(crlf.body, lf.body.replace('\n', "\r\n"));
    }

    // ---- discovery ----

    #[test]
    fn discovers_skills_per_scope_and_reports_a_missing_skill_md() {
        let s = scopes();
        write_skill(&s.scopes[0].dir, "alpha", &named(SAMPLE_SKILL_MD, "alpha"));
        std::fs::create_dir(s.scopes[0].dir.join("broken")).unwrap(); // no SKILL.md

        let found = discover_skills(&s.scopes);
        assert_eq!(
            found
                .skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha"]
        );
        assert_eq!(found.skills[0].source, SkillSource::Builtin);
        assert!(
            found.warnings.iter().any(|w| w.contains("no SKILL.md")),
            "{:?}",
            found.warnings
        );
    }

    #[test]
    fn a_later_scope_shadows_an_earlier_one_on_a_name_collision() {
        let s = scopes();
        write_skill(
            &s.scopes[0].dir,
            "shared",
            &named(SAMPLE_SKILL_MD, "shared").replace("1.2.0", "1.0.0"),
        );
        write_skill(
            &s.scopes[1].dir,
            "shared",
            &named(SAMPLE_SKILL_MD, "shared").replace("1.2.0", "1.1.0"),
        );
        write_skill(
            &s.scopes[2].dir,
            "shared",
            &named(SAMPLE_SKILL_MD, "shared").replace("1.2.0", "2.0.0"),
        );

        let found = discover_skills(&s.scopes);
        assert_eq!(found.skills.len(), 1);
        assert_eq!(found.skills[0].version.as_deref(), Some("2.0.0"));
        assert_eq!(found.skills[0].source, SkillSource::Project);
    }

    #[test]
    fn skips_dot_directories_and_skills_without_a_description() {
        let s = scopes();
        write_skill(&s.scopes[0].dir, ".hidden", &named(SAMPLE_SKILL_MD, "x"));
        write_skill(
            &s.scopes[0].dir,
            "nameless",
            // No description in any of the three fields.
            &SAMPLE_SKILL_MD
                .replace(
                    "description: Renders demo cards from HTML templates. 触发词: 生成卡片\n",
                    "",
                )
                .replace("description_zh: 用 HTML 模板渲染演示卡片\n", ""),
        );
        write_skill(&s.scopes[0].dir, "named", &named(SAMPLE_SKILL_MD, "named"));
        let found = discover_skills(&s.scopes);
        assert_eq!(
            found
                .skills
                .iter()
                .map(|skill| skill.name.as_str())
                .collect::<Vec<_>>(),
            vec!["named"]
        );
        assert!(found
            .warnings
            .iter()
            .any(|w| w.contains("empty description")));
    }

    // ---- manifest ----

    fn manifest_config() -> AppConfig {
        AppConfig::default()
    }

    fn one_scope() -> (tempfile::TempDir, SkillScope) {
        let dir = tempfile::tempdir().unwrap();
        let scope = SkillScope {
            dir: dir.path().join("skills"),
            source: SkillSource::Builtin,
        };
        std::fs::create_dir_all(&scope.dir).unwrap();
        (dir, scope)
    }

    #[test]
    fn renders_one_line_per_visible_skill_with_its_skill_md_path() {
        let (_dir, scope) = one_scope();
        write_skill(&scope.dir, "demo", SAMPLE_SKILL_MD);
        let manifest =
            build_skills_manifest(&manifest_config(), Some(std::slice::from_ref(&scope)))
                .expect("a manifest");
        assert!(
            manifest.starts_with("INSTALLED SKILL PACKAGES"),
            "{manifest}"
        );
        assert!(
            manifest.contains(
                "demo-skill (v1.2.0): Renders demo cards from HTML templates. 触发词: 生成卡片 [read "
            ),
            "{manifest}"
        );
        assert!(manifest.contains(
            &scope
                .dir
                .join("demo")
                .join("SKILL.md")
                .display()
                .to_string()
        ));
    }

    #[test]
    fn hides_skills_flagged_disable_model_invocation_and_honours_skills_enabled() {
        let (_dir, scope) = one_scope();
        write_skill(
            &scope.dir,
            "manual",
            &named(
                &SAMPLE_SKILL_MD.replace(
                    "disable-model-invocation: false",
                    "disable-model-invocation: true",
                ),
                "manual-skill",
            ),
        );
        assert!(
            build_skills_manifest(&manifest_config(), Some(std::slice::from_ref(&scope))).is_none()
        );
        write_skill(&scope.dir, "auto", &named(SAMPLE_SKILL_MD, "auto-skill"));
        let manifest =
            build_skills_manifest(&manifest_config(), Some(std::slice::from_ref(&scope))).unwrap();
        assert!(manifest.contains("auto-skill"), "{manifest}");
        assert!(!manifest.contains("manual-skill"), "{manifest}");
        let mut disabled = manifest_config();
        disabled.set("skillsEnabled", false);
        assert!(build_skills_manifest(&disabled, Some(std::slice::from_ref(&scope))).is_none());
    }

    #[test]
    fn truncates_overlong_descriptions() {
        let (_dir, scope) = one_scope();
        let long = SAMPLE_SKILL_MD.replace(
            "description: Renders demo cards from HTML templates. 触发词: 生成卡片",
            &format!("description: {}", "very long description ".repeat(30)),
        );
        write_skill(&scope.dir, "long", &named(&long, "long-skill"));
        let manifest = build_skills_manifest(&manifest_config(), Some(&[scope])).unwrap();
        let line = manifest
            .lines()
            .find(|line| line.contains("long-skill"))
            .unwrap();
        assert!(line.contains('…'), "{line}");
        assert!(line.chars().count() < 640, "{line}");
    }

    #[test]
    fn caches_a_scope_list_until_the_cache_is_cleared() {
        let (_dir, scope) = one_scope();
        write_skill(&scope.dir, "first", &named(SAMPLE_SKILL_MD, "first-skill"));
        let mut cache = ManifestCache::default();
        let first = cached_manifest(std::slice::from_ref(&scope), &mut cache).unwrap();
        assert!(first.contains("first-skill"), "{first}");
        // A skill added afterwards is not seen until the cache forgets the
        // scope list; reading the scopes directly always sees it.
        write_skill(
            &scope.dir,
            "second",
            &named(SAMPLE_SKILL_MD, "second-skill"),
        );
        let cached = cached_manifest(std::slice::from_ref(&scope), &mut cache).unwrap();
        assert_eq!(cached, first);
        let fresh = manifest_for(std::slice::from_ref(&scope)).unwrap();
        assert!(fresh.contains("second-skill"), "{fresh}");
        cache.entries.clear();
        let fresh = cached_manifest(&[scope], &mut cache).unwrap();
        assert!(fresh.contains("second-skill"), "{fresh}");
    }

    // ---- install / remove / pack ----

    struct Install {
        dir: tempfile::TempDir,
        user_dir: PathBuf,
    }

    fn install() -> Install {
        let dir = tempfile::tempdir().unwrap();
        let user_dir = dir.path().join("user-skills");
        std::fs::create_dir_all(&user_dir).unwrap();
        Install { dir, user_dir }
    }

    #[test]
    fn installs_from_a_directory_skipping_node_modules() {
        let i = install();
        let src = write_skill_with(
            i.dir.path(),
            "my-skill",
            &named(SAMPLE_SKILL_MD, "my-skill"),
            &[
                ("scripts/run.mjs", "console.log(1);"),
                ("node_modules/junk/index.js", "junk"),
            ],
        );
        let installed = install_skill(&src, Some(&i.user_dir)).unwrap();
        assert_eq!(installed.name, "my-skill");
        assert!(i.user_dir.join("my-skill/scripts/run.mjs").is_file());
        assert!(!i.user_dir.join("my-skill/node_modules").exists());
        assert_eq!(installed.files, 2);
    }

    #[test]
    fn pack_then_install_roundtrip_preserves_the_whole_package() {
        let i = install();
        let src = write_skill_with(
            i.dir.path(),
            "roundtrip",
            &named(SAMPLE_SKILL_MD, "roundtrip"),
            &[
                ("scripts/run.mjs", "console.log(1);"),
                ("references/guide.md", "# Guide"),
                ("templates/card.html", "<div tw=\"w-full h-full\"></div>"),
            ],
        );
        let out = i.dir.path().join("roundtrip-skill.zip");
        let packed = pack_skill(&src, Some(&out)).unwrap();
        assert_eq!(packed.name, "roundtrip");
        assert_eq!(packed.file_count, 4);
        assert_eq!(packed.version.as_deref(), Some("1.2.0"));
        assert_eq!(packed.zip_path, out);

        let entries = zip::read_zip(&std::fs::read(&out).unwrap()).unwrap();
        let paths: Vec<&str> = entries.iter().map(|e| e.path.as_str()).collect();
        // The skill itself is the zip root: no wrapper directory.
        assert!(paths.contains(&"SKILL.md"), "{paths:?}");
        assert!(paths.contains(&"scripts/run.mjs"));

        let installed = install_skill(&out, Some(&i.user_dir)).unwrap();
        assert_eq!(installed.name, "roundtrip");
        assert_eq!(
            std::fs::read_to_string(i.user_dir.join("roundtrip/references/guide.md")).unwrap(),
            "# Guide"
        );
    }

    #[test]
    fn names_the_default_zip_after_the_skill_and_its_version() {
        let i = install();
        let src = write_skill(
            i.dir.path(),
            "versioned",
            &named(SAMPLE_SKILL_MD, "versioned"),
        );
        let out = i.dir.path().join("versioned-skill-1.2.0.zip");
        let packed = pack_skill(&src, Some(&out)).unwrap();
        assert_eq!(packed.version.as_deref(), Some("1.2.0"));
        assert!(out.is_file());
        assert_eq!(std::fs::read_dir(i.dir.path()).unwrap().count(), 3);
        assert_eq!(
            packed.zip_path.file_name().unwrap().to_string_lossy(),
            "versioned-skill-1.2.0.zip"
        );
    }

    #[test]
    fn rejects_zips_without_a_skill_md_and_missing_targets() {
        let i = install();
        let not_a_zip = i.dir.path().join("not-a-skill.zip");
        std::fs::write(&not_a_zip, b"not a zip").unwrap();
        let err = install_skill(&not_a_zip, Some(&i.user_dir)).unwrap_err();
        assert!(err.contains("not a zip"), "{err}");
        assert!(
            install_skill(&i.dir.path().join("missing"), Some(&i.user_dir))
                .unwrap_err()
                .contains("target not found")
        );
        let plain = i.dir.path().join("plain");
        std::fs::create_dir(&plain).unwrap();
        assert!(install_skill(&plain, Some(&i.user_dir))
            .unwrap_err()
            .contains("is not a skill (no SKILL.md)"));
    }

    #[test]
    fn installs_third_party_layouts_with_the_skill_md_at_the_zip_root() {
        let i = install();
        let archive = i.dir.path().join("rootless.zip");
        std::fs::write(
            &archive,
            zip_of(&[
                ("SKILL.md", SAMPLE_SKILL_MD),
                ("scripts/run.mjs", "console.log(1);"),
            ]),
        )
        .unwrap();
        let installed = install_skill(&archive, Some(&i.user_dir)).unwrap();
        // From the frontmatter, not from the zip's name.
        assert_eq!(installed.name, "demo-skill");
        assert!(i.user_dir.join("demo-skill/scripts/run.mjs").is_file());
    }

    #[test]
    fn installs_under_the_frontmatter_name_and_rebases_a_wrapped_layout() {
        let i = install();
        let archive = i.dir.path().join("wrapped.zip");
        std::fs::write(
            &archive,
            zip_of(&[
                ("skills/wrong-folder-name/SKILL.md", SAMPLE_SKILL_MD),
                ("skills/wrong-folder-name/references/guide.md", "# G"),
            ]),
        )
        .unwrap();
        let installed = install_skill(&archive, Some(&i.user_dir)).unwrap();
        assert_eq!(installed.name, "demo-skill");
        assert!(i.user_dir.join("demo-skill/references/guide.md").is_file());
        assert!(!i.user_dir.join("wrong-folder-name").exists());
    }

    #[test]
    fn accepts_non_ascii_names_and_filters_macos_junk() {
        let i = install();
        let archive = i.dir.path().join("cjk.zip");
        std::fs::write(
            &archive,
            zip_of(&[
                (
                    "skills/渲染技能/SKILL.md",
                    &named(SAMPLE_SKILL_MD, "渲染技能"),
                ),
                ("__MACOSX/skills/渲染技能/._SKILL.md", "junk"),
                ("skills/渲染技能/templates/.DS_Store", "junk"),
                ("skills/渲染技能/templates/card.html", "<div></div>"),
            ]),
        )
        .unwrap();
        let installed = install_skill(&archive, Some(&i.user_dir)).unwrap();
        assert_eq!(installed.name, "渲染技能");
        assert_eq!(installed.files, 2);
        assert!(i.user_dir.join("渲染技能/templates/card.html").is_file());
        assert!(!i.user_dir.join("渲染技能/templates/.DS_Store").exists());
        assert!(!i.user_dir.join("__MACOSX").exists());
    }

    #[test]
    fn refuses_unsafe_names_and_unsafe_entries_before_writing_anything() {
        let i = install();
        let traversal = i.dir.path().join("evil.zip");
        std::fs::write(
            &traversal,
            zip_of(&[("SKILL.md", SAMPLE_SKILL_MD), ("../outside.txt", "bad")]),
        )
        .unwrap();
        let err = install_skill(&traversal, Some(&i.user_dir)).unwrap_err();
        assert!(err.contains("unsafe zip entry: ../outside.txt"), "{err}");
        // The SKILL.md that came before the bad entry was not written either.
        assert!(!i.user_dir.join("demo-skill").exists());
        assert!(!i.dir.path().join("outside.txt").exists());

        // A frontmatter name that is not a safe directory name is ignored in
        // favour of the zip's own name; only when neither is safe is the
        // package refused.
        let unsafe_name = i.dir.path().join("name.zip");
        std::fs::write(
            &unsafe_name,
            zip_of(&[("SKILL.md", &named(SAMPLE_SKILL_MD, "../escape"))]),
        )
        .unwrap();
        let installed = install_skill(&unsafe_name, Some(&i.user_dir)).unwrap();
        assert_eq!(installed.name, "name");
        assert!(i.user_dir.join("name/SKILL.md").is_file());
        assert!(!i.dir.path().join("escape").exists());
        let err = pick_safe_name(Some("../escape"), "..").unwrap_err();
        assert_eq!(err, "unsafe skill name: \"../escape\"");
    }

    #[tokio::test]
    async fn url_installs_accept_only_https() {
        let i = install();
        let err = install_skill_from_url("http://example.com/skill.zip", Some(&i.user_dir))
            .await
            .unwrap_err();
        assert_eq!(err, "only https URLs are supported");
        // Nothing listens on this loopback port: the download itself fails.
        let err = install_skill_from_url("https://127.0.0.1:9/skill.zip", Some(&i.user_dir))
            .await
            .unwrap_err();
        assert!(err.starts_with("download failed"), "{err}");
    }

    #[test]
    fn remove_deletes_only_from_the_user_scope() {
        let i = install();
        let builtin_dir = i.dir.path().join("builtin");
        write_skill(&builtin_dir, "keeper", &named(SAMPLE_SKILL_MD, "keeper"));
        let builtin = SkillScope {
            dir: builtin_dir.clone(),
            source: SkillSource::Builtin,
        };
        let user = SkillScope {
            dir: i.user_dir.clone(),
            source: SkillSource::User,
        };
        install_skill(&builtin_dir.join("keeper"), Some(&i.user_dir)).unwrap();

        // Limited to the builtin scope the skill is reported as built-in.
        assert_eq!(
            remove_skill(
                "keeper",
                Some(&i.user_dir),
                Some(std::slice::from_ref(&builtin))
            ),
            RemoveResult::Builtin
        );
        assert!(builtin_dir.join("keeper/SKILL.md").is_file());
        assert!(i.user_dir.join("keeper/SKILL.md").is_file());

        // With both scopes the user copy shadows the builtin one and is
        // removed; the built-in files survive.
        assert_eq!(
            remove_skill("keeper", Some(&i.user_dir), Some(&[builtin.clone(), user])),
            RemoveResult::Removed
        );
        assert!(!i.user_dir.join("keeper").exists());
        assert!(builtin_dir.join("keeper/SKILL.md").is_file());
        assert_eq!(
            remove_skill("keeper", Some(&i.user_dir), Some(&[builtin])),
            RemoveResult::Builtin
        );
        assert_eq!(
            remove_skill("nope", Some(&i.user_dir), Some(&[])),
            RemoveResult::NotFound
        );
    }

    #[test]
    fn the_builtin_archive_carries_only_skills_this_build_can_run() {
        if !cfg!(feature = "render") {
            // Every skill of `skills/` ends in a rendering: a build without
            // the engine carries none, not ones the model would call in vain.
            assert!(BUILTIN_SKILLS_ZIP.is_empty());
            return;
        }
        let entries = zip::read_zip(BUILTIN_SKILLS_ZIP).unwrap();
        let skill_mds: Vec<&str> = entries
            .iter()
            .filter(|entry| entry.path.ends_with("/SKILL.md"))
            .map(|entry| entry.path.as_str())
            .collect();
        assert_eq!(
            skill_mds,
            vec![
                "code2media/SKILL.md",
                "invoice-maker/SKILL.md",
                "poster-maker/SKILL.md"
            ]
        );
        assert!(!entries
            .iter()
            .any(|entry| entry.path.contains("node_modules")));
        for entry in &entries {
            let text = String::from_utf8_lossy(&entry.data);
            if entry.path.ends_with("SKILL.md") {
                assert!(parse_skill_md(&text).is_some(), "{}", entry.path);
            }
        }
    }
}
