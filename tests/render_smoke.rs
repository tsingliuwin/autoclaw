//! Rendering smoke tests: the Rust Takumi engine builds on this platform and
//! compiles Tailwind utilities written in the `tw` attribute.
#![cfg(feature = "render")]

use takumi::prelude::*;
use takumi::{from_html, render, write_image};

fn render_png(html: &str, size: (u32, u32)) -> image::RgbaImage {
    let node = from_html(html, FromHtmlOptions::default()).expect("parse html");
    let fonts = Fonts::default();
    let options = RenderOptions::builder()
        .viewport(Viewport::new(size))
        .node(node)
        .fonts(&fonts)
        .build();
    let bitmap = render(options).expect("render");
    let mut png = Vec::new();
    write_image(&bitmap, &mut png, OutputFormat::Png).expect("encode png");
    assert_eq!(&png[..4], b"\x89PNG", "output is a PNG");
    image::load_from_memory(&png)
        .expect("decode png")
        .to_rgba8()
}

#[test]
fn renders_tailwind_utilities_from_the_tw_attribute() {
    let decoded = render_png(r#"<div tw="w-full h-full bg-blue-500"></div>"#, (64, 64));
    assert_eq!(decoded.dimensions(), (64, 64));
    // Tailwind blue-500 is #3b82f6: the utility in `tw` became a real style.
    let pixel = decoded.get_pixel(32, 32);
    assert!(
        pixel[0] < 90 && pixel[1] > 100 && pixel[2] > 220,
        "centre pixel is {pixel:?}, expected Tailwind blue-500"
    );
}

#[test]
fn utilities_in_the_class_attribute_are_not_compiled() {
    // The same utility in `class` must leave the canvas transparent, which is
    // the silent failure the skills' quality checklists warn about.
    let decoded = render_png(r#"<div class="w-full h-full bg-blue-500"></div>"#, (64, 64));
    assert_eq!(decoded.get_pixel(32, 32)[3], 0, "no background expected");
}
