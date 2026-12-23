//! Embeds the built-in skill packages: `skills/` is zipped at build time
//! and `src/skills.rs` unpacks the archive into the cache directory when it
//! is first needed, so a Docker image or a bare executable carries the
//! skills without Node or a source tree. The writer is the program's own,
//! included by path.
//!
//! A skill is built in only where it can be run. The three skills of
//! `skills/` all end in a rendering, which a build without the `render`
//! feature cannot do, so such a build embeds an empty archive and carries
//! none of them.

// The reader half is not used here; the program's own tests cover it.
#[allow(dead_code)]
#[path = "src/zip.rs"]
mod zip;

use std::path::{Path, PathBuf};

use zip::ZipEntry;

/// Directory contents that are development-only and never shipped.
const SKIPPED: &[&str] = &["node_modules", ".git", "__MACOSX"];
/// Skills whose last step is a rendering: `render_image`, `render_pdf` or
/// `autoclaw render`. A build without the `render` feature has none of
/// these and leaves the skills out.
const NEEDS_RENDER: &[&str] = &["code2media", "invoice-maker", "poster-maker"];

fn main() {
    let skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
    println!("cargo:rerun-if-changed=skills");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_RENDER");
    let render = std::env::var_os("CARGO_FEATURE_RENDER").is_some();
    let mut files = Vec::new();
    collect(&skills, "", render, &mut files);
    // Sorted, so the archive depends on content only.
    files.sort_by(|a, b| a.path.cmp(&b.path));
    // An empty archive: the executable carries no built-in skills.
    let archive = if files.is_empty() {
        Vec::new()
    } else {
        zip::create_zip(&files).expect("zipping the built-in skills")
    };
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("builtin-skills.zip");
    std::fs::write(&out, archive).expect("writing the embedded skills archive");
}

fn collect(dir: &Path, prefix: &str, render: bool, files: &mut Vec<ZipEntry>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if SKIPPED.contains(&name.as_str()) || name == ".DS_Store" {
            continue;
        }
        let path = dir.join(&name);
        let child = if prefix.is_empty() {
            name.clone()
        } else {
            format!("{prefix}/{name}")
        };
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        // A skill this build cannot run.
        if prefix.is_empty()
            && file_type.is_dir()
            && !render
            && NEEDS_RENDER.contains(&name.as_str())
        {
            continue;
        }
        if file_type.is_dir() {
            collect(&path, &child, render, files);
        } else if file_type.is_file() {
            files.push(ZipEntry {
                path: child,
                data: std::fs::read(&path).expect("reading a skill file"),
            });
        }
    }
}
