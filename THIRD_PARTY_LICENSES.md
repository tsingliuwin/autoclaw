# Third-party licenses

Files from other projects that are distributed with AutoClaw, beyond the
Rust crates listed in `Cargo.toml` (each of them carries its own license
in its registry package).

## Geist font (embedded in the executable)

- Files: `assets/fonts/Geist-latin-wght-normal.woff2`,
  `assets/fonts/Geist-latin-wght-italic.woff2`,
  `assets/fonts/Geist-latin-ext-wght-normal.woff2`
- Source: the `@fontsource-variable/geist` npm package (version 5.3.1),
  from <https://github.com/vercel/geist-font>
- Copyright 2024 The Geist Project Authors
  (<https://github.com/vercel/geist-font>)
- License: SIL Open Font License, Version 1.1 — the full text is in
  `assets/fonts/LICENSE-Geist.txt`

The font is the last-resort Latin font of the render tools: it is
registered after every system font and only draws what no other font
covers. The license permits embedding it in the executable; a
distribution of AutoClaw (the npm packages, the release archives, the
Docker image) must include this notice and the license text.
