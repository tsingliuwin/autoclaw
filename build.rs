//! Embeds the built-in skill packages: `skills/` is zipped at build time
//! and `src/skills.rs` unpacks the archive into the cache directory when it
//! is first needed, so a Docker image or a bare executable carries the
//! skills without Node or a source tree. The writer is the program's own,
//! included by path.

// The reader half is not used here; the program's own tests cover it.
#[allow(dead_code)]
#[path = "src/zip.rs"]
mod zip;

use std::path::{Path, PathBuf};

use zip::ZipEntry;

/// Directory contents that are development-only and never shipped.
const SKIPPED: &[&str] = &["node_modules", ".git", "__MACOSX"];

fn main() {
    let skills = Path::new(env!("CARGO_MANIFEST_DIR")).join("skills");
    println!("cargo:rerun-if-changed=skills");
    let mut files = Vec::new();
    collect(&skills, "", &mut files);
    // Sorted, so the archive depends on content only.
    files.sort_by(|a, b| a.path.cmp(&b.path));
    let archive = zip::create_zip(&files).expect("zipping the built-in skills");
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap()).join("builtin-skills.zip");
    std::fs::write(&out, archive).expect("writing the embedded skills archive");
}

fn collect(dir: &Path, prefix: &str, files: &mut Vec<ZipEntry>) {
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
        if file_type.is_dir() {
            collect(&path, &child, files);
        } else if file_type.is_file() {
            files.push(ZipEntry {
                path: child,
                data: std::fs::read(&path).expect("reading a skill file"),
            });
        }
    }
}
