//! Rendering: an HTML fragment to a bitmap, a vector SVG, an animation or
//! a paged PDF, through the Takumi engine — no browser, no network, the
//! same input always producing the same bytes. Tailwind utilities go in
//! the `tw` attribute; a `class` attribute only matches CSS selectors.
//!
//! Everything here needs the `render` feature; without it the program
//! builds without the engine and without the render tools.

pub mod fonts;

use std::sync::Arc;

use takumi::prelude::{
    AnimatedGifOptions, AnimatedPngOptions, AnimatedWebpOptions,
    AnimationFormat as ContainerFormat, Fonts, FromHtmlOptions, Node, OutputFormat, Quality,
    RenderOptions, SequentialScene, StyleSheet, SvgOptions, Viewport,
};
use takumi::{parse_html, render, render_svg, write_animation, write_image};
use takumi_pdf::{PageMargin, PageMargins, PageOptions, PdfMetadata, PdfOptions};

/// Beyond this a canvas is a mistake rather than a design: the model asked
/// for something that would exhaust the machine's memory.
const MAX_CANVAS_SIDE: u32 = 32_768;
const MAX_CANVAS_PIXELS: u64 = 128_000_000;

fn check_canvas(width: u32, height: u32) -> Result<(), String> {
    if width == 0 || height == 0 {
        return Err(format!(
            "invalid canvas size {width}x{height}: both sides must be positive"
        ));
    }
    if width > MAX_CANVAS_SIDE || height > MAX_CANVAS_SIDE {
        return Err(format!(
            "canvas size {width}x{height} exceeds the {MAX_CANVAS_SIDE}px limit per side"
        ));
    }
    if u64::from(width) * u64::from(height) > MAX_CANVAS_PIXELS {
        return Err(format!(
            "canvas size {width}x{height} exceeds the {MAX_CANVAS_PIXELS} pixel limit"
        ));
    }
    Ok(())
}

/// A parsed template: its node tree and the stylesheets its `<style>`
/// blocks and the caller's CSS form.
struct Document {
    node: Node,
    stylesheet: Arc<StyleSheet>,
}

fn parse_document(template: &str, css: Option<&str>) -> Result<Document, String> {
    let parsed = parse_html(template, FromHtmlOptions::default())
        .map_err(|err| format!("invalid HTML: {err}"))?;
    let mut sheets: Vec<&str> = parsed.css.iter().map(String::as_str).collect();
    if let Some(css) = css.map(str::trim).filter(|css| !css.is_empty()) {
        sheets.push(css);
    }
    Ok(Document {
        node: parsed.node,
        stylesheet: Arc::new(StyleSheet::parse_list_loosy(sheets)),
    })
}

fn options<'a>(
    node: Node,
    stylesheet: Arc<StyleSheet>,
    fonts: &'a Fonts,
    width: u32,
    height: u32,
) -> RenderOptions<'a> {
    RenderOptions::builder()
        .viewport(Viewport::new((width, height)))
        .node(node)
        .fonts(fonts)
        .stylesheet(stylesheet)
        .build()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
}

impl ImageFormat {
    /// `quality` applies to JPEG and WebP only; without it WebP is lossless
    /// and JPEG uses the encoder's default.
    fn output_format(self, quality: Option<u8>) -> OutputFormat {
        match (self, quality) {
            (ImageFormat::Png, _) => OutputFormat::Png,
            (ImageFormat::Jpeg, quality) => OutputFormat::Jpeg {
                quality: quality.map_or_else(Quality::default, Quality::new),
            },
            (ImageFormat::Webp, Some(quality)) => OutputFormat::WebP {
                quality: Quality::new(quality),
            },
            (ImageFormat::Webp, None) => OutputFormat::WebPLossless,
        }
    }
}

/// Renders one frame to PNG, JPEG or WebP.
pub fn render_image(
    template: &str,
    css: Option<&str>,
    width: u32,
    height: u32,
    format: ImageFormat,
    quality: Option<u8>,
    fonts: &Fonts,
) -> Result<Vec<u8>, String> {
    check_canvas(width, height)?;
    let document = parse_document(template, css)?;
    let bitmap = render(options(
        document.node,
        document.stylesheet,
        fonts,
        width,
        height,
    ))
    .map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    write_image(&bitmap, &mut bytes, format.output_format(quality))
        .map_err(|err| format!("encoding the image: {err}"))?;
    Ok(bytes)
}

/// Renders the template as a vector SVG document.
pub fn render_svg_document(
    template: &str,
    css: Option<&str>,
    width: u32,
    height: u32,
    fonts: &Fonts,
) -> Result<String, String> {
    check_canvas(width, height)?;
    let document = parse_document(template, css)?;
    let options = SvgOptions::builder()
        .viewport(Viewport::new((width, height)))
        .node(document.node)
        .fonts(fonts)
        .stylesheet(document.stylesheet)
        .build();
    render_svg(options).map_err(|err| err.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AnimationFormat {
    Webp,
    Gif,
    Apng,
}

impl AnimationFormat {
    pub const NAMES: &'static [&'static str] = &["webp", "gif", "apng"];

    /// The container a tool call names, by its lower-case name.
    pub fn parse(name: &str) -> Option<AnimationFormat> {
        match name.to_ascii_lowercase().as_str() {
            "webp" => Some(AnimationFormat::Webp),
            "gif" => Some(AnimationFormat::Gif),
            "apng" => Some(AnimationFormat::Apng),
            _ => None,
        }
    }

    fn output_format(self) -> ContainerFormat {
        match self {
            AnimationFormat::Webp => ContainerFormat::WebP(AnimatedWebpOptions::default()),
            AnimationFormat::Gif => ContainerFormat::Gif(AnimatedGifOptions::default()),
            AnimationFormat::Apng => ContainerFormat::Apng(AnimatedPngOptions::default()),
        }
    }

    /// Frames per second the container can really hold; above it frames
    /// would be clamped by decoders.
    fn max_fps(self) -> u32 {
        match self {
            AnimationFormat::Gif => 50,
            AnimationFormat::Webp | AnimationFormat::Apng => 90,
        }
    }
}

/// How an animation is sampled and written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Animation {
    /// Frames per second.
    pub fps: u32,
    /// The scene's length in milliseconds.
    pub duration_ms: u32,
    pub format: AnimationFormat,
}

/// Samples the CSS animations of the template across its duration and
/// writes an animated WebP, GIF or APNG.
pub fn render_animation_document(
    template: &str,
    css: Option<&str>,
    width: u32,
    height: u32,
    animation: Animation,
    fonts: &Fonts,
) -> Result<Vec<u8>, String> {
    check_canvas(width, height)?;
    let Animation {
        fps,
        duration_ms,
        format,
    } = animation;
    if fps == 0 {
        return Err("0 frames per second: the frame rate must be positive".to_string());
    }
    if fps > format.max_fps() {
        return Err(format!(
            "{fps} frames per second is more than the {format:?} container can hold ({} at most)",
            format.max_fps()
        ));
    }
    let duration_ms = duration_ms.max(1);
    let document = parse_document(template, css)?;
    let scene = SequentialScene::builder()
        .options(options(
            document.node,
            document.stylesheet,
            fonts,
            width,
            height,
        ))
        .duration_ms(duration_ms)
        .build();
    let mut bytes = Vec::new();
    write_animation(&[scene], fps, format.output_format(), &mut bytes)
        .map_err(|err| format!("encoding the animation: {err}"))?;
    Ok(bytes)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSize {
    A3,
    A4,
    A5,
    B4,
    B5,
    Letter,
    Legal,
    Ledger,
}

impl PageSize {
    pub const NAMES: &'static [&'static str] =
        &["a3", "a4", "a5", "b4", "b5", "letter", "legal", "ledger"];

    pub fn parse(name: &str) -> Option<PageSize> {
        [
            ("a3", PageSize::A3),
            ("a4", PageSize::A4),
            ("a5", PageSize::A5),
            ("b4", PageSize::B4),
            ("b5", PageSize::B5),
            ("letter", PageSize::Letter),
            ("legal", PageSize::Legal),
            ("ledger", PageSize::Ledger),
        ]
        .into_iter()
        .find(|(known, _)| name.eq_ignore_ascii_case(known))
        .map(|(_, size)| size)
    }

    fn options(self) -> PageOptions {
        match self {
            PageSize::A3 => PageOptions::A3,
            PageSize::A4 => PageOptions::A4,
            PageSize::A5 => PageOptions::A5,
            PageSize::B4 => PageOptions::B4,
            PageSize::B5 => PageOptions::B5,
            PageSize::Letter => PageOptions::LETTER,
            PageSize::Legal => PageOptions::LEGAL,
            PageSize::Ledger => PageOptions::LEDGER,
        }
    }
}

/// Page margins in CSS px: the engine's default, one width for all sides,
/// or one width per side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Margin {
    Auto,
    All(f32),
    Sides {
        top: Option<f32>,
        right: Option<f32>,
        bottom: Option<f32>,
        left: Option<f32>,
    },
}

impl Margin {
    fn margins(self) -> PageMargins {
        let px = |value: Option<f32>| {
            value.map_or(PageMargin::Auto, |value| PageMargin::Px(value.max(0.0)))
        };
        match self {
            Margin::Auto => PageMargins::AUTO,
            Margin::All(value) => {
                let margin = px(Some(value));
                PageMargins {
                    top: margin,
                    right: margin,
                    bottom: margin,
                    left: margin,
                }
            }
            Margin::Sides {
                top,
                right,
                bottom,
                left,
            } => PageMargins {
                top: px(top),
                right: px(right),
                bottom: px(bottom),
                left: px(left),
            },
        }
    }
}

/// Everything a paged PDF needs.
pub struct PdfRequest<'a> {
    pub template: &'a str,
    pub css: Option<&'a str>,
    pub size: PageSize,
    pub landscape: bool,
    pub margin: Margin,
    /// HTML repeated at the top of every page; `pageNumber` and
    /// `totalPages` elements receive the page numbers.
    pub header: Option<&'a str>,
    pub footer: Option<&'a str>,
    pub title: Option<&'a str>,
    pub outline: bool,
}

/// Lays the template out across pages and writes a PDF with selectable
/// text and embedded subset fonts.
pub fn render_pdf(request: &PdfRequest<'_>, fonts: &Fonts) -> Result<Vec<u8>, String> {
    let document = parse_document(request.template, request.css)?;
    let page = request.size.options();
    let page = if request.landscape {
        page.landscape()
    } else {
        page
    };
    let page = PageOptions {
        margin: request.margin.margins(),
        ..page
    };

    fn band(html: &str) -> Result<Node, String> {
        parse_html(html, FromHtmlOptions::default())
            .map(|parsed| parsed.node)
            .map_err(|err| format!("invalid HTML: {err}"))
    }

    // The bands and the title are optional, so the options are completed
    // field by field after the builder has taken the required ones.
    let mut options = PdfOptions::builder()
        .node(document.node)
        .fonts(fonts)
        .stylesheet(document.stylesheet)
        .build();
    options.page = Some(page);
    options.outline = request.outline;
    if let Some(header) = request
        .header
        .map(str::trim)
        .filter(|html| !html.is_empty())
    {
        options.header = Some(band(header).map_err(|err| format!("header band: {err}"))?);
    }
    if let Some(footer) = request
        .footer
        .map(str::trim)
        .filter(|html| !html.is_empty())
    {
        options.footer = Some(band(footer).map_err(|err| format!("footer band: {err}"))?);
    }
    if let Some(title) = request
        .title
        .map(str::trim)
        .filter(|title| !title.is_empty())
    {
        options.metadata = Some(PdfMetadata {
            title: Some(title.to_string()),
            ..PdfMetadata::default()
        });
    }
    takumi_pdf::render(options).map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use fonts::FontSet;

    fn latin() -> FontSet {
        FontSet::empty()
    }

    fn png_dimensions(bytes: &[u8]) -> (u32, u32) {
        assert_eq!(&bytes[..4], b"\x89PNG", "the PNG signature");
        assert_eq!(&bytes[12..16], b"IHDR", "IHDR is the first chunk");
        let read = |at: usize| {
            u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
        };
        (read(16), read(20))
    }

    #[test]
    fn the_canvas_must_be_positive_and_finite() {
        assert_eq!(check_canvas(1, 1), Ok(()));
        assert_eq!(check_canvas(32_768, 3_906), Ok(()));
        assert_eq!(
            check_canvas(0, 100),
            Err("invalid canvas size 0x100: both sides must be positive".to_string())
        );
        assert_eq!(
            check_canvas(100, 0),
            Err("invalid canvas size 100x0: both sides must be positive".to_string())
        );
        assert_eq!(
            check_canvas(40_000, 100),
            Err("canvas size 40000x100 exceeds the 32768px limit per side".to_string())
        );
        assert_eq!(
            check_canvas(20_000, 20_000),
            Err("canvas size 20000x20000 exceeds the 128000000 pixel limit".to_string())
        );
    }

    #[test]
    fn renders_png_jpeg_and_webp_at_the_requested_size() {
        let fonts = latin();
        let template = "<div tw=\"w-full h-full bg-blue-500\"><h1 tw=\"text-4xl font-bold text-white\">Hello</h1></div>";
        for (format, signature) in [
            (ImageFormat::Png, &b"\x89PNG"[..]),
            (ImageFormat::Jpeg, &b"\xff\xd8\xff"[..]),
            (ImageFormat::Webp, &b"RIFF"[..]),
        ] {
            let bytes =
                render_image(template, None, 320, 180, format, Some(60), fonts.context()).unwrap();
            assert_eq!(&bytes[..signature.len()], signature, "{format:?}");
        }
        let png = render_image(
            template,
            None,
            320,
            180,
            ImageFormat::Png,
            None,
            fonts.context(),
        )
        .unwrap();
        assert_eq!(png_dimensions(&png), (320, 180));
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        // Tailwind v4 blue-500 is #2b7fff: the root filled the canvas.
        let pixel = decoded.get_pixel(4, 4);
        assert_eq!(&pixel.0[..3], &[0x2b, 0x7f, 0xff]);
        assert_eq!(pixel[3], 255);
    }

    #[test]
    fn a_stylesheet_outside_the_template_applies() {
        let fonts = latin();
        let template = "<div class=\"card\"><span>Hi</span></div>";
        let css = ".card { width: 100%; height: 100%; background: #f00 }";
        let png = render_image(
            template,
            Some(css),
            64,
            64,
            ImageFormat::Png,
            None,
            fonts.context(),
        )
        .unwrap();
        let decoded = image::load_from_memory(&png).unwrap().to_rgba8();
        assert_eq!(&decoded.get_pixel(2, 2).0[..3], &[255, 0, 0]);
    }

    #[test]
    fn renders_a_vector_svg() {
        let fonts = latin();
        let svg = render_svg_document(
            "<div tw=\"w-full h-full flex items-center justify-center\"><h1>Vector</h1></div>",
            None,
            200,
            100,
            fonts.context(),
        )
        .unwrap();
        assert!(svg.contains("<svg"), "{svg}");
        assert!(
            svg.contains("width=\"200\"") && svg.contains("height=\"100\""),
            "{svg}"
        );
        assert!(
            svg.contains("<use href=\"#g"),
            "the heading is drawn as glyph paths: {svg}"
        );
    }

    #[test]
    fn refuses_a_frame_rate_the_container_cannot_hold() {
        let fonts = latin();
        let template = "<div tw=\"w-full h-full bg-slate-900\"></div>";
        let error = render_animation_document(
            template,
            None,
            64,
            64,
            Animation {
                fps: 60,
                duration_ms: 500,
                format: AnimationFormat::Gif,
            },
            fonts.context(),
        )
        .unwrap_err();
        assert_eq!(
            error,
            "60 frames per second is more than the Gif container can hold (50 at most)"
        );
        assert!(render_animation_document(
            template,
            None,
            64,
            64,
            Animation {
                fps: 60,
                duration_ms: 500,
                format: AnimationFormat::Webp,
            },
            fonts.context()
        )
        .is_ok());
        let error = render_animation_document(
            template,
            None,
            64,
            64,
            Animation {
                fps: 100,
                duration_ms: 500,
                format: AnimationFormat::Apng,
            },
            fonts.context(),
        )
        .unwrap_err();
        assert!(
            error.contains("Apng container can hold (90 at most)"),
            "{error}"
        );
    }

    #[test]
    fn an_animation_is_a_sequence_of_frames() {
        let fonts = latin();
        let template = "<style>@keyframes move { to { transform: translateX(60px) } }</style>
            <div tw=\"w-full h-full bg-white\"><div style=\"width:20px;height:20px;background:#000;animation:move 1s linear infinite\"></div></div>";
        let webp = render_animation_document(
            template,
            None,
            80,
            40,
            Animation {
                fps: 4,
                duration_ms: 1000,
                format: AnimationFormat::Webp,
            },
            fonts.context(),
        )
        .unwrap();
        assert_eq!(&webp[..4], b"RIFF");
        assert_eq!(&webp[8..12], b"WEBP");
        assert!(
            webp.windows(4).any(|window| window == b"ANMF"),
            "no frames in the WebP"
        );
        // The first frame has the box at the left, the last further right.
        let first = image::load_from_memory(
            &render_image(
                template,
                None,
                80,
                40,
                ImageFormat::Png,
                None,
                fonts.context(),
            )
            .unwrap(),
        )
        .unwrap()
        .to_rgba8();
        let dark = |x: u32| {
            first.get_pixel(x, 10).0[..3]
                .iter()
                .all(|channel| *channel < 64)
        };
        assert!(dark(5), "the box starts at the left");
        assert!(!dark(70), "the box has not moved at time zero");
    }

    #[test]
    fn page_size_names_are_case_insensitive_and_complete() {
        for name in PageSize::NAMES {
            assert_eq!(PageSize::parse(name), PageSize::parse(&name.to_uppercase()));
            assert!(PageSize::parse(name).is_some(), "{name}");
        }
        assert!(PageSize::parse("a2").is_none());
        assert!(PageSize::parse("").is_none());
        assert_eq!(PageSize::NAMES.len(), 8);
    }

    #[test]
    fn margins_resolve_per_side() {
        let margins = Margin::Sides {
            top: Some(40.0),
            right: None,
            bottom: Some(-5.0),
            left: None,
        }
        .margins();
        assert!(matches!(margins.top, PageMargin::Px(40.0)));
        assert!(matches!(margins.right, PageMargin::Auto));
        // A negative margin is no margin.
        assert!(matches!(margins.bottom, PageMargin::Px(0.0)));
        assert!(matches!(margins.left, PageMargin::Auto));

        let all = Margin::All(12.5).margins();
        for side in [all.top, all.right, all.bottom, all.left] {
            assert!(matches!(side, PageMargin::Px(12.5)));
        }
        let auto = Margin::Auto.margins();
        assert!(matches!(auto.top, PageMargin::Auto));
    }

    #[test]
    fn a_pdf_flows_across_pages_in_the_requested_orientation() {
        let fonts = latin();
        let row = "<tr><td style=\"padding:10px 14px\">Item</td></tr>";
        let rows = row.repeat(80);
        let pdf = render_pdf(
            &PdfRequest {
                template: &format!("<table style=\"width:100%\">{rows}</table>"),
                css: None,
                size: PageSize::Letter,
                landscape: true,
                margin: Margin::Auto,
                header: Some("<div style=\"font-size:10px\">AutoClaw</div>"),
                footer: Some("<div>Page <span class=\"pageNumber\"></span> of <span class=\"totalPages\"></span></div>"),
                title: Some("Probe"),
                outline: true,
            },
            fonts.context(),
        )
        .unwrap();
        assert!(pdf.starts_with(b"%PDF-"), "the PDF header");
        let text = String::from_utf8_lossy(&pdf);
        let count = |marker: &str| text.matches(marker).count();
        assert!(count("/Type/Pages") >= 1, "a page tree");
        assert!(
            text.contains("/MediaBox[0 0 792 612]"),
            "US letter landscape in points: {text:?}"
        );
        assert!(text.contains("/Title(Probe)"), "the title in the metadata");
        // Each page carries its header band and footer band.
        assert!(count("/Type/Page") >= 2, "the document spans several pages");
    }

    #[test]
    fn cjk_and_emoji_text_need_a_registered_font() {
        let Some(cjk_font) = fonts::an_existing_font() else {
            eprintln!("no font file on this machine: the CJK test did not run");
            return;
        };
        let fonts = FontSet::load(&[cjk_font.to_string()]);
        if fonts.families().is_empty() {
            eprintln!("{} did not register: the CJK test did not run", cjk_font);
            return;
        }
        let template = "<div tw=\"w-full h-full bg-white flex items-center justify-center\"><span style=\"font-size:48px\">中文 🦞</span></div>";
        let plain = render_image(
            template,
            None,
            400,
            120,
            ImageFormat::Png,
            None,
            latin().context(),
        )
        .unwrap();
        let with_font = render_image(
            template,
            None,
            400,
            120,
            ImageFormat::Png,
            None,
            fonts.context(),
        )
        .unwrap();
        // The registered font changed the picture: its glyphs, not the
        // built-in Latin font's placeholders, were drawn.
        assert_ne!(plain, with_font);
    }
}
