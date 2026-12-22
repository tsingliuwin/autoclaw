//! The rendering tools: an HTML template to an image, an SVG, an
//! animation or a paged PDF, with the fonts the template needs. Part of
//! the `render` feature.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use serde_json::{json, Value};

use super::{HandlerFuture, ToolEnv, ToolSpec};
use crate::render::{
    fonts::{FontChoice, FontSet},
    render_animation_document, render_image, render_pdf, render_svg_document, Animation,
    AnimationFormat, ImageFormat, Margin, PageSize, PdfRequest,
};

const VALID_FORMATS: &[&str] = &["png", "jpeg", "webp", "svg"];

pub static RENDER_IMAGE_TOOL: ToolSpec = ToolSpec {
    module_name: "Image Renderer (Takumi)",
    function_name: "render_image",
    definition: render_image_definition,
    is_available: None,
    handler: render_image_handler,
};

pub static RENDER_PDF_TOOL: ToolSpec = ToolSpec {
    module_name: "PDF Renderer (Takumi)",
    function_name: "render_pdf",
    definition: render_pdf_definition,
    is_available: None,
    handler: render_pdf_handler,
};

fn render_image_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "render_image",
            "description": "Render an HTML template into a precise, deterministic image (PNG/JPEG/WebP), vector SVG, or animation (animated WebP/GIF/APNG from CSS @keyframes). Fully offline — no AI, no network, no browser, renders in milliseconds. Use this when exact text, layout, colors or data matter: OG/share cards, banners, badges, certificates, data cards, charts built from divs, simple motion graphics. Style with the 'tw' attribute (Tailwind v4 utilities, e.g. <div tw=\"w-full h-full bg-blue-500\">), inline styles, or a <style> block with regular CSS classes — Tailwind utilities placed in the class attribute are NOT compiled, always use tw for them. JavaScript is NOT executed; remote images in the template would require network. For artistic or photographic imagery use generate_image instead. CJK/emoji text needs fonts: common system fonts are auto-detected when font_paths is omitted, and registered families can be referenced via font-family.",
            "parameters": {
                "type": "object",
                "properties": {
                    "template": {
                        "type": "string",
                        "description": "HTML fragment to render. Size the root to fill the canvas, e.g. '<div tw=\"w-full h-full flex flex-col items-center justify-center bg-linear-to-br from-blue-600 to-indigo-900 p-12\"><h1 tw=\"text-6xl font-bold text-white\">Monthly Report</h1></div>'. Style via the tw attribute (canonical Tailwind v4 names only — v3 names like bg-gradient-to-* are not supported, use bg-linear-to-*), inline styles, or a <style> block; a plain class attribute only matches CSS selectors, not Tailwind utilities."
                    },
                    "css": {
                        "type": "string",
                        "description": "Optional CSS stylesheet applied before rendering, e.g. 'h1 { letter-spacing: 2px; }'."
                    },
                    "width": { "type": "integer", "description": "Canvas width in px. Default 1200." },
                    "height": { "type": "integer", "description": "Canvas height in px. Default 630 (standard OG-image size)." },
                    "format": {
                        "type": "string",
                        "enum": VALID_FORMATS,
                        "description": "Output format. Default 'png'. 'svg' produces a vector document instead of a bitmap. Ignored when 'animation' is set."
                    },
                    "animation": {
                        "type": "object",
                        "description": "Render an animated image instead of a static one: CSS @keyframes in the template (via a <style> block or the animation shorthand) are sampled across the scene duration. When set, 'format' is ignored — the container format comes from animation.format.",
                        "properties": {
                            "duration_ms": { "type": "integer", "description": "Scene duration in milliseconds. Default 1000." },
                            "fps": { "type": "integer", "description": "Frames per second. Default 30." },
                            "format": { "type": "string", "enum": AnimationFormat::NAMES, "description": "Animation container format. Default 'webp'." }
                        }
                    },
                    "quality": { "type": "integer", "description": "0-100, JPEG/WebP only. Omit for lossless WebP / default JPEG quality." },
                    "font_paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Local font files (.ttf/.otf/.ttc/.woff2) to register. Omit to auto-detect common system fonts (incl. CJK/emoji). Pass [] to skip font loading (built-in Latin font only)."
                    },
                    "output_path": {
                        "type": "string",
                        "description": "File path to write the rendered image. Parent directories are created automatically."
                    }
                },
                "required": ["template", "output_path"]
            }
        }
    })
}

fn render_pdf_definition() -> Value {
    json!({
        "type": "function",
        "function": {
            "name": "render_pdf",
            "description": "Render an HTML template into a paged PDF document with selectable text and embedded subset fonts. Fully offline — no browser, no network, renders in milliseconds. Use for invoices, quotes, reports, packing slips, certificates and any structured document. Content flows across pages automatically; CSS break-before/break-after/break-inside control page breaks, and <thead> repeats on every page of a table. Optional header/footer bands repeat on every page and support page counters via <span class=\"pageNumber\"></span> and <span class=\"totalPages\"></span>. Style with inline styles, a <style> block with regular CSS classes, or the 'tw' attribute (Tailwind v4 utilities) — Tailwind utilities placed in the class attribute are NOT compiled. JavaScript is NOT executed. CJK text needs fonts: common system fonts are auto-detected when font_paths is omitted, and registered families can be referenced via font-family.",
            "parameters": {
                "type": "object",
                "properties": {
                    "template": {
                        "type": "string",
                        "description": "HTML fragment for the document body, e.g. '<div style=\"padding:32px\"><h1 style=\"font-size:24px;font-weight:700\">Invoice #1024</h1><table style=\"width:100%\">…</table></div>'. Style via inline styles, a <style> block, or the tw attribute (Tailwind v4 utilities); a plain class attribute only matches CSS selectors, not Tailwind utilities."
                    },
                    "css": { "type": "string", "description": "Optional CSS stylesheet applied before layout, e.g. 'tr { break-inside: avoid; }'." },
                    "size": { "type": "string", "enum": PageSize::NAMES, "description": "Page size. Default 'a4'." },
                    "landscape": { "type": "boolean", "description": "Swap page width and height. Default false." },
                    "margin": {
                        "description": "Page margin in CSS px: a number applied to all sides, or an object {top,right,bottom,left}. Default 'auto'.",
                        "type": ["number", "object"]
                    },
                    "header": {
                        "type": "string",
                        "description": "HTML band repeated at the top of every page, e.g. '<div class=\"text-[10px] text-gray-500\">ACME Ltd</div>'."
                    },
                    "footer": {
                        "type": "string",
                        "description": "HTML band repeated at the bottom of every page, e.g. '<div class=\"text-[10px] text-gray-500\" style=\"width:100%;text-align:center\">Page <span class=\"pageNumber\"></span> of <span class=\"totalPages\"></span></div>'."
                    },
                    "font_paths": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Local font files (.ttf/.otf/.ttc/.woff2) to register and embed. Omit to auto-detect common system fonts (incl. CJK). Pass [] to skip font loading (built-in Latin font only)."
                    },
                    "title": { "type": "string", "description": "Document title written to the PDF metadata." },
                    "outline": { "type": "boolean", "description": "Build a bookmark outline from h1-h6 headings. Default false." },
                    "output_path": {
                        "type": "string",
                        "description": "File path to write the PDF. Parent directories are created automatically."
                    }
                },
                "required": ["template", "output_path"]
            }
        }
    })
}

/// The fonts of a call. The system fonts are read once per process: they
/// are the same files every time, and reading them is the slowest step of
/// a render that uses them.
fn fonts_for(args: &Value) -> Arc<FontSet> {
    static AUTO: OnceLock<Arc<FontSet>> = OnceLock::new();
    match FontChoice::from_arg(args["font_paths"].as_array().map(Vec::as_slice)) {
        FontChoice::Auto => {
            Arc::clone(AUTO.get_or_init(|| Arc::new(FontSet::load(&FontChoice::Auto.paths()))))
        }
        FontChoice::Explicit(paths) => Arc::new(FontSet::load(&paths)),
    }
}

/// A dimension as the tools take it: missing or zero means the default.
fn dimension(value: &Value, default: u32) -> u32 {
    value
        .as_f64()
        .filter(|number| number.is_finite() && *number >= 1.0)
        .map_or(default, |number| number as u32)
}

fn render_image_handler(args: Value, _env: ToolEnv) -> HandlerFuture {
    // Rendering is CPU work; it runs on its own thread so a batch's other
    // tasks are not held up by it.
    Box::pin(async move {
        tokio::task::spawn_blocking(move || render_image_sync(&args))
            .await
            .unwrap_or_else(|err| format!("Error rendering image: {err}"))
    })
}

fn render_image_sync(args: &Value) -> String {
    let template = args["template"].as_str().unwrap_or_default();
    if template.trim().is_empty() {
        return "Error: 'template' is required — an HTML fragment to render.".to_string();
    }
    let Some(output_path) = args["output_path"].as_str().filter(|path| !path.is_empty()) else {
        return "Error: 'output_path' is required.".to_string();
    };
    let format = args["format"].as_str().unwrap_or("png").to_lowercase();
    let image_format = match format.as_str() {
        "png" => ImageFormat::Png,
        "jpeg" => ImageFormat::Jpeg,
        "webp" => ImageFormat::Webp,
        "svg" => ImageFormat::Png,
        other => {
            return format!(
                "Error: Invalid format '{other}'. Supported formats: {}.",
                VALID_FORMATS.join(", ")
            )
        }
    };
    let is_svg = format == "svg";
    let css = args["css"].as_str();
    let width = dimension(&args["width"], 1200);
    let height = dimension(&args["height"], 630);
    let quality = args["quality"]
        .as_u64()
        .map(|quality| quality.min(100) as u8);
    let fonts = fonts_for(args);
    let fonts_info = fonts.describe();
    let output = std::env::current_dir()
        .unwrap_or_default()
        .join(output_path);
    let output_text = output.display().to_string();

    let rendered = match args["animation"].as_object() {
        Some(animation) => {
            let requested = animation
                .get("format")
                .and_then(Value::as_str)
                .unwrap_or("webp");
            let Some(animation_format) = AnimationFormat::parse(requested) else {
                return format!(
                    "Error: Invalid animation format '{requested}'. Supported: {}.",
                    AnimationFormat::NAMES.join(", ")
                );
            };
            let fps = dimension(animation.get("fps").unwrap_or(&Value::Null), 30);
            let duration_ms = dimension(animation.get("duration_ms").unwrap_or(&Value::Null), 1000);
            render_animation_document(
                template,
                css,
                width,
                height,
                Animation {
                    fps,
                    duration_ms,
                    format: animation_format,
                },
                fonts.context(),
            )
            .map(|bytes| {
                let label = match animation_format {
                    AnimationFormat::Webp => "WEBP",
                    AnimationFormat::Gif => "GIF",
                    AnimationFormat::Apng => "APNG",
                };
                let report = format!(
                    "Rendered animation ({width}x{height} {label}, {fps}fps, {duration_ms}ms, {} bytes)",
                    bytes.len()
                );
                (bytes, report)
            })
        }
        _ if is_svg => {
            render_svg_document(template, css, width, height, fonts.context()).map(|svg| {
                let report = format!(
                    "Rendered vector SVG ({width}x{height}, {} bytes)",
                    svg.len()
                );
                (svg.into_bytes(), report)
            })
        }
        _ => render_image(
            template,
            css,
            width,
            height,
            image_format,
            quality,
            fonts.context(),
        )
        .map(|bytes| {
            let report = format!(
                "Rendered image ({width}x{height} {}, {} bytes)",
                format.to_uppercase(),
                bytes.len()
            );
            (bytes, report)
        }),
    };
    match rendered {
        Ok((bytes, report)) => match write_output(&output, &bytes) {
            Ok(()) => format!("{report} saved to {output_text}. Fonts: {fonts_info}"),
            Err(err) => format!("Error rendering image: {err}"),
        },
        Err(err) => format!("Error rendering image: {err}"),
    }
}

fn render_pdf_handler(args: Value, _env: ToolEnv) -> HandlerFuture {
    Box::pin(async move {
        tokio::task::spawn_blocking(move || render_pdf_sync(&args))
            .await
            .unwrap_or_else(|err| format!("Error rendering PDF: {err}"))
    })
}

fn render_pdf_sync(args: &Value) -> String {
    let template = args["template"].as_str().unwrap_or_default();
    if template.trim().is_empty() {
        return "Error: 'template' is required — an HTML fragment for the document body."
            .to_string();
    }
    let Some(output_path) = args["output_path"].as_str().filter(|path| !path.is_empty()) else {
        return "Error: 'output_path' is required.".to_string();
    };
    let size_name = args["size"].as_str().unwrap_or("a4").to_lowercase();
    let Some(size) = PageSize::parse(&size_name) else {
        return format!(
            "Error: Invalid page size '{size_name}'. Supported sizes: {}.",
            PageSize::NAMES.join(", ")
        );
    };
    let margin = match &args["margin"] {
        Value::Number(number) => number
            .as_f64()
            .map_or(Margin::Auto, |value| Margin::All(value as f32)),
        Value::Object(sides) => {
            let side = |key: &str| {
                sides
                    .get(key)
                    .and_then(Value::as_f64)
                    .map(|value| value as f32)
            };
            Margin::Sides {
                top: side("top"),
                right: side("right"),
                bottom: side("bottom"),
                left: side("left"),
            }
        }
        _ => Margin::Auto,
    };
    let text = |key: &str| args[key].as_str().filter(|value| !value.trim().is_empty());
    let request = PdfRequest {
        template,
        css: args["css"].as_str(),
        size,
        landscape: args["landscape"].as_bool().unwrap_or(false),
        margin,
        header: text("header"),
        footer: text("footer"),
        title: text("title"),
        outline: args["outline"].as_bool().unwrap_or(false),
    };
    let fonts = fonts_for(args);
    let fonts_info = fonts.describe();
    let output = std::env::current_dir()
        .unwrap_or_default()
        .join(output_path);
    let output_text = output.display().to_string();

    match render_pdf(&request, fonts.context()) {
        Ok(bytes) => match write_output(&output, &bytes) {
            Ok(()) => format!(
                "Rendered PDF ({} bytes, {} page size) saved to {output_text}. Fonts: {fonts_info}",
                bytes.len(),
                size_name.to_uppercase()
            ),
            Err(err) => format!("Error rendering PDF: {err}"),
        },
        Err(err) => format!("Error rendering PDF: {err}"),
    }
}

/// Creates the directory of `path` and writes `bytes` to it.
fn write_output(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("cannot create {}: {err}", parent.display()))?;
    }
    std::fs::write(path, bytes).map_err(|err| format!("cannot write {}: {err}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::GenericImageView;

    use crate::config::AppConfig;
    use crate::tools::execute_tool;

    async fn execute(name: &str, args: Value) -> String {
        execute_tool(name, args, env()).await
    }

    fn env() -> ToolEnv {
        ToolEnv::new(AppConfig::default())
    }

    /// `args` with `font_paths: []`: the built-in Latin font, so the tests
    /// do not depend on the fonts of the machine.
    fn no_fonts(mut args: Value) -> Value {
        args["font_paths"] = json!([]);
        args
    }

    fn magic(bytes: &[u8], length: usize) -> String {
        String::from_utf8_lossy(&bytes[..length.min(bytes.len())]).into_owned()
    }

    #[tokio::test]
    async fn renders_an_html_template_to_a_png_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("card.png");
        let result = execute(
            "render_image",
            no_fonts(json!({
                "template": "<div tw=\"w-full h-full flex items-center justify-center bg-blue-500\"><h1 tw=\"text-4xl font-bold text-white\">Hello AutoClaw</h1></div>",
                "width": 400,
                "height": 200,
                "output_path": out
            })),
        )
        .await;

        assert!(
            result.starts_with("Rendered image (400x200 PNG, ")
                && result.contains(&format!(
                    "saved to {}. Fonts: no extra fonts registered",
                    out.display()
                )),
            "{result}"
        );
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.len() > 100);
        assert_eq!(&bytes[..4], [0x89, b'P', b'N', b'G']);
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(decoded.dimensions(), (400, 200));
    }

    #[tokio::test]
    async fn renders_a_jpeg_with_the_correct_magic_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("card.jpg");
        let result = execute(
            "render_image",
            no_fonts(json!({
                "template": "<div tw=\"w-full h-full bg-emerald-600\"><h1>JPEG</h1></div>",
                "width": 300,
                "height": 150,
                "format": "jpeg",
                "quality": 80,
                "output_path": out
            })),
        )
        .await;

        assert!(
            result.starts_with("Rendered image (300x150 JPEG, "),
            "{result}"
        );
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[..3], [0xff, 0xd8, 0xff]);
    }

    #[tokio::test]
    async fn renders_vector_svg_output() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("card.svg");
        let result = execute(
            "render_image",
            no_fonts(json!({
                "template": "<div tw=\"w-full h-full flex items-center justify-center bg-red-100\"><h1>Vector</h1></div>",
                "width": 200,
                "height": 100,
                "format": "svg",
                "output_path": out
            })),
        )
        .await;

        assert!(
            result.starts_with("Rendered vector SVG (200x100, "),
            "{result}"
        );
        let text = std::fs::read_to_string(&out).unwrap();
        assert!(text.contains("<svg"), "{text}");
        assert!(
            text.contains("width=\"200\"") && text.contains("height=\"100\""),
            "{text}"
        );
    }

    #[tokio::test]
    async fn creates_missing_parent_directories_for_the_output_path() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nested").join("dir").join("card.png");
        let result = execute(
            "render_image",
            no_fonts(json!({
                "template": "<div tw=\"w-full h-full bg-slate-800\"><h1>Deep</h1></div>",
                "width": 200,
                "height": 100,
                "output_path": out
            })),
        )
        .await;

        assert!(result.contains(&out.display().to_string()), "{result}");
        assert!(out.is_file());
    }

    #[tokio::test]
    async fn renders_an_animated_webp_from_css_keyframes() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("anim.webp");
        let result = execute(
            "render_image",
            no_fonts(json!({
                "template": "<style>@keyframes spin { to { transform: rotate(360deg); } }</style>
                    <div tw=\"w-full h-full flex items-center justify-center bg-slate-900\">
                        <div style=\"width:80px;height:80px;border-radius:16px;background:#3b82f6;animation:spin 1s linear infinite\"></div>
                    </div>",
                "width": 300,
                "height": 300,
                "animation": { "duration_ms": 800, "fps": 20 },
                "output_path": out
            })),
        )
        .await;

        assert!(
            result.starts_with("Rendered animation (300x300 WEBP, 20fps, 800ms, "),
            "{result}"
        );
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(magic(&bytes, 4), "RIFF");
        assert_eq!(magic(&bytes[8..], 4), "WEBP");
        assert!(
            bytes.windows(4).any(|window| window == b"ANIM"),
            "not an animated WebP"
        );
    }

    #[tokio::test]
    async fn ignores_format_when_animation_is_set_and_uses_the_animation_container_format() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("anim.gif");
        let result = execute(
            "render_image",
            no_fonts(json!({
                "template": "<style>@keyframes slide { to { transform: translateX(100px); } }</style>
                    <div style=\"width:100%;height:100%;background:#0f172a\">
                        <div style=\"width:40px;height:40px;background:#22c55e;animation:slide 0.5s linear infinite alternate\"></div>
                    </div>",
                "width": 200,
                "height": 200,
                "format": "png",
                "animation": { "format": "gif" },
                "output_path": out
            })),
        )
        .await;

        assert!(
            result.starts_with("Rendered animation (200x200 GIF, 30fps, 1000ms, "),
            "{result}"
        );
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(magic(&bytes, 3), "GIF");
    }

    #[tokio::test]
    async fn renders_an_apng_animation() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("anim.png");
        let result = execute(
            "render_image",
            no_fonts(json!({
                "template": "<div tw=\"w-full h-full bg-slate-900\"><div tw=\"w-16 h-16 bg-blue-500\" style=\"animation: pulse 1s ease-in-out infinite alternate\">@keyframes pulse { to { opacity: 0.2 } }</div></div>",
                "width": 120,
                "height": 120,
                "animation": { "format": "apng", "fps": 5, "duration_ms": 200 },
                "output_path": out
            })),
        )
        .await;

        assert!(
            result.starts_with("Rendered animation (120x120 APNG, 5fps, 200ms, "),
            "{result}"
        );
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(&bytes[..4], [0x89, b'P', b'N', b'G']);
        assert!(
            bytes.windows(4).any(|window| window == b"acTL"),
            "not an animated PNG"
        );
    }

    #[tokio::test]
    async fn rejects_an_invalid_animation_format() {
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            "render_image",
            json!({ "template": "<div>ok</div>", "animation": { "format": "mp4" }, "output_path": dir.path().join("x.webp") }),
        )
        .await;
        assert!(
            result.contains("Invalid animation format 'mp4'"),
            "{result}"
        );
    }

    #[tokio::test]
    async fn rejects_a_missing_template() {
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            "render_image",
            json!({ "output_path": dir.path().join("x.png") }),
        )
        .await;
        assert!(result.contains("'template' is required"), "{result}");
    }

    #[tokio::test]
    async fn rejects_a_missing_output_path() {
        let result = execute("render_image", json!({ "template": "<div>ok</div>" })).await;
        assert!(result.contains("'output_path' is required"), "{result}");
    }

    #[tokio::test]
    async fn rejects_an_invalid_format() {
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            "render_image",
            json!({ "template": "<div>ok</div>", "format": "bmp", "output_path": dir.path().join("x.bmp") }),
        )
        .await;
        assert!(result.contains("Invalid format 'bmp'"), "{result}");
    }

    #[tokio::test]
    async fn a_zero_dimension_takes_the_default_and_an_oversized_canvas_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("huge.png");
        // As in 1.x, a zero side means "not given".
        let result = execute(
            "render_image",
            no_fonts(
                json!({ "template": "<div>ok</div>", "width": 0, "height": 0, "output_path": out }),
            ),
        )
        .await;
        assert!(
            result.starts_with("Rendered image (1200x630 PNG, "),
            "{result}"
        );

        let result = execute(
            "render_image",
            no_fonts(json!({ "template": "<div>ok</div>", "width": 400000, "height": 2, "output_path": out })),
        )
        .await;
        assert!(
            result.starts_with("Error rendering image: canvas size 400000x2 exceeds"),
            "{result}"
        );
    }

    #[tokio::test]
    async fn reports_an_unwritable_output_path_as_an_error() {
        let result = execute(
            "render_image",
            no_fonts(json!({ "template": "<div>ok</div>", "width": 20, "height": 20, "output_path": "/" })),
        )
        .await;
        assert!(
            result.starts_with("Error rendering image: cannot write"),
            "{result}"
        );
    }

    #[tokio::test]
    async fn the_image_definition_matches_the_tool_contract() {
        let definition = render_image_definition();
        assert_eq!(
            definition.pointer("/function/name").and_then(Value::as_str),
            Some("render_image")
        );
        let required = definition
            .pointer("/function/parameters/required")
            .and_then(Value::as_array)
            .unwrap();
        let names: Vec<&str> = required.iter().filter_map(Value::as_str).collect();
        assert_eq!(names, ["template", "output_path"]);
        let formats = definition
            .pointer("/function/parameters/properties/format/enum")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(
            formats.iter().filter_map(Value::as_str).collect::<Vec<_>>(),
            ["png", "jpeg", "webp", "svg"]
        );
    }

    #[tokio::test]
    async fn renders_an_html_template_to_a_pdf_file() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("invoice.pdf");
        let result = execute(
            "render_pdf",
            no_fonts(json!({
                "template": "<div><h1>Invoice #1024</h1><p>Consulting services for September 2026.</p></div>",
                "output_path": out
            })),
        )
        .await;

        assert!(
            result.starts_with("Rendered PDF (") && result.ends_with(&format!(
                " A4 page size) saved to {}. Fonts: no extra fonts registered (built-in Latin font only; CJK/emoji need font_paths)",
                out.display()
            )),
            "{result}"
        );
        let bytes = std::fs::read(&out).unwrap();
        assert!(bytes.len() > 500);
        assert_eq!(magic(&bytes, 5), "%PDF-");
        assert_eq!(page_count(&bytes), 1);
    }

    #[tokio::test]
    async fn accepts_header_and_footer_bands_with_page_counters() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("report.pdf");
        let result = execute(
            "render_pdf",
            no_fonts(json!({
                "template": "<div><h1>Weekly Report</h1><p>Body content for the report document.</p></div>",
                "header": "<div style=\"font-size:10px;color:#888\">AutoClaw</div>",
                "footer": "<div style=\"width:100%;text-align:center;font-size:10px;color:#888\">Page <span class=\"pageNumber\"></span> of <span class=\"totalPages\"></span></div>",
                "title": "Weekly Report",
                "output_path": out
            })),
        )
        .await;

        assert!(result.starts_with("Rendered PDF ("), "{result}");
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(magic(&bytes, 5), "%PDF-");
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("Weekly Report"),
            "the title is written to the metadata"
        );
    }

    #[tokio::test]
    async fn creates_missing_parent_directories_for_the_pdf_output_path() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("nested").join("report.pdf");
        let result = execute(
            "render_pdf",
            no_fonts(json!({ "template": "<div><h1>Deep</h1></div>", "output_path": out })),
        )
        .await;

        assert!(result.contains(&out.display().to_string()), "{result}");
        assert!(out.is_file());
    }

    #[tokio::test]
    async fn rejects_a_missing_template_for_the_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            "render_pdf",
            json!({ "output_path": dir.path().join("x.pdf") }),
        )
        .await;
        assert!(result.contains("'template' is required"), "{result}");
    }

    #[tokio::test]
    async fn rejects_a_missing_output_path_for_the_pdf() {
        let result = execute("render_pdf", json!({ "template": "<div>ok</div>" })).await;
        assert!(result.contains("'output_path' is required"), "{result}");
    }

    #[tokio::test]
    async fn rejects_an_invalid_page_size() {
        let dir = tempfile::tempdir().unwrap();
        let result = execute(
            "render_pdf",
            json!({ "template": "<div>ok</div>", "size": "a10", "output_path": dir.path().join("x.pdf") }),
        )
        .await;
        assert!(result.contains("Invalid page size 'a10'"), "{result}");
    }

    #[tokio::test]
    async fn flows_a_long_document_across_pages_with_landscape_and_margins() {
        let dir = tempfile::tempdir().unwrap();
        let out = dir.path().join("long.pdf");
        let row = "<tr><td style=\"padding:10px 14px\">Item</td><td style=\"padding:10px 14px\">Value</td></tr>";
        let rows = row.repeat(120);
        let result = execute(
            "render_pdf",
            no_fonts(json!({
                "template": format!("<table style=\"width:100%\">{rows}</table>"),
                "size": "LETTER",
                "landscape": true,
                "margin": { "top": 40, "left": 60 },
                "output_path": out
            })),
        )
        .await;

        assert!(result.contains("LETTER page size"), "{result}");
        let bytes = std::fs::read(&out).unwrap();
        assert!(page_count(&bytes) > 1, "120 rows do not fit on one page");
        let media_box = media_box(&bytes);
        assert!(
            media_box[2] > media_box[3],
            "a landscape page is wider than tall, got {media_box:?}"
        );
    }

    #[tokio::test]
    async fn the_pdf_definition_matches_the_tool_contract() {
        let definition = render_pdf_definition();
        assert_eq!(
            definition.pointer("/function/name").and_then(Value::as_str),
            Some("render_pdf")
        );
        let sizes = definition
            .pointer("/function/parameters/properties/size/enum")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(
            sizes.iter().filter_map(Value::as_str).collect::<Vec<_>>(),
            ["a3", "a4", "a5", "b4", "b5", "letter", "legal", "ledger"]
        );
    }

    /// The number of pages, read from the page tree (`/Type/Pages/Count 8`).
    fn page_count(pdf: &[u8]) -> usize {
        let text = String::from_utf8_lossy(pdf);
        text.split("/Type/Pages")
            .skip(1)
            .filter_map(|rest| rest.split("/Count ").nth(1))
            .filter_map(|rest| rest.split(&['/', '[', '>', ' ']).next())
            .filter_map(|count| count.parse::<usize>().ok())
            .max()
            .unwrap_or(0)
    }

    /// `/MediaBox[0 0 w h]` of the first page, in points.
    fn media_box(pdf: &[u8]) -> [f32; 4] {
        let text = String::from_utf8_lossy(pdf);
        let at = text.find("/MediaBox[").expect("a MediaBox");
        let end = at + text[at..].find(']').unwrap();
        text[at + "/MediaBox[".len()..end]
            .split_whitespace()
            .map(|number| number.parse::<f32>().unwrap())
            .collect::<Vec<f32>>()
            .try_into()
            .unwrap()
    }
}
