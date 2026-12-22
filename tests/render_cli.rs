//! The `render` and `render-series` commands end to end, with the real
//! executable: the arguments, the `OK …` line on stdout, the warnings on
//! stderr and the exit codes are those of the skills' render scripts.
#![cfg(feature = "render")]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use tempfile::TempDir;

fn autoclaw() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_autoclaw"))
}

/// A scratch directory the command runs in.
struct Workspace {
    dir: TempDir,
}

impl Workspace {
    fn new() -> Workspace {
        Workspace {
            dir: tempfile::tempdir().expect("a scratch directory"),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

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
            .env("NO_COLOR", "1")
            .stdin(Stdio::null())
            .output()
            .expect("start AutoClaw");
        Run {
            code: output.status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }
}

struct Run {
    code: i32,
    stdout: String,
    stderr: String,
}

const CARD: &str = "<div tw=\"w-full h-full flex items-center justify-center bg-blue-500\"><h1 tw=\"text-4xl font-bold text-white\">Hello AutoClaw</h1></div>";

#[test]
fn renders_a_png_and_reports_it_the_way_the_script_does() {
    let workspace = Workspace::new();
    workspace.write("card.html", CARD);
    let run = workspace.run(&[
        "render",
        "--html",
        "card.html",
        "-o",
        "out/card.png",
        "--width",
        "400",
        "--height",
        "200",
        "--no-fonts",
    ]);

    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert_eq!(run.stderr, "Fonts: none (--no-fonts)\n");
    let size = std::fs::metadata(workspace.path().join("out/card.png"))
        .unwrap()
        .len();
    assert_eq!(
        run.stdout,
        format!("OK PNG 400x200 {size} bytes -> out/card.png\n")
    );
    assert!(size > 100);
    let bytes = std::fs::read(workspace.path().join("out/card.png")).unwrap();
    assert_eq!(&bytes[..4], b"\x89PNG");
}

#[test]
fn the_output_extension_decides_the_format() {
    let workspace = Workspace::new();
    workspace.write("card.html", CARD);
    let run = workspace.run(&[
        "render",
        "--html",
        "card.html",
        "-o",
        "card.svg",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.starts_with("OK SVG 1200x630 "), "{}", run.stdout);
    assert!(std::fs::read_to_string(workspace.path().join("card.svg"))
        .unwrap()
        .contains("<svg"));

    let run = workspace.run(&[
        "render",
        "--html",
        "card.html",
        "-o",
        "card.jpg",
        "--quality",
        "80",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stdout.starts_with("OK JPEG 1200x630 "),
        "{}",
        run.stdout
    );
    assert_eq!(
        &std::fs::read(workspace.path().join("card.jpg")).unwrap()[..3],
        b"\xff\xd8\xff"
    );
}

#[test]
fn an_unsupported_format_is_an_error() {
    let workspace = Workspace::new();
    workspace.write("card.html", CARD);
    let run = workspace.run(&[
        "render",
        "--html",
        "card.html",
        "-o",
        "card.bmp",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.ends_with(
            "Error: rendering: invalid format 'bmp'. Supported: png, jpeg, webp, svg (or use --pdf / --animation).\n"
        ),
        "{}",
        run.stderr
    );
    assert!(run.stdout.is_empty());
    assert!(!workspace.path().join("card.bmp").exists());
}

#[test]
fn a_template_with_tailwind_utilities_in_class_gets_a_warning_and_still_renders() {
    let workspace = Workspace::new();
    workspace.write(
        "card.html",
        "<div class=\"w-full h-full flex\"><span>Hi</span></div>",
    );
    let run = workspace.run(&[
        "render",
        "--html",
        "card.html",
        "-o",
        "card.png",
        "--width",
        "100",
        "--height",
        "100",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(
        run.stderr.contains("Warning: class 里的 \"w-full\" 不会按 Tailwind 编译(工具类必须写在 tw 属性);若它不是 <style> 选择器请移到 tw\n"),
        "{}",
        run.stderr
    );
    assert!(
        run.stderr.contains("\"h-full\"") && run.stderr.contains("\"flex\""),
        "{}",
        run.stderr
    );
    assert_eq!(run.stderr.matches("不会按 Tailwind 编译").count(), 3);
}

#[test]
fn cjk_text_without_any_font_is_not_reported_as_a_missing_cjk_font() {
    let workspace = Workspace::new();
    workspace.write("card.html", "<div class=\"card\">中文</div>");
    // The warning is about fonts that were detected but cover no CJK;
    // with no font at all there is nothing to compare against.
    let run = workspace.run(&[
        "render",
        "--html",
        "card.html",
        "-o",
        "card.png",
        "--width",
        "100",
        "--height",
        "100",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(!run.stderr.contains("CJK"), "{}", run.stderr);
}

#[test]
fn a_missing_or_empty_template_is_reported() {
    let workspace = Workspace::new();
    let run = workspace.run(&["render", "-o", "card.png"]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stderr,
        "Error: '--html <file>' is required (an HTML fragment file to render).\n"
    );

    workspace.write("card.html", "  \n");
    let run = workspace.run(&["render", "--html", "card.html"]);
    assert_eq!(run.code, 1);
    assert_eq!(run.stderr, "Error: '-o/--output <file>' is required.\n");

    let run = workspace.run(&["render", "--html", "card.html", "-o", "card.png"]);
    assert_eq!(run.code, 1);
    assert_eq!(run.stderr, "Error: card.html is empty.\n");

    let run = workspace.run(&["render", "--html", "missing.html", "-o", "card.png"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.starts_with("Error: cannot read missing.html:"),
        "{}",
        run.stderr
    );
}

#[test]
fn renders_a_pdf_with_a_title_and_a_footer() {
    let workspace = Workspace::new();
    workspace.write(
        "invoice.html",
        "<div><h1>Invoice #1024</h1><p>Consulting services for September 2026.</p></div>",
    );
    let run = workspace.run(&[
        "render",
        "--html",
        "invoice.html",
        "--pdf",
        "-o",
        "docs/invoice.pdf",
        "--size",
        "letter",
        "--title",
        "Invoice 1024",
        "--footer",
        "<div style=\"text-align:center\">Page <span class=\"pageNumber\"></span></div>",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    let bytes = std::fs::read(workspace.path().join("docs/invoice.pdf")).unwrap();
    assert_eq!(
        run.stdout,
        format!("OK PDF letter {} bytes -> docs/invoice.pdf\n", bytes.len())
    );
    assert_eq!(&bytes[..5], b"%PDF-");
    assert!(String::from_utf8_lossy(&bytes).contains("/Title(Invoice 1024)"));

    let run = workspace.run(&[
        "render",
        "--html",
        "invoice.html",
        "--pdf",
        "--size",
        "a10",
        "-o",
        "x.pdf",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stderr,
        "Fonts: none (--no-fonts)\nError: rendering: invalid page size 'a10'. Supported: a3, a4, a5, b4, b5, letter, legal, ledger.\n"
    );
}

#[test]
fn renders_an_animation_in_each_container() {
    let workspace = Workspace::new();
    workspace.write(
        "anim.html",
        "<style>@keyframes spin { to { transform: rotate(360deg) } }</style><div tw=\"w-full h-full bg-slate-900\"><div style=\"width:80px;height:80px;border-radius:16px;background:#3b82f6;animation:spin 1s linear infinite\"></div></div>",
    );
    for (format, signature) in [
        ("webp", &b"RIFF"[..]),
        ("gif", &b"GIF"[..]),
        ("apng", &b"\x89PNG"[..]),
    ] {
        let run = workspace.run(&[
            "render",
            "--html",
            "anim.html",
            "-o",
            &format!("anim.{format}"),
            "--animation",
            format,
            "--fps",
            "10",
            "--duration",
            "300",
            "--width",
            "200",
            "--height",
            "200",
            "--no-fonts",
        ]);
        assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
        let bytes = std::fs::read(workspace.path().join(format!("anim.{format}"))).unwrap();
        assert!(
            run.stdout
                .starts_with(&format!("OK animation {} 200x200 ", format.to_uppercase())),
            "{}",
            run.stdout
        );
        assert_eq!(&bytes[..signature.len()], signature, "{format}");
    }

    let run = workspace.run(&[
        "render",
        "--html",
        "anim.html",
        "-o",
        "anim.mp4",
        "--animation",
        "mp4",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.ends_with(
            "Error: rendering: invalid animation format 'mp4'. Supported: webp, gif, apng.\n"
        ),
        "{}",
        run.stderr
    );
}

#[test]
fn a_stylesheet_file_applies_to_the_render() {
    let workspace = Workspace::new();
    workspace.write("card.html", "<div class=\"card\"><span>Hi</span></div>");
    workspace.write(
        "card.css",
        ".card { width: 100%; height: 100%; background: #ff0000 }",
    );
    let run = workspace.run(&[
        "render",
        "--html",
        "card.html",
        "--css",
        "card.css",
        "-o",
        "card.png",
        "--width",
        "32",
        "--height",
        "32",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    let png = std::fs::read(workspace.path().join("card.png")).unwrap();
    let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
    assert_eq!(&decoded.get_pixel(2, 2).0[..3], &[255, 0, 0]);
}

#[test]
fn a_series_fills_one_template_per_page_and_renders_each() {
    let workspace = Workspace::new();
    workspace.write(
        "series.html",
        "<div class=\"card\">{{TITLE}} {{PAGE}}/{{TOTAL}} {{BRAND}} {{PRICE}}</div>",
    );
    workspace.write(
        "series.json",
        r#"{"width": 200, "height": 100, "shared": {"BRAND": "ACME"}, "pages": [{"TITLE": "One"}, {"TITLE": "Two", "PRICE": 12.5}]}"#,
    );
    let run = workspace.run(&[
        "render-series",
        "--template",
        "series.html",
        "--data",
        "series.json",
        "--outdir",
        "series",
        "--no-fonts",
    ]);

    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("series/01.html")).unwrap(),
        "<div class=\"card\">One 01/02 ACME {{PRICE}}</div>"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.path().join("series/02.html")).unwrap(),
        "<div class=\"card\">Two 02/02 ACME 12.5</div>"
    );
    // The first page misses a token; the warning names the page.
    assert!(
        run.stderr
            .contains("Warning: page 1: no value for {{PRICE}}, left as-is\n"),
        "{}",
        run.stderr
    );
    assert!(!run.stderr.contains("page 2: no value"), "{}", run.stderr);
    assert_eq!(
        run.stderr.matches("Fonts: none (--no-fonts)").count(),
        2,
        "{}",
        run.stderr
    );
    assert!(
        run.stdout.contains("OK PNG 200x100 ")
            && run
                .stdout
                .contains("OK series: 2 pages (200x100) -> series\n"),
        "{}",
        run.stdout
    );
    assert!(workspace.path().join("series/01.png").is_file());
    assert!(workspace.path().join("series/02.png").is_file());
}

#[test]
fn a_series_takes_its_size_from_the_command_line_over_the_data_file() {
    let workspace = Workspace::new();
    workspace.write("series.html", "<div>{{PAGE}}</div>");
    workspace.write(
        "series.json",
        r#"{"width": 200, "height": 100, "pages": [{}]}"#,
    );
    let run = workspace.run(&[
        "render-series",
        "--template",
        "series.html",
        "--data",
        "series.json",
        "--outdir",
        "series",
        "--width",
        "300",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 0, "{}{}", run.stdout, run.stderr);
    assert!(run.stdout.contains("OK PNG 300x100 "), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("OK series: 1 pages (300x100) -> series\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_series_reports_what_is_missing() {
    let workspace = Workspace::new();
    workspace.write("series.html", "<div></div>");
    let run = workspace.run(&[
        "render-series",
        "--data",
        "series.json",
        "--outdir",
        "series",
    ]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stderr,
        "Error: '--template <file>' is required (the shared series template).\n"
    );

    workspace.write("series.json", r#"{"pages": []}"#);
    let run = workspace.run(&[
        "render-series",
        "--template",
        "series.html",
        "--data",
        "series.json",
        "--outdir",
        "series",
    ]);
    assert_eq!(run.code, 1);
    assert_eq!(
        run.stderr,
        "Error: data JSON must contain a non-empty \"pages\" array.\n"
    );

    workspace.write("broken.json", "{not json");
    let run = workspace.run(&[
        "render-series",
        "--template",
        "series.html",
        "--data",
        "broken.json",
        "--outdir",
        "series",
    ]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr
            .starts_with("Error: broken.json is not valid JSON:"),
        "{}",
        run.stderr
    );
}

#[test]
fn a_series_stops_when_a_page_fails() {
    let workspace = Workspace::new();
    workspace.write("series.html", "<div>{{PAGE}}</div>");
    // A width no canvas can hold fails every page; the first stops the series.
    workspace.write("series.json", r#"{"width": 999999, "pages": [{}, {}]}"#);
    let run = workspace.run(&[
        "render-series",
        "--template",
        "series.html",
        "--data",
        "series.json",
        "--outdir",
        "series",
        "--no-fonts",
    ]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.ends_with("Error: page 1 failed; stopping.\n"),
        "{}",
        run.stderr
    );
    assert!(run.stdout.is_empty(), "{}", run.stdout);
    assert!(!workspace.path().join("series/02.html").exists());
}
