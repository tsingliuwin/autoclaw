//! The fonts a render draws with. The engine loads no fonts of its own: a
//! template without any registered font draws no text at all. So every set
//! ends with a small built-in Latin font (Geist, embedded in the executable),
//! which only draws what no other font covers — the system fonts found on
//! the machine are registered first and win.

use std::path::Path;
use std::sync::OnceLock;

use serde_json::Value;

use takumi::prelude::{FontOverride, FontResource, Fonts};

/// Font files found on the usual systems, covering Alpine, Debian and Arch
/// packages, Windows and macOS. CJK first, then emoji.
pub const COMMON_FONT_PATHS: &[&str] = &[
    // Linux: CJK
    "/usr/share/fonts/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
    "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
    // Linux: emoji
    "/usr/share/fonts/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf",
    // Windows: msyh.ttc (Microsoft YaHei) covers CJK, seguiemj.ttf covers emoji
    "C:\\Windows\\Fonts\\msyh.ttc",
    "C:\\Windows\\Fonts\\simhei.ttf",
    "C:\\Windows\\Fonts\\arial.ttf",
    "C:\\Windows\\Fonts\\seguiemj.ttf",
    // macOS
    "/System/Library/Fonts/PingFang.ttc",
    "/System/Library/Fonts/Hiragino Sans GB.ttc",
    "/System/Library/Fonts/Helvetica.ttc",
    "/System/Library/Fonts/Apple Color Emoji.ttc",
];

/// The last-resort Latin font, under the SIL Open Font License
/// (`assets/fonts/LICENSE-Geist.txt`): upright, italic and extended Latin.
/// Registered under the family name `Geist` after every other font.
const BUILTIN_FONTS: &[(&str, &[u8])] = &[
    (
        "Geist",
        include_bytes!("../../assets/fonts/Geist-latin-wght-normal.woff2"),
    ),
    (
        "Geist",
        include_bytes!("../../assets/fonts/Geist-latin-wght-italic.woff2"),
    ),
    (
        "Geist",
        include_bytes!("../../assets/fonts/Geist-latin-ext-wght-normal.woff2"),
    ),
];

/// Whether the file is a font the engine can decode, judged by its header:
/// TrueType, OpenType, a collection, WOFF or WOFF2, each at least as long
/// as its directory says. The engine decodes a font lazily, so a truncated
/// file would otherwise be registered and fail later, in the render.
fn is_font_file(bytes: &[u8]) -> bool {
    if bytes.len() < 12 {
        return false;
    }
    let be16 = |at: usize| u16::from_be_bytes([bytes[at], bytes[at + 1]]);
    if bytes.starts_with(b"\0\x01\0\0") || bytes.starts_with(b"OTTO") || bytes.starts_with(b"true")
    {
        // The offset table: 12 bytes, then 16 bytes per table.
        let tables = usize::from(be16(4));
        tables > 0 && bytes.len() >= 12 + 16 * tables
    } else if bytes.starts_with(b"ttcf") {
        // A collection: 12 bytes, then one 4-byte offset per font.
        let fonts = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        fonts > 0 && bytes.len() >= 12 + 4 * fonts as usize
    } else if bytes.starts_with(b"wOFF") {
        bytes.len() >= 44
    } else if bytes.starts_with(b"wOF2") {
        bytes.len() >= 48
    } else {
        false
    }
}

/// The fonts of one render, registered and ready.
pub struct FontSet {
    fonts: Fonts,
    /// The family names of the fonts given by the caller, in registration order.
    families: Vec<String>,
    /// Paths that could not be read or are not fonts.
    skipped: Vec<String>,
}

impl FontSet {
    /// Registers font files. Each is registered under its file name
    /// without the extension (`msyh.ttc` becomes the family `msyh`), which
    /// is the name the skill templates use.
    pub fn load(paths: &[String]) -> FontSet {
        let mut fonts = Fonts::default();
        let mut families = Vec::new();
        let mut skipped = Vec::new();
        for path in paths {
            let Ok(data) = std::fs::read(path) else {
                skipped.push(path.clone());
                continue;
            };
            if !is_font_file(&data) {
                skipped.push(path.clone());
                continue;
            }
            let family = Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let family = strip_font_extension(&family);
            let resource = FontResource::new(data).override_info(FontOverride {
                family_name: Some(family.as_str().into()),
                ..FontOverride::default()
            });
            match fonts.register(resource) {
                Ok(_) => families.push(family),
                Err(_) => skipped.push(path.clone()),
            }
        }
        FontSet {
            fonts: with_builtin(fonts),
            families,
            skipped,
        }
    }

    /// Only the built-in Latin font.
    pub fn empty() -> FontSet {
        FontSet {
            fonts: with_builtin(Fonts::default()),
            families: Vec::new(),
            skipped: Vec::new(),
        }
    }

    pub fn context(&self) -> &Fonts {
        &self.fonts
    }

    /// The families given by the caller, without the built-in one.
    pub fn families(&self) -> &[String] {
        &self.families
    }

    /// The paths that could not be registered.
    pub fn skipped(&self) -> &[String] {
        &self.skipped
    }

    /// Whether the caller's fonts (if any) could be registered.
    pub fn is_empty(&self) -> bool {
        self.families.is_empty()
    }

    /// One line for tool results, so the agent knows which family names a
    /// template may use.
    pub fn describe(&self) -> String {
        if self.families.is_empty() {
            let mut message =
                "no extra fonts registered (built-in Latin font only; CJK/emoji need font_paths)"
                    .to_string();
            if !self.skipped.is_empty() {
                message.push_str("; skipped (unreadable): ");
                message.push_str(&self.skipped.join(", "));
            }
            return message;
        }
        let mut parts = vec![format!("registered: {}", self.families.join(", "))];
        if !self.skipped.is_empty() {
            parts.push(format!("skipped (unreadable): {}", self.skipped.join(", ")));
        }
        parts.join("; ")
    }
}

/// Adds the built-in font after every other font, so it only draws what
/// none of them covers.
fn with_builtin(mut fonts: Fonts) -> Fonts {
    for (family, bytes) in BUILTIN_FONTS {
        let resource = FontResource::new(*bytes).override_info(FontOverride {
            family_name: Some((*family).into()),
            ..FontOverride::default()
        });
        // The font is part of the executable; if it cannot be registered,
        // renders draw no text, which the render tests would catch.
        let _ = fonts.register(resource);
    }
    fonts
}

/// `msyh.ttc`, `NotoSansCJK-Regular.ttc` or `Font.woff2` → the file name
/// without a font extension.
pub fn strip_font_extension(file_name: &str) -> String {
    for extension in [".ttf", ".otf", ".ttc", ".woff", ".woff2"] {
        if file_name.len() > extension.len()
            && file_name[file_name.len() - extension.len()..].eq_ignore_ascii_case(extension)
        {
            return file_name[..file_name.len() - extension.len()].to_string();
        }
    }
    file_name.to_string()
}

/// The fonts to register for a call.
pub enum FontChoice {
    /// The usual system fonts that exist on this machine.
    Auto,
    /// Exactly these files; none when the list is empty.
    Explicit(Vec<String>),
}

impl FontChoice {
    /// `font_paths` as the tools receive it: missing means auto-detect, an
    /// empty list means no fonts at all. Anything in the list that is not
    /// a string is ignored.
    pub fn from_arg(font_paths: Option<&[Value]>) -> FontChoice {
        match font_paths {
            None => FontChoice::Auto,
            Some(paths) => FontChoice::Explicit(
                paths
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
            ),
        }
    }

    /// The file names of this choice.
    pub fn paths(&self) -> Vec<String> {
        match self {
            FontChoice::Auto => auto_paths(),
            FontChoice::Explicit(paths) => paths.clone(),
        }
    }
}

static AUTO_PATHS: OnceLock<Vec<String>> = OnceLock::new();

fn auto_paths() -> Vec<String> {
    AUTO_PATHS
        .get_or_init(|| {
            COMMON_FONT_PATHS
                .iter()
                .filter(|path| Path::new(path).is_file())
                .map(|path| (*path).to_string())
                .collect()
        })
        .clone()
}

/// A font file on this machine, if there is one, for the tests that need a
/// real font; the suite must also pass on a machine with none.
#[cfg(test)]
pub(crate) fn an_existing_font() -> Option<&'static str> {
    let extra = [
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
        "/System/Library/Fonts/Helvetica.ttc",
    ];
    COMMON_FONT_PATHS
        .iter()
        .chain(extra.iter())
        .copied()
        .find(|path| Path::new(path).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_the_family_name_from_the_file_name() {
        assert_eq!(strip_font_extension("msyh.ttc"), "msyh");
        assert_eq!(
            strip_font_extension("NotoSansCJK-Regular.ttc"),
            "NotoSansCJK-Regular"
        );
        assert_eq!(strip_font_extension("wqy-zenhei.ttc"), "wqy-zenhei");
        assert_eq!(strip_font_extension("arial.TTF"), "arial");
        assert_eq!(strip_font_extension("Font.woff2"), "Font");
        assert_eq!(strip_font_extension("Font.woff"), "Font");
        assert_eq!(strip_font_extension("Font.otf"), "Font");
        assert_eq!(strip_font_extension("no-extension"), "no-extension");
        // A name that is only an extension is a name, not a file of it.
        assert_eq!(strip_font_extension(".ttf"), ".ttf");
    }

    #[test]
    fn an_empty_choice_registers_nothing() {
        let fonts = FontSet::load(&[]);
        assert!(fonts.is_empty());
        assert!(fonts.families().is_empty());
        assert_eq!(
            fonts.describe(),
            "no extra fonts registered (built-in Latin font only; CJK/emoji need font_paths)"
        );
    }

    #[test]
    fn an_unreadable_path_is_skipped_and_reported() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.ttf").display().to_string();
        let fonts = FontSet::load(std::slice::from_ref(&missing));
        assert!(fonts.is_empty());
        assert!(fonts.families().is_empty());
        assert_eq!(fonts.skipped(), [missing.as_str()]);
        assert_eq!(
            fonts.describe(),
            format!("no extra fonts registered (built-in Latin font only; CJK/emoji need font_paths); skipped (unreadable): {missing}")
        );
    }

    #[test]
    fn a_file_that_is_not_a_font_is_skipped_and_reported() {
        // The signature is checked before registering, so a file that is
        // not a font is reported rather than failing the renders that use it.
        let dir = tempfile::tempdir().unwrap();
        let text = dir.path().join("notes.ttf");
        std::fs::write(&text, b"not a font at all").unwrap();
        let text = text.display().to_string();
        let fonts = FontSet::load(std::slice::from_ref(&text));
        assert!(fonts.is_empty(), "{}", fonts.describe());
        assert_eq!(fonts.skipped(), [text.as_str()]);
        // The four bytes of a TrueType signature and nothing else.
        let stub = dir.path().join("stub.ttf");
        std::fs::write(&stub, [0x00, 0x01, 0x00, 0x00]).unwrap();
        let stub = stub.display().to_string();
        let fonts = FontSet::load(std::slice::from_ref(&stub));
        assert!(fonts.is_empty(), "{}", fonts.describe());
        assert_eq!(fonts.skipped(), [stub.as_str()]);
    }

    #[test]
    fn the_builtin_font_alone_draws_latin_text() {
        let fonts = FontSet::empty();
        assert!(fonts.is_empty());
        let bytes = crate::render::render_image(
            "<div style=\"width:100%;height:100%;background:#fff\"><span style=\"color:#000;font-size:60px\">Hello</span></div>",
            None,
            300,
            120,
            crate::render::ImageFormat::Png,
            None,
            fonts.context(),
        )
        .unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert!(
            decoded
                .pixels()
                .any(|pixel| pixel.0[..3].iter().all(|channel| *channel < 32)),
            "no text was drawn without a system font"
        );
        // Italic, too: the italic face is a separate file.
        let bytes = crate::render::render_image(
            "<div style=\"width:100%;height:100%;background:#fff\"><em style=\"color:#000;font-size:60px\">Hello</em></div>",
            None,
            300,
            120,
            crate::render::ImageFormat::Png,
            None,
            fonts.context(),
        )
        .unwrap();
        let italic = image::load_from_memory(&bytes).unwrap().to_rgba8();
        assert!(italic != decoded, "italic text differs from upright text");
    }

    #[test]
    fn loads_a_font_file_under_its_file_name() {
        let Some(font) = an_existing_font() else {
            eprintln!("no font file on this machine: the registration test did not run");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let copy = dir.path().join("MyFont-Regular.ttf");
        std::fs::copy(font, &copy).unwrap();
        let copy = copy.display().to_string();

        let fonts = FontSet::load(std::slice::from_ref(&copy));
        assert_eq!(
            fonts.families(),
            ["MyFont-Regular"],
            "registered: {}",
            fonts.describe()
        );
        assert!(fonts.skipped().is_empty());
        assert!(
            fonts.describe().starts_with("registered: MyFont-Regular"),
            "{}",
            fonts.describe()
        );
    }

    #[test]
    fn the_description_lists_registered_families_then_skipped_files() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("gone.ttf").display().to_string();
        let fonts = match an_existing_font() {
            Some(font) => {
                let copy = dir.path().join("MyFont.ttf");
                std::fs::copy(font, &copy).unwrap();
                FontSet::load(&[copy.display().to_string(), missing.clone()])
            }
            None => FontSet::load(std::slice::from_ref(&missing)),
        };
        let description = fonts.describe();
        if fonts.is_empty() {
            assert_eq!(description, format!("skipped (unreadable): {missing}"));
        } else {
            assert!(
                description.starts_with("registered: MyFont; skipped (unreadable): ")
                    && description.ends_with(&missing),
                "{description}"
            );
        }
    }

    #[test]
    fn a_missing_font_list_means_auto_detection_and_an_empty_one_means_none() {
        let auto = FontChoice::from_arg(None);
        assert!(matches!(auto, FontChoice::Auto));
        assert_eq!(auto.paths(), auto_paths());
        assert_eq!(
            auto_paths(),
            COMMON_FONT_PATHS
                .iter()
                .copied()
                .filter(|path| Path::new(path).is_file())
                .map(str::to_string)
                .collect::<Vec<_>>()
        );

        let none = FontChoice::from_arg(Some(&[]));
        assert!(matches!(none, FontChoice::Explicit(_)));
        assert!(none.paths().is_empty());

        let listed = FontChoice::from_arg(Some(&[
            serde_json::json!("/fonts/a.ttf"),
            serde_json::json!(42),
            serde_json::json!("/fonts/b.woff2"),
        ]));
        assert_eq!(listed.paths(), ["/fonts/a.ttf", "/fonts/b.woff2"]);
    }

    #[test]
    fn auto_detection_finds_the_fonts_that_exist() {
        let auto = FontSet::load(&auto_paths());
        let expected: Vec<String> = COMMON_FONT_PATHS
            .iter()
            .filter(|path| Path::new(path).is_file())
            .map(|path| {
                strip_font_extension(Path::new(path).file_name().unwrap().to_str().unwrap())
            })
            .collect();
        assert_eq!(auto.families(), expected, "{}", auto.describe());
    }
}
