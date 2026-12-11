//! A cell grid addressed in braille dots (2x4 per cell). Depth is averaged per
//! cell and drives brightness, which is what reads as three dimensions.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

const BASE: u32 = 0x2800;
const DOT: [[u8; 2]; 4] = [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
pub const STEPS: usize = 12;

pub struct Canvas {
    pub cw: usize,
    pub ch: usize,
    pub pw: usize,
    pub ph: usize,
    bits: Vec<u8>,
    depth: Vec<f32>,
    count: Vec<u16>,
}

impl Canvas {
    pub fn new(cw: usize, ch: usize) -> Self {
        let (cw, ch) = (cw.max(1), ch.max(1));
        let n = cw * ch;
        Canvas { cw, ch, pw: cw * 2, ph: ch * 4, bits: vec![0; n], depth: vec![0.0; n], count: vec![0; n] }
    }

    pub fn clear(&mut self) {
        self.bits.fill(0);
        self.depth.fill(0.0);
        self.count.fill(0);
    }

    #[inline]
    pub fn plot(&mut self, px: i32, py: i32, depth: f32) {
        if px < 0 || py < 0 || px as usize >= self.pw || py as usize >= self.ph {
            return;
        }
        let (px, py) = (px as usize, py as usize);
        let i = (py >> 2) * self.cw + (px >> 1);
        self.bits[i] |= DOT[py & 3][px & 1];
        self.depth[i] += depth;
        self.count[i] += 1;
    }

    pub fn draw(&self, area: Rect, buf: &mut Buffer, ramp: &[Color]) {
        for row in 0..self.ch.min(area.height as usize) {
            for col in 0..self.cw.min(area.width as usize) {
                let i = row * self.cw + col;
                if self.bits[i] == 0 {
                    continue;
                }
                let avg = self.depth[i] / self.count[i] as f32;
                let step = ((avg * (ramp.len() - 1) as f32) as usize).min(ramp.len() - 1);
                let ch = char::from_u32(BASE + self.bits[i] as u32).unwrap_or(' ');
                if let Some(cell) = buf.cell_mut((area.x + col as u16, area.y + row as u16)) {
                    cell.set_char(ch).set_fg(ramp[step]);
                }
            }
        }
    }
}

/// A dim-to-bright ladder of one hue. `floor` keeps the far side visible;
/// `gamma` shapes the middle.
pub fn ramp(color: Color, floor: f32, gamma: f32) -> Vec<Color> {
    let (r, g, b) = match color {
        Color::Rgb(r, g, b) => (r as f32, g as f32, b as f32),
        _ => (31.0, 143.0, 255.0),
    };
    (0..STEPS)
        .map(|i| {
            let t = (i as f32 / (STEPS - 1) as f32).powf(gamma);
            let t = floor + (1.0 - floor) * t;
            Color::Rgb((r * t) as u8, (g * t) as u8, (b * t) as u8)
        })
        .collect()
}
