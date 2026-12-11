//! Themes. The defaults follow defence-console restraint: near-black neutral
//! backgrounds, cool grey for information, one accent spent on what is live,
//! desaturated semantic colours. `arc-reactor` and `matrix` are the loud
//! alternates. `t` cycles.

use ratatui::style::Color;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub name: &'static str,
    pub primary: Color,
    pub accent: Color,
    pub fg: Color,
    pub dim: Color,
    pub faint: Color,
    pub bg: Color,
    pub surface: Color,
    pub success: Color,
    pub warning: Color,
    pub error: Color,
}

pub const fn rgb(hex: u32) -> Color {
    Color::Rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

pub const THEMES: [Theme; 4] = [
    Theme {
        name: "lattice",
        primary: rgb(0x5a6570),
        accent: rgb(0xe0873c),
        fg: rgb(0xb6bec7),
        dim: rgb(0x6e7780),
        faint: rgb(0x2a3036),
        bg: rgb(0x0a0b0c),
        surface: rgb(0x15181c),
        success: rgb(0x6f9c7d),
        warning: rgb(0xc9a052),
        error: rgb(0xc96f6f),
    },
    Theme {
        name: "gotham",
        primary: rgb(0x47606f),
        accent: rgb(0x5fa8c7),
        fg: rgb(0xa3b4c2),
        dim: rgb(0x627482),
        faint: rgb(0x1f2a33),
        bg: rgb(0x080c11),
        surface: rgb(0x131c25),
        success: rgb(0x6a9d8c),
        warning: rgb(0xc3a24a),
        error: rgb(0xc26b6b),
    },
    Theme {
        name: "arc-reactor",
        primary: rgb(0x0090b0),
        accent: rgb(0x00d9ff),
        fg: rgb(0xa9d8e6),
        dim: rgb(0x5d8796),
        faint: rgb(0x10242e),
        bg: rgb(0x04070a),
        surface: rgb(0x0b1620),
        success: rgb(0x3fbf90),
        warning: rgb(0xd9a441),
        error: rgb(0xe05c5c),
    },
    Theme {
        name: "matrix",
        primary: rgb(0x00913a),
        accent: rgb(0x00ff41),
        fg: rgb(0x8fce9f),
        dim: rgb(0x4f7d5c),
        faint: rgb(0x0c2412),
        bg: rgb(0x000600),
        surface: rgb(0x03160a),
        success: rgb(0x00cc41),
        warning: rgb(0xa8cc00),
        error: rgb(0xe04545),
    },
];

pub fn by_name(name: &str) -> usize {
    THEMES.iter().position(|t| t.name == name).unwrap_or(0)
}

pub fn parse_hex(s: &str) -> Option<Color> {
    let s = s.trim_start_matches('#');
    if s.len() != 6 {
        return None;
    }
    u32::from_str_radix(s, 16).ok().map(rgb)
}
