//! `autoclaw render` and `autoclaw render-series`: the rendering scripts
//! of the built-in skills as commands of the program itself, with the same
//! arguments and the same output, so a render needs no Node. Everything is
//! printed the way the scripts print it: `OK …` on stdout, warnings and the
//! font list on stderr, `Error: …` and exit code 1 on failure.
//!
//! Part of the `render` feature.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use regex::Regex;
use serde_json::Value;

use crate::cli::{RenderArgs, RenderSeriesArgs};
use crate::render::{
    fonts::{FontChoice, FontSet},
    render_animation_document, render_image, render_pdf, render_svg_document, Animation,
    AnimationFormat, ImageFormat, Margin, PageSize, PdfRequest,
};

/// `autoclaw render`; the exit code is 0 or 1.
pub fn render(args: RenderArgs) -> i32 {
    let Some(html_file) = args.html.as_deref() else {
        return fail("'--html <file>' is required (an HTML fragment file to render).");
    };
    let Some(output) = args.output.as_deref() else {
        return fail("'-o/--output <file>' is required.");
    };
    let template = match std::fs::read_to_string(html_file) {
        Ok(template) => template,
        Err(err) => return fail(&format!("cannot read {}: {err}", html_file.display())),
    };
    if template.trim().is_empty() {
        return fail(&format!("{} is empty.", html_file.display()));
    }
    let css = match args.css.as_deref() {
        Some(file) => match std::fs::read_to_string(file) {
            Ok(css) => Some(css),
            Err(err) => return fail(&format!("cannot read {}: {err}", file.display())),
        },
        None => None,
    };

    // --no-fonts wins, then the --font files, then the system fonts.
    let (fonts, auto_detected) = if args.no_fonts {
        (FontSet::empty(), false)
    } else if args.font.is_empty() {
        (FontSet::load(&FontChoice::Auto.paths()), true)
    } else {
        (FontSet::load(&args.font), false)
    };
    let names = fonts.families();
    eprintln!(
        "Fonts: {}",
        if fonts.is_empty() {
            "none (--no-fonts)".to_string()
        } else {
            names.join(", ")
        }
    );
    for skipped in fonts.skipped() {
        eprintln!("Warning: cannot register font {skipped}");
    }
    for warning in lint_template(&template, names, auto_detected) {
        eprintln!("Warning: {warning}");
    }

    let width = args.width.unwrap_or(1200);
    let height = args.height.unwrap_or(630);
    match render_document(
        &args,
        &template,
        css.as_deref(),
        width,
        height,
        &fonts,
        output,
    ) {
        Ok(report) => {
            println!("{report}");
            0
        }
        Err(err) => fail(&format!("rendering: {err}")),
    }
}

/// Renders one document and writes it; the `OK …` line is the Ok value.
fn render_document(
    args: &RenderArgs,
    template: &str,
    css: Option<&str>,
    width: u32,
    height: u32,
    fonts: &FontSet,
    output: &Path,
) -> Result<String, String> {
    // PDF mode.
    if args.pdf {
        let size_name = args.size.as_deref().unwrap_or("a4").to_lowercase();
        let Some(size) = PageSize::parse(&size_name) else {
            return Err(format!(
                "invalid page size '{size_name}'. Supported: {}.",
                PageSize::NAMES.join(", ")
            ));
        };
        let bytes = render_pdf(
            &PdfRequest {
                template,
                css,
                size,
                landscape: args.landscape,
                margin: Margin::Auto,
                header: args.header.as_deref(),
                footer: args.footer.as_deref(),
                title: args.title.as_deref(),
                outline: args.outline,
            },
            fonts.context(),
        )?;
        write_output(output, &bytes)?;
        return Ok(format!(
            "OK PDF {} {} bytes -> {}",
            size_name,
            bytes.len(),
            output.display()
        ));
    }

    // Animation mode.
    if let Some(requested) = args.animation.as_deref() {
        let Some(format) = AnimationFormat::parse(requested) else {
            return Err(format!(
                "invalid animation format '{requested}'. Supported: {}.",
                AnimationFormat::NAMES.join(", ")
            ));
        };
        let bytes = render_animation_document(
            template,
            css,
            width,
            height,
            Animation {
                fps: args.fps.unwrap_or(30),
                duration_ms: args.duration.unwrap_or(1000),
                format,
            },
            fonts.context(),
        )?;
        write_output(output, &bytes)?;
        let label = match format {
            AnimationFormat::Webp => "WEBP",
            AnimationFormat::Gif => "GIF",
            AnimationFormat::Apng => "APNG",
        };
        return Ok(format!(
            "OK animation {label} {width}x{height} {} bytes -> {}",
            bytes.len(),
            output.display()
        ));
    }

    // A still image or an SVG. Without --format the output file's extension
    // decides.
    let format = args
        .format
        .as_deref()
        .map(str::to_string)
        .or_else(|| {
            output
                .extension()
                .map(|extension| extension.to_string_lossy().into_owned())
        })
        .unwrap_or_default()
        .to_lowercase();
    if format == "svg" {
        let svg = render_svg_document(template, css, width, height, fonts.context())?;
        write_output(output, svg.as_bytes())?;
        return Ok(format!(
            "OK SVG {width}x{height} {} bytes -> {}",
            svg.len(),
            output.display()
        ));
    }
    let image_format = match format.as_str() {
        "png" => ImageFormat::Png,
        "jpeg" | "jpg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        _ => {
            return Err(format!(
                "invalid format '{format}'. Supported: png, jpeg, webp, svg (or use --pdf / --animation)."
            ));
        }
    };
    let quality = args
        .quality
        .filter(|_| !matches!(image_format, ImageFormat::Png))
        .map(|quality| quality.min(100) as u8);
    let bytes = render_image(
        template,
        css,
        width,
        height,
        image_format,
        quality,
        fonts.context(),
    )?;
    write_output(output, &bytes)?;
    let label = if format == "jpg" {
        "JPEG".to_string()
    } else {
        format.to_uppercase()
    };
    Ok(format!(
        "OK {label} {width}x{height} {} bytes -> {}",
        bytes.len(),
        output.display()
    ))
}

/// `autoclaw render-series`; the exit code is 0 or 1.
pub fn render_series(args: RenderSeriesArgs) -> i32 {
    let Some(template_file) = args.template.as_deref() else {
        return fail("'--template <file>' is required (the shared series template).");
    };
    let Some(data_file) = args.data.as_deref() else {
        return fail(
            "'--data <file>' is required (JSON with optional width/height, shared, pages).",
        );
    };
    let Some(out_dir) = args.outdir.as_deref() else {
        return fail("'--outdir <dir>' is required.");
    };
    let template = match std::fs::read_to_string(template_file) {
        Ok(template) => template,
        Err(err) => return fail(&format!("cannot read {}: {err}", template_file.display())),
    };
    let data = match std::fs::read_to_string(data_file) {
        Ok(text) => match serde_json::from_str::<Value>(&text) {
            Ok(data) => data,
            Err(err) => return fail(&format!("{} is not valid JSON: {err}", data_file.display())),
        },
        Err(err) => return fail(&format!("cannot read {}: {err}", data_file.display())),
    };
    let Some(pages) = data.get("pages").and_then(Value::as_array) else {
        return fail("data JSON must contain a non-empty \"pages\" array.");
    };
    if pages.is_empty() {
        return fail("data JSON must contain a non-empty \"pages\" array.");
    }

    // The command line wins, then the data file, then the poster defaults.
    let from_data = |key: &str| {
        data.get(key)
            .and_then(Value::as_f64)
            .filter(|value| *value >= 1.0)
            .map(|value| value as u32)
    };
    let width = args.width.or_else(|| from_data("width")).unwrap_or(1080);
    let height = args.height.or_else(|| from_data("height")).unwrap_or(1440);

    if let Err(err) = std::fs::create_dir_all(out_dir) {
        return fail(&format!("cannot create {}: {err}", out_dir.display()));
    }
    let placeholder = Regex::new(r"\{\{(\w+)\}\}").expect("a valid pattern");
    let digits = pages.len().to_string().len().max(2);
    for (index, page) in pages.iter().enumerate() {
        let number = index + 1;
        let mut tokens = std::collections::BTreeMap::<String, Value>::new();
        tokens.insert("PAGE".to_string(), Value::String(pad(number, digits)));
        tokens.insert("TOTAL".to_string(), Value::String(pad(pages.len(), digits)));
        if let Some(shared) = data.get("shared").and_then(Value::as_object) {
            for (key, value) in shared {
                tokens.insert(key.clone(), value.clone());
            }
        }
        if let Some(own) = page.as_object() {
            for (key, value) in own {
                tokens.insert(key.clone(), value.clone());
            }
        }
        let filled = placeholder
            .replace_all(&template, |captures: &regex::Captures<'_>| {
                let key = &captures[1];
                match tokens.get(key).and_then(token_string) {
                    Some(value) => value,
                    None => {
                        eprintln!("Warning: page {number}: no value for {{{{{key}}}}}, left as-is");
                        captures[0].to_string()
                    }
                }
            })
            .into_owned();
        let base = out_dir.join(pad(number, digits));
        let html = PathBuf::from(format!("{}.html", base.display()));
        if let Err(err) = std::fs::write(&html, &filled) {
            return fail(&format!("cannot write {}: {err}", html.display()));
        }
        let extension = args.format.as_deref().unwrap_or("png");
        let page_args = RenderArgs {
            html: Some(html),
            output: Some(PathBuf::from(format!("{}.{extension}", base.display()))),
            width: Some(width),
            height: Some(height),
            format: args.format.clone(),
            font: args.font.clone(),
            no_fonts: args.no_fonts,
            ..RenderArgs::default()
        };
        if render(page_args) != 0 {
            return fail(&format!("page {number} failed; stopping."));
        }
    }
    println!(
        "OK series: {} pages ({width}x{height}) -> {}",
        pages.len(),
        out_dir.display()
    );
    0
}

/// A page number, zero-padded to at least two digits and to the width of
/// the last page's number.
fn pad(number: usize, digits: usize) -> String {
    format!("{number:0>width$}", width = digits)
}

/// A token value as the script prints it: strings as they are, numbers and
/// booleans in their plain form, `null` as `null`.
fn token_string(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        Value::Bool(flag) => Some(flag.to_string()),
        Value::Null => Some("null".to_string()),
        // The script would print "[object Object]"; the JSON is more useful.
        other => Some(other.to_string()),
    }
}

/// Creates the directory of `path` and writes `bytes` to it; a relative
/// path is taken from the working directory.
fn write_output(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let absolute = std::env::current_dir().unwrap_or_default().join(path);
    if let Some(parent) = absolute
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    std::fs::write(&absolute, bytes)
        .map_err(|err| format!("cannot write {}: {err}", absolute.display()))
}

fn fail(message: &str) -> i32 {
    eprintln!("Error: {message}");
    1
}

/// The two silent failures of a template, checked before rendering: Tailwind
/// utilities typed into `class="…"`, where they are not compiled, and CJK
/// text on a machine where no CJK font was found. Warnings go on; the render
/// still runs.
fn lint_template(html: &str, font_names: &[String], fonts_auto_detected: bool) -> Vec<String> {
    static UTILITY: OnceLock<Regex> = OnceLock::new();
    static STYLE_BLOCKS: OnceLock<Regex> = OnceLock::new();
    static CLASS_ATTRIBUTES: OnceLock<Regex> = OnceLock::new();
    static CJK_FONT: OnceLock<Regex> = OnceLock::new();
    static CJK_TEXT: OnceLock<Regex> = OnceLock::new();
    static TAGS: OnceLock<Regex> = OnceLock::new();
    let utility = UTILITY.get_or_init(|| {
        Regex::new(
            r"^(text-|bg-|w-|h-|min-w-|max-w-|flex|gap-|p[xytlrb]?-|m[xytlrb]?-|rounded|font-|items-|justify-|self-|content-|space-|leading-|tracking-|border|grid|absolute|relative|sticky|inset-|top-|bottom-|left-|right-|z-|opacity-|shadow|from-|via-|to-|overflow-|object-|shrink-|grow-)",
        )
        .expect("a valid pattern")
    });
    let style_blocks = STYLE_BLOCKS
        .get_or_init(|| Regex::new(r"(?is)<style[^>]*>(.*?)</style>").expect("a valid pattern"));
    let class_attributes = CLASS_ATTRIBUTES
        .get_or_init(|| Regex::new(r#"class=["']([^"']*)["']"#).expect("a valid pattern"));
    let cjk_font = CJK_FONT.get_or_init(|| {
        Regex::new(r"(?i)msyh|simhei|simsun|kaiti|fangsong|dengxian|pingfang|hiragino|notosanscjk|notoserifcjk|sourcehan|wqy|sarasa|zenhei")
            .expect("a valid pattern")
    });
    let cjk_text = CJK_TEXT.get_or_init(|| {
        Regex::new(r"[\u{3040}-\u{30ff}\u{3400}-\u{4dbf}\u{4e00}-\u{9fff}\u{f900}-\u{faff}\u{ac00}-\u{d7af}]").expect("a valid pattern")
    });
    let tags = TAGS.get_or_init(|| Regex::new(r"<[^>]*>").expect("a valid pattern"));

    let style_css: String = style_blocks
        .captures_iter(html)
        .map(|captures| captures.get(1).map_or("", |block| block.as_str()))
        .collect::<Vec<_>>()
        .join("\n");
    let mut warnings = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for captures in class_attributes.captures_iter(html) {
        for token in captures[1].split_whitespace() {
            if seen.contains(token)
                || !utility.is_match(token)
                || style_css.contains(&format!(".{token}"))
            {
                continue;
            }
            seen.insert(token.to_string());
            warnings.push(format!(
                "class 里的 \"{token}\" 不会按 Tailwind 编译(工具类必须写在 tw 属性);若它不是 <style> 选择器请移到 tw"
            ));
        }
    }
    let has_cjk_font = font_names.iter().any(|name| cjk_font.is_match(name));
    let text = tags.replace_all(html, " ");
    if fonts_auto_detected && !font_names.is_empty() && !has_cjk_font && cjk_text.is_match(&text) {
        warnings.push(
            "模板含中日韩文字,但未探测到 CJK 字体,中文会渲染成方块:安装 font-noto-cjk(Alpine)/fonts-noto-cjk(Debian),或用 --font 指定字体文件".to_string(),
        );
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lint_reports_utilities_in_the_class_attribute_once() {
        let html = r#"<div class="flex items-center bg-blue-500 w-full"><span class="flex">x</span></div>"#;
        let warnings = lint_template(html, &[], false);
        let reported: Vec<&String> = warnings
            .iter()
            .filter(|warning| warning.contains("不会按 Tailwind 编译"))
            .collect();
        assert_eq!(reported.len(), 4, "each utility once: {warnings:?}");
        for utility in [
            "\"flex\"",
            "\"items-center\"",
            "\"bg-blue-500\"",
            "\"w-full\"",
        ] {
            assert!(
                reported.iter().any(|warning| warning.contains(utility)),
                "{utility}: {warnings:?}"
            );
        }
    }

    #[test]
    fn the_lint_keeps_quiet_for_classes_a_style_block_defines_and_for_plain_classes() {
        let html = r#"<style>.w-full { width: 100% }</style><div class="w-full card"><span class="w-full">x</span></div>"#;
        assert!(lint_template(html, &[], false).is_empty());
    }

    #[test]
    fn the_lint_warns_about_cjk_text_without_a_cjk_font_only_when_fonts_were_detected() {
        let html = "<div class=\"card\">中文</div>";
        assert!(lint_template(html, &["arial".to_string()], true)[0].contains("未探测到 CJK 字体"));
        // With a CJK font, without any font, or with fonts given by hand: nothing.
        assert!(lint_template(html, &["msyh".to_string(), "arial".to_string()], true).is_empty());
        assert!(lint_template(html, &[], true).is_empty());
        assert!(lint_template(html, &["arial".to_string()], false).is_empty());
        // Text in attributes does not count, only text between tags.
        assert!(lint_template(
            "<div title=\"中文\">Latin</div>",
            &["arial".to_string()],
            true
        )
        .is_empty());
    }

    #[test]
    fn a_series_page_fills_its_tokens_from_the_page_the_shared_values_and_the_counters() {
        let dir = tempfile::tempdir().unwrap();
        let template = dir.path().join("series.html");
        std::fs::write(
            &template,
            "<div>{{TITLE}} {{PAGE}}/{{TOTAL}} {{SHARED}} {{MISSING}} {{N}}</div>",
        )
        .unwrap();
        let data = dir.path().join("series.json");
        std::fs::write(
            &data,
            r#"{"width": 200, "height": 100, "shared": {"SHARED": "brand"}, "pages": [{"TITLE": "One"}, {"TITLE": "Two", "N": 3}]}"#,
        )
        .unwrap();
        let out = dir.path().join("out");
        let code = render_series(RenderSeriesArgs {
            template: Some(template),
            data: Some(data),
            outdir: Some(out.clone()),
            no_fonts: true,
            ..RenderSeriesArgs::default()
        });
        assert_eq!(code, 0);
        let first = std::fs::read_to_string(out.join("01.html")).unwrap();
        assert_eq!(first, "<div>One 01/02 brand {{MISSING}} {{N}}</div>");
        let second = std::fs::read_to_string(out.join("02.html")).unwrap();
        assert_eq!(second, "<div>Two 02/02 brand {{MISSING}} 3</div>");
        assert!(out.join("01.png").is_file() && out.join("02.png").is_file());
    }

    #[test]
    fn a_series_stops_at_the_first_failing_page() {
        let dir = tempfile::tempdir().unwrap();
        let template = dir.path().join("series.html");
        // The width comes from the data file and is too large for a canvas.
        std::fs::write(&template, "<div>{{PAGE}}</div>").unwrap();
        let data = dir.path().join("series.json");
        std::fs::write(&data, r#"{"width": 999999, "pages": [{}, {}]}"#).unwrap();
        let code = render_series(RenderSeriesArgs {
            template: Some(template),
            data: Some(data),
            outdir: Some(dir.path().join("out")),
            no_fonts: true,
            ..RenderSeriesArgs::default()
        });
        assert_eq!(code, 1);
    }

    #[test]
    fn a_series_refuses_data_without_pages() {
        let dir = tempfile::tempdir().unwrap();
        let template = dir.path().join("series.html");
        std::fs::write(&template, "<div></div>").unwrap();
        let data = dir.path().join("series.json");
        std::fs::write(&data, r#"{"pages": []}"#).unwrap();
        assert_eq!(
            render_series(RenderSeriesArgs {
                template: Some(template),
                data: Some(data),
                outdir: Some(dir.path().join("out")),
                ..RenderSeriesArgs::default()
            }),
            1
        );
    }

    #[test]
    fn a_token_prints_like_the_script() {
        assert_eq!(
            token_string(&Value::String("x".into())).as_deref(),
            Some("x")
        );
        assert_eq!(token_string(&serde_json::json!(3)).as_deref(), Some("3"));
        assert_eq!(
            token_string(&serde_json::json!(3.5)).as_deref(),
            Some("3.5")
        );
        assert_eq!(
            token_string(&serde_json::json!(true)).as_deref(),
            Some("true")
        );
        assert_eq!(
            token_string(&serde_json::json!(null)).as_deref(),
            Some("null")
        );
    }

    #[test]
    fn page_numbers_are_padded_to_the_widest_number() {
        assert_eq!(pad(1, 2), "01");
        assert_eq!(pad(12, 2), "12");
        assert_eq!(pad(7, 3), "007");
    }
}
