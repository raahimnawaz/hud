//! A frame as SVG, for the README: one positioned text run per stretch of
//! same-coloured cells, each stretched to its exact cell width so braille and
//! box-drawing glyphs from fallback fonts still line up.

use ratatui::buffer::Buffer;
use ratatui::style::Color;

const CW: f32 = 8.4;
const CH: f32 = 17.0;

fn hex(c: Color, default: &str) -> String {
    match c {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        _ => default.to_string(),
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

pub fn render(buf: &Buffer, bg: Color, fg: Color) -> String {
    let (w, h) = (buf.area.width, buf.area.height);
    let (bgs, fgs) = (hex(bg, "#000000"), hex(fg, "#cccccc"));
    let mut out = format!(
        "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{:.0}\" height=\"{:.0}\" viewBox=\"0 0 {:.0} {:.0}\">\n<rect width=\"100%\" height=\"100%\" rx=\"8\" fill=\"{bgs}\"/>\n<g font-family=\"'Fira Mono','FiraMono Nerd Font Mono','JetBrains Mono',Menlo,monospace\" font-size=\"14\" xml:space=\"preserve\">\n",
        w as f32 * CW + 24.0,
        h as f32 * CH + 24.0,
        w as f32 * CW + 24.0,
        h as f32 * CH + 24.0
    );
    for y in 0..h {
        // Backgrounds first, then text runs on top.
        let mut x = 0;
        while x < w {
            let cbg = hex(buf[(x, y)].bg, &bgs);
            let start = x;
            while x < w && hex(buf[(x, y)].bg, &bgs) == cbg {
                x += 1;
            }
            if cbg != bgs {
                out += &format!(
                    "<rect x=\"{:.1}\" y=\"{:.1}\" width=\"{:.1}\" height=\"{CH}\" fill=\"{cbg}\"/>\n",
                    12.0 + start as f32 * CW,
                    12.0 + y as f32 * CH,
                    (x - start) as f32 * CW
                );
            }
        }
        let mut x = 0;
        while x < w {
            let cfg = hex(buf[(x, y)].fg, &fgs);
            let bold = buf[(x, y)].modifier.contains(ratatui::style::Modifier::BOLD);
            // A run is one colour and no spaces: stretching a run that ends
            // in spaces would smear its letters across them.
            let blank = |x: u16| buf[(x, y)].symbol().trim().is_empty();
            if blank(x) {
                x += 1;
                continue;
            }
            let start = x;
            let mut text = String::new();
            while x < w && !blank(x) && hex(buf[(x, y)].fg, &fgs) == cfg && buf[(x, y)].modifier.contains(ratatui::style::Modifier::BOLD) == bold {
                text += buf[(x, y)].symbol();
                x += 1;
            }
            out += &format!(
                "<text x=\"{:.1}\" y=\"{:.1}\" fill=\"{cfg}\"{} textLength=\"{:.1}\" lengthAdjust=\"spacingAndGlyphs\">{}</text>\n",
                12.0 + start as f32 * CW,
                12.0 + y as f32 * CH + 13.0,
                if bold { " font-weight=\"bold\"" } else { "" },
                (x - start) as f32 * CW,
                esc(&text)
            );
        }
    }
    out += "</g>\n</svg>\n";
    out
}
