//! The rotating wireframe core. Bound to real state: it spins up while panels
//! poll, pulses when an action fires, wobbles red when something fails, and
//! contracts while a destructive confirm is open.
//!
//! The point cloud is built once per resize; each frame applies one rotation
//! and rasterises into the braille canvas. Nothing is culled: back-facing
//! points stay visible but dim, which gives the translucent look.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Color;

use crate::ui::braille::{ramp, Canvas};
use crate::ui::theme::rgb;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Idle,
    Polling,
    Action,
    Error,
    PowerArmed,
    /// An agent's action running: the action pulse, in magenta.
    Agent,
}

struct Params {
    spin: f32,
    scale: f32,
    jitter: f32,
    color: Option<Color>,
    wobble: f32,
}

fn params(s: State) -> Params {
    match s {
        State::Idle => Params { spin: 0.35, scale: 1.0, jitter: 0.0, color: None, wobble: 0.0 },
        State::Polling => Params { spin: 1.6, scale: 1.03, jitter: 0.0, color: None, wobble: 0.0 },
        State::Action => Params { spin: 0.9, scale: 1.0, jitter: 0.0, color: None, wobble: 0.0 },
        State::Error => Params { spin: 0.45, scale: 0.97, jitter: 0.9, color: Some(rgb(0xff4d4d)), wobble: 0.22 },
        State::Agent => Params { spin: 0.9, scale: 1.0, jitter: 0.0, color: Some(rgb(0xff5fd2)), wobble: 0.0 },
        State::PowerArmed => Params { spin: 3.4, scale: 0.82, jitter: 0.35, color: Some(rgb(0xff2222)), wobble: 0.0 },
    }
}

/// A point fixed on the globe: a machine hud knows about.
#[derive(Clone, Debug)]
pub struct Marker {
    pub lat: f32,
    pub lon: f32,
    pub online: bool,
    /// Draw a great-circle link from this machine to it.
    pub linked: bool,
}

pub struct Sphere {
    pub accent: Color,
    state: State,
    yaw: f32,
    elapsed: f32,
    pulse: f32,
    seed: u32,
    cloud: Vec<[f32; 3]>,
    canvas: Option<Canvas>,
    ramps: Vec<(Color, Vec<Color>)>,
    pub markers: Vec<Marker>,
}

pub fn build_cloud(radius: f32) -> Vec<[f32; 3]> {
    use std::f32::consts::PI;
    // Spacing matters more than count: rings closer than ~4 dots at the
    // equator fill into a blob, so ring counts follow the drawn radius.
    let circumference = 2.0 * PI * radius.max(4.0);
    let samples = (circumference * 1.4).clamp(60.0, 260.0) as usize;
    let lat_rings = ((radius / 4.0) as usize).clamp(6, 11);
    let meridians = ((radius / 3.2) as usize).clamp(8, 13);
    let mut pts = Vec::with_capacity(samples * (lat_rings + meridians));
    for i in 1..lat_rings {
        let lat = -PI / 2.0 + PI * i as f32 / lat_rings as f32;
        for j in 0..samples {
            let lon = 2.0 * PI * j as f32 / samples as f32;
            pts.push([lat.cos() * lon.cos(), lat.sin(), lat.cos() * lon.sin()]);
        }
    }
    for i in 0..meridians {
        let lon = 2.0 * PI * i as f32 / meridians as f32;
        for j in 0..samples {
            let lat = -PI / 2.0 + PI * j as f32 / samples as f32;
            pts.push([lat.cos() * lon.cos(), lat.sin(), lat.cos() * lon.sin()]);
        }
    }
    pts
}

fn unit(lat: f32, lon: f32) -> [f32; 3] {
    [lat.cos() * lon.cos(), lat.sin(), lat.cos() * lon.sin()]
}

impl Sphere {
    pub fn new(accent: Color) -> Self {
        Sphere {
            accent,
            state: State::Idle,
            yaw: 0.0,
            elapsed: 0.0,
            pulse: 0.0,
            seed: 0x9e37_79b9,
            cloud: vec![],
            canvas: None,
            ramps: vec![],
            markers: vec![],
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn set_state(&mut self, s: State) {
        if matches!(s, State::Action | State::Agent) && self.state != s {
            self.pulse = 0.001;
        }
        self.state = s;
    }

    pub fn tick(&mut self, dt: f32) {
        let p = params(self.state);
        self.yaw = (self.yaw + p.spin * dt) % (2.0 * std::f32::consts::PI);
        self.elapsed += dt;
        if self.pulse > 0.0 {
            self.pulse += dt / 0.9;
            if self.pulse >= 1.0 {
                self.pulse = 0.0;
            }
        }
    }

    fn rand(&mut self) -> f32 {
        // xorshift: the jitter only needs to look noisy.
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 17;
        self.seed ^= self.seed << 5;
        (self.seed % 10_000) as f32 / 10_000.0
    }

    fn ramp_for(&mut self, c: Color) -> Vec<Color> {
        if let Some((_, r)) = self.ramps.iter().find(|(k, _)| *k == c) {
            return r.clone();
        }
        let r = ramp(c, 0.10, 0.85);
        self.ramps.push((c, r.clone()));
        r
    }

    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        if area.width < 4 || area.height < 3 {
            return;
        }
        let (w, h) = (area.width as usize, area.height as usize);
        let rebuild = self.canvas.as_ref().map_or(true, |c| c.cw != w || c.ch != h);
        if rebuild {
            self.canvas = Some(Canvas::new(w, h));
        }
        let mut canvas = self.canvas.take().unwrap();
        canvas.clear();

        let p = params(self.state);
        let colour = p.color.unwrap_or(self.accent);
        let base_r = (canvas.pw.min(canvas.ph) as f32) / 2.0 * 0.92;
        let radius = base_r * p.scale;
        let (cx, cy) = (canvas.pw as f32 / 2.0, canvas.ph as f32 / 2.0);
        if rebuild || self.cloud.is_empty() {
            self.cloud = build_cloud(base_r);
        }
        let mut pitch = 0.42f32;
        if p.wobble > 0.0 {
            pitch += (self.elapsed * 5.1).sin() * p.wobble;
        }
        let (cy_, sy) = (self.yaw.cos(), self.yaw.sin());
        let (cp, sp) = (pitch.cos(), pitch.sin());
        let project = |v: [f32; 3]| -> (f32, f32, f32) {
            let rx = v[0] * cy_ + v[2] * sy;
            let rz = -v[0] * sy + v[2] * cy_;
            let ry = v[1] * cp - rz * sp;
            let rz = v[1] * sp + rz * cp;
            (cx + rx * radius, cy + ry * radius, (rz + 1.0) * 0.5)
        };

        let cloud = std::mem::take(&mut self.cloud);
        for v in &cloud {
            let (mut px, mut py, d) = project(*v);
            if p.jitter > 0.0 && self.rand() < p.jitter * 0.06 {
                px += (self.rand() - 0.5) * 5.0;
                py += (self.rand() - 0.5) * 3.0;
            }
            canvas.plot(px as i32, py as i32, d * 0.85);
        }
        self.cloud = cloud;

        // Machines: links first, so the markers sit on top.
        let home = unit(0.35, 0.0);
        for m in &self.markers {
            let dest = unit(m.lat, m.lon);
            if m.linked {
                let n = 48;
                for i in 0..=n {
                    let t = i as f32 / n as f32;
                    let mut v = [0.0; 3];
                    for k in 0..3 {
                        v[k] = home[k] * (1.0 - t) + dest[k] * t;
                    }
                    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt().max(1e-3);
                    // Lift the arc off the surface toward its middle.
                    let lift = 1.0 + 0.25 * (std::f32::consts::PI * t).sin();
                    let v = [v[0] / len * lift, v[1] / len * lift, v[2] / len * lift];
                    let (px, py, d) = project(v);
                    if m.online || i % 3 != 0 {
                        canvas.plot(px as i32, py as i32, if m.online { 0.6 + 0.4 * d } else { 0.3 * d });
                    }
                }
            }
            let (px, py, d) = project(dest);
            let b = if m.online { 1.0 } else { 0.35 + 0.2 * d };
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1), (-1, 0), (0, -1), (2, 0), (0, 2)] {
                canvas.plot(px as i32 + dx, py as i32 + dy, b);
            }
        }
        // This machine is always on the map: the point every link starts from.
        {
            let (px, py, _) = project(home);
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1), (-1, 0), (0, -1), (2, 0), (0, 2), (-1, -1), (2, 2)] {
                canvas.plot(px as i32 + dx, py as i32 + dy, 1.0);
            }
        }

        if self.pulse > 0.0 {
            let t = self.pulse;
            let r = radius * (1.0 + t * 0.55);
            let bright = (1.0 - t).max(0.0);
            let steps = ((r * 3.0) as usize).max(40);
            for i in 0..steps {
                let a = 2.0 * std::f32::consts::PI * i as f32 / steps as f32;
                canvas.plot((cx + a.cos() * r) as i32, (cy + a.sin() * r * 0.98) as i32, bright);
            }
        }

        let ramp = self.ramp_for(colour);
        canvas.draw(area, buf, &ramp);
        self.canvas = Some(canvas);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_size_stays_bounded() {
        for r in [6.0, 20.0, 60.0] {
            let n = build_cloud(r).len();
            assert!(n > 500 && n < 7000, "radius {r}: {n} points");
        }
    }

    #[test]
    fn renders_dots() {
        let mut s = Sphere::new(rgb(0x1f8fff));
        let area = Rect::new(0, 0, 30, 14);
        let mut buf = Buffer::empty(area);
        s.render(area, &mut buf);
        let lit = buf.content.iter().filter(|c| c.symbol() != " ").count();
        assert!(lit > 100, "only {lit} cells lit");
    }
}
