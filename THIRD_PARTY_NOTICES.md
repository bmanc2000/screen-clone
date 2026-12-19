# Third-party notices

Screen Clone is MIT licensed (see [LICENSE](LICENSE)). The binary also contains the following
fonts, compiled in through the `epaint_default_fonts` crate. Their licence texts are in
[`licenses/`](licenses/).

| Asset | Used for | Licence | Text |
| --- | --- | --- | --- |
| Ubuntu Light (`Ubuntu-Light.ttf`) | egui's default UI font; `sc-render`'s fallback font for annotation text, so it can end up in exported images | Ubuntu Font Licence 1.0 | [licenses/UFL-1.0.txt](licenses/UFL-1.0.txt) |
| Hack Regular (`Hack-Regular.ttf`) | egui's monospace font | MIT (Hack), public domain (DejaVu) and Bitstream Vera licence | [licenses/Hack.txt](licenses/Hack.txt) |
| egui-icons (`egui-icons.ttf`, a subset of emoji-icon-font) | the few icons egui draws itself | MIT | [licenses/emoji-icon-font-MIT.txt](licenses/emoji-icon-font-MIT.txt) |

Rust crate dependencies keep their own licences; `cargo deny check licenses` (see
[deny.toml](deny.toml)) checks that every one is on the allowed list.
