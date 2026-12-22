//! The `autoclaw skill` subcommands: list, install, remove and pack.

use std::path::Path;

use crate::cli::SkillAction;
use crate::skills::{self, RemoveResult, SkillMeta};
use crate::ui;

/// Runs a `skill` command; returns the process exit code.
pub async fn run(action: SkillAction) -> i32 {
    match action {
        SkillAction::List => list(),
        SkillAction::Install { target, project } => install(&target, project).await,
        SkillAction::Remove { name } => remove(&name),
        SkillAction::Pack { dir, output } => pack(&dir, output.as_deref()),
    }
}

fn list() -> i32 {
    let discovery = skills::discover_skills(&skills::default_skill_scopes());
    for warning in &discovery.warnings {
        println!("{}", ui::dim(format!("  ! {warning}")));
    }
    if discovery.skills.is_empty() {
        println!("No skills found. Install one with: autoclaw skill install <zip-or-dir>");
        return 0;
    }
    println!(
        "{}",
        ui::bold_cyan(format!("Skills ({}):\n", discovery.skills.len()))
    );
    for skill in &discovery.skills {
        let (title, description) = summarize(skill);
        println!("  {title}");
        println!("    {description}");
        println!("    {}", ui::dim(skill.dir.display().to_string()));
    }
    println!(
        "{}",
        ui::dim(
            "\nSkills run inside chat/batch automatically: the agent sees a skill list and reads a matched SKILL.md on demand."
        )
    );
    0
}

/// How `skill list` shows a skill: the `name vversion [scope]` title and
/// its description on one line, cut after 100 characters. The Chinese
/// description is preferred, then the English one, then the plain one.
fn summarize(skill: &SkillMeta) -> (String, String) {
    let version = skill
        .version
        .as_ref()
        .map(|version| ui::dim(format!(" v{version}")))
        .unwrap_or_default();
    let title = format!(
        "{}{} {}",
        ui::bold(&skill.name),
        version,
        ui::dim(format!("[{}]", skill.source.as_str()))
    );
    let description = skill
        .description_zh
        .as_deref()
        .or(skill.description_en.as_deref())
        .unwrap_or(&skill.description);
    let flat = description.split_whitespace().collect::<Vec<_>>().join(" ");
    let shown = if description.chars().count() > 100 {
        format!("{}…", flat.chars().take(100).collect::<String>())
    } else {
        flat
    };
    (title, shown)
}

async fn install(target: &str, project: bool) -> i32 {
    let scope = project.then(|| {
        std::env::current_dir()
            .unwrap_or_default()
            .join(".autoclaw")
            .join("skills")
    });
    let installed = if target.starts_with("https://") {
        skills::install_skill_from_url(target, scope.as_deref()).await
    } else {
        skills::install_skill(Path::new(target), scope.as_deref())
    };
    match installed {
        Ok(installed) => {
            println!(
                "{}",
                ui::green(format!(
                    "Installed skill '{}' ({} files) -> {}",
                    installed.name,
                    installed.files,
                    installed.dir.display()
                ))
            );
            println!("{}", ui::dim("Verify with: autoclaw skill list"));
            0
        }
        Err(message) => fail(&message),
    }
}

fn remove(name: &str) -> i32 {
    match skills::remove_skill(name, None, None) {
        RemoveResult::Removed => {
            println!("{}", ui::green(format!("Removed skill '{name}'.")));
            0
        }
        RemoveResult::Builtin => fail(&format!(
            "'{name}' is a built-in skill and cannot be removed."
        )),
        RemoveResult::Project => fail(&format!(
            "'{name}' lives in .autoclaw/skills/ — delete it manually."
        )),
        RemoveResult::NotFound => fail(&format!("Skill '{name}' not found.")),
    }
}

fn pack(dir: &Path, output: Option<&Path>) -> i32 {
    match skills::pack_skill(dir, output) {
        Ok(packed) => {
            println!(
                "{}",
                ui::green(format!(
                    "Packed '{}' ({} files) -> {}",
                    packed.name,
                    packed.file_count,
                    packed.zip_path.display()
                ))
            );
            0
        }
        Err(message) => fail(&message),
    }
}

fn fail(message: &str) -> i32 {
    eprintln!("{}", ui::red(format!("Error: {message}")));
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn skill(name: &str, version: Option<&str>, source: skills::SkillSource) -> SkillMeta {
        SkillMeta {
            name: name.to_string(),
            display_name: None,
            description: String::new(),
            description_zh: None,
            description_en: None,
            version: version.map(str::to_string),
            author: None,
            category: None,
            disable_model_invocation: None,
            user_invocable: None,
            source,
            dir: PathBuf::from("/skills").join(name),
            skill_md_path: PathBuf::from("/skills").join(name).join("SKILL.md"),
        }
    }

    #[test]
    fn a_skill_is_shown_with_its_version_scope_and_one_line_description() {
        let mut demo = skill("demo", Some("1.2.0"), skills::SkillSource::User);
        demo.description = "Renders   demo cards\nfrom HTML".to_string();
        let (title, description) = summarize(&demo);
        assert_eq!(title, "demo v1.2.0 [user]");
        assert_eq!(description, "Renders demo cards from HTML");

        let (title, description) = summarize(&skill("bare", None, skills::SkillSource::Builtin));
        assert_eq!(title, "bare [builtin]");
        assert_eq!(description, "");
    }

    #[test]
    fn long_descriptions_are_cut_after_100_characters() {
        let mut long = skill("long", None, skills::SkillSource::Project);
        long.description = "word ".repeat(30);
        let (_, description) = summarize(&long);
        assert_eq!(description.chars().count(), 101);
        assert!(description.ends_with('…'));
    }

    #[test]
    fn the_chinese_description_is_preferred_when_there_is_one() {
        let mut localized = skill("localized", None, skills::SkillSource::Builtin);
        localized.description = "English text".to_string();
        localized.description_en = Some("English text".to_string());
        localized.description_zh = Some("中文说明".to_string());
        let (_, description) = summarize(&localized);
        assert_eq!(description, "中文说明");
    }
}
