//! The `skill` commands end to end, with the real executable and an
//! isolated home directory, so the built-in skills are unpacked into a
//! scratch directory and the developer's own skills are never touched.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::TempDir;

fn autoclaw() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_autoclaw"))
}

/// A scratch directory AutoClaw runs in, with its own home directory.
struct Workspace {
    dir: TempDir,
    home: PathBuf,
}

impl Workspace {
    fn new() -> Workspace {
        let dir = tempfile::tempdir().expect("a scratch directory");
        let home = dir.path().join("home");
        std::fs::create_dir(&home).unwrap();
        Workspace { dir, home }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// A file or directory inside the workspace, written as given.
    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn run(&self, args: &[&str]) -> Run {
        let output = Command::new(autoclaw())
            .args(args)
            .current_dir(self.path())
            .env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("NO_COLOR", "1")
            .env_remove("AUTOCLOW_PROVIDER")
            .stdin(Stdio::null())
            .output()
            .expect("start AutoClaw");
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    fn cache_dir(&self) -> PathBuf {
        self.home.join(".autoclaw").join("cache").join("skills")
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

const DEMO_SKILL_MD: &str =
    "---\nname: demo-skill\ndescription: Shows a skill\nversion: 1.0.0\n---\n# Demo\n";

fn text(path: &Path) -> &str {
    path.to_str().expect("a path that is valid text")
}

/// The skills built into the executable under test. The three of the
/// repository all end in a rendering, so a build without the rendering
/// engine carries none.
fn builtin_skills() -> &'static [&'static str] {
    if cfg!(feature = "render") {
        &["code2media", "invoice-maker", "poster-maker"]
    } else {
        &[]
    }
}

#[test]
fn list_shows_the_builtin_skills_unpacked_into_the_cache() {
    let workspace = Workspace::new();
    let run = workspace.run(&["skill", "list"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    if builtin_skills().is_empty() {
        // Nothing built in: nothing unpacked, and no entry the model would
        // call in vain.
        assert!(run.stdout.contains("No skills found."), "{}", run.stdout);
        assert!(!workspace.cache_dir().exists());
        return;
    }
    assert!(
        run.stdout
            .contains(&format!("Skills ({}):", builtin_skills().len())),
        "{}",
        run.stdout
    );
    for name in builtin_skills() {
        assert!(run.stdout.contains(&format!("  {name} ")), "{}", run.stdout);
        assert!(run.stdout.contains("[builtin]"), "{}", run.stdout);
    }
    // The files were unpacked under the cache directory, in a directory
    // named after the embedded archive.
    let cache = workspace.cache_dir();
    let unpacked: Vec<_> = std::fs::read_dir(&cache)
        .unwrap()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(unpacked.len(), 1, "{unpacked:?}");
    for name in builtin_skills() {
        let skill_md = unpacked[0].join(name).join("SKILL.md");
        let contents = std::fs::read_to_string(&skill_md).unwrap();
        assert!(contents.contains(&format!("name: {name}")), "{contents}");
        // The list names the directory each skill was found in.
        assert!(
            run.stdout
                .contains(&skill_md.parent().unwrap().display().to_string()),
            "{}",
            run.stdout
        );
    }
    assert!(unpacked[0].join(".unpacked").is_file());

    // A second run finds the unpacked files and does not unpack again.
    let again = workspace.run(&["skill", "list"]);
    assert_eq!(again.stdout, run.stdout);
    assert_eq!(
        std::fs::read_dir(&cache).unwrap().flatten().count(),
        1,
        "only the unpacked directory"
    );
}

#[test]
fn install_pack_and_remove_manage_a_skill() {
    let workspace = Workspace::new();
    let source = workspace.write("src-demo/SKILL.md", DEMO_SKILL_MD);
    workspace.write("src-demo/scripts/run.mjs", "console.log(1);");
    workspace.write("src-demo/node_modules/junk/index.js", "junk");
    let source_dir = source.parent().unwrap().to_path_buf();
    let user_dir = workspace.home.join(".autoclaw").join("skills");

    let run = workspace.run(&["skill", "install", text(&source_dir)]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains(&format!(
            "Installed skill 'demo-skill' (2 files) -> {}",
            user_dir.join("demo-skill").display()
        )),
        "{}",
        run.stdout
    );
    assert!(user_dir.join("demo-skill/scripts/run.mjs").is_file());
    assert!(!user_dir.join("demo-skill/node_modules").exists());

    let run = workspace.run(&["skill", "list"]);
    assert!(
        run.stdout.contains("demo-skill v1.0.0 [user]"),
        "{}",
        run.stdout
    );
    // The user skill is listed beside the built-in ones, if this build has any.
    assert!(
        run.stdout
            .contains(&format!("Skills ({}):", builtin_skills().len() + 1)),
        "{}",
        run.stdout
    );

    let zip = workspace.path().join("demo.zip");
    let run = workspace.run(&["skill", "pack", text(&source_dir), "-o", text(&zip)]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("Packed 'demo-skill' (2 files) -> "),
        "{}",
        run.stdout
    );
    assert!(zip.is_file());

    let run = workspace.run(&["skill", "remove", "demo-skill"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.contains("Removed skill 'demo-skill'."),
        "{}",
        run.stdout
    );
    assert!(!user_dir.join("demo-skill").exists());

    // The packed zip installs back what was packed.
    let run = workspace.run(&["skill", "install", text(&zip)]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(user_dir.join("demo-skill/scripts/run.mjs").is_file());

    // The project scope goes to .autoclaw/skills/ of the current directory.
    let run = workspace.run(&["skill", "install", text(&zip), "-p"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(workspace
        .path()
        .join(".autoclaw/skills/demo-skill/SKILL.md")
        .is_file());
}

#[test]
fn built_in_and_project_skills_are_not_removed_and_unknown_ones_are_reported() {
    let workspace = Workspace::new();
    if let Some(builtin) = builtin_skills().first() {
        let run = workspace.run(&["skill", "remove", builtin]);
        assert_eq!(run.code, 1);
        assert!(
            run.stderr.contains(&format!(
                "'{builtin}' is a built-in skill and cannot be removed."
            )),
            "{}",
            run.stderr
        );
    }
    let run = workspace.run(&["skill", "remove", "no-such-skill"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.contains("Skill 'no-such-skill' not found."),
        "{}",
        run.stderr
    );

    // A project skill is never removed by AutoClaw.
    let source = workspace.write("demo/SKILL.md", DEMO_SKILL_MD);
    let source_dir = source.parent().unwrap().to_path_buf();
    let run = workspace.run(&["skill", "install", text(&source_dir), "-p"]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    let run = workspace.run(&["skill", "remove", "demo-skill"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr
            .contains("'demo-skill' lives in .autoclaw/skills/ — delete it manually."),
        "{}",
        run.stderr
    );
    assert!(source_dir.join("SKILL.md").is_file());
}

#[test]
fn install_reports_a_missing_target_and_a_package_that_is_not_a_skill() {
    let workspace = Workspace::new();
    let run = workspace.run(&["skill", "install", "missing.zip"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.contains("Error: target not found: missing.zip"),
        "{}",
        run.stderr
    );

    let plain = workspace.write("plain/readme.txt", "not a skill");
    let run = workspace.run(&["skill", "install", text(plain.parent().unwrap())]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.contains("is not a skill (no SKILL.md)"),
        "{}",
        run.stderr
    );

    // A URL that is not https is not downloaded: it is taken as a file
    // name, as in 1.x.
    let run = workspace.run(&["skill", "install", "http://example.com/skill.zip"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr
            .contains("Error: target not found: http://example.com/skill.zip"),
        "{}",
        run.stderr
    );
}
