//! Liquid menu morph, pure math (no Windows types).
//! One main spring drives shape, position and content; short pulses add the
//! kick, the rim lens and the joining "neck". Values follow the measurements
//! referenced by GlassView-Player (raphaelsalaja.com/work/glass-menu).
use std::f32::consts::TAU;

pub const RESPONSE: f32 = 0.35;
pub const OPEN_DAMPING: f32 = 0.75;
pub const CLOSE_DAMPING: f32 = 0.8;
pub const CLOSE_RATIO: f32 = 1.4;
const CARRY_TAU: f32 = 0.04;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
impl Rect {
    pub const fn new(x: f32, y: f32, w: f32, h: f32) -> Self { Self { x, y, w, h } }
    pub fn contains(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
    pub fn array(&self) -> [f32; 4] { [self.x, self.y, self.w, self.h] }
}

/// [amount, on s, off s, response s, damping]
type Pulse = [f32; 5];
struct Pulses { kick: Pulse, lens: Pulse, blur: Pulse, field: Pulse }
const OPEN: Pulses = Pulses {
    kick: [-38.05, 0.0067, 0.0878, 0.34, 0.699],
    lens: [-67.74, 0.0, 0.0872, 0.421, 0.999],
    blur: [4.78, 0.0, 0.0896, 0.311, 0.825],
    field: [10000.0, 0.0041, 0.0049, 0.663, 0.852],
};
const CLOSE: Pulses = Pulses {
    kick: [-89.74, 0.0, 0.0372, 0.328, 0.855],
    lens: [-8.53, 0.0077, 0.0853, 0.281, 0.993],
    blur: [4.82, 0.0, 0.0834, 0.312, 0.821],
    field: [374.82, 0.0, 0.0104, 0.441, 0.978],
};

/// Analytic unit step response of a spring.
pub fn step_response(t: f32, response: f32, damping: f32) -> f32 {
    if t <= 0.0 { return 0.0; }
    let w = TAU / response;
    if damping >= 0.999 { return 1.0 - (-w * t).exp() * (1.0 + w * t); }
    let wd = w * (1.0 - damping * damping).sqrt();
    1.0 - (-damping * w * t).exp() * ((wd * t).cos() + damping * w / wd * (wd * t).sin())
}

fn pulse(p: Pulse, t: f32, k: f32) -> f32 {
    let [amount, on, off, response, damping] = p;
    amount * (step_response(t - on * k, response * k, damping)
        - step_response(t - off * k, response * k, damping))
}

/// Semi-implicit Euler in 1 ms substeps: stable for any frame interval.
fn integrate(x: &mut f32, v: &mut f32, target: f32, response: f32, damping: f32, dt: f32) {
    let w = TAU / response;
    let steps = (dt / 0.001).ceil().max(1.0) as u32;
    let h = dt / steps as f32;
    for _ in 0..steps {
        let a = -w * w * (*x - target) - 2.0 * damping * w * *v;
        *v += a * h;
        *x += *v * h;
    }
}

#[derive(Clone, Copy, Default)]
struct Effects { kick: f32, lens: f32, blur: f32, field: f32 }

pub struct Geometry {
    /// Popup glass at rest (window px).
    pub target: Rect,
    /// What the popup grows out of: a button, or a small rect at the click.
    pub pivot: Rect,
    /// True when the pivot is a real glass button that merges with the popup.
    pub has_source: bool,
    pub target_radius: f32,
    /// Resting source corner radius; None = pill (half the short side).
    /// The favorites entry sets this so its last morph frame matches
    /// the resting glass entry exactly.
    pub source_radius: Option<f32>,
    /// DPI scale.
    pub scale: f32,
}

#[derive(Debug, Clone, Copy)]
pub struct Frame {
    pub popup: Rect,
    pub popup_radius: f32,
    /// Content is scaled uniformly around the popup centre (text never stretches).
    pub popup_scale: f32,
    pub source: Rect,
    pub source_radius: f32,
    pub opacity: f32,
    pub content_blur: f32,
    pub lens: f32,
    pub lens_blur: f32,
    pub field: f32,
    pub alpha: f32,
}

pub struct Motion { x: f32, v: f32, opening: bool, t: f32, k: f32, carry: Effects, pub damping: f32 }

impl Motion {
    /// `duration_s` = 0.35 gives the Apple timing; other values stretch it.
    pub fn new(opening: bool, duration_s: f32) -> Self {
        Self { x: if opening { 0.0 } else { 1.0 }, v: 0.0, opening, t: 0.0,
               k: duration_s.clamp(0.05, 1.0) / RESPONSE, carry: Effects::default(), damping: OPEN_DAMPING }
    }
    pub fn opening(&self) -> bool { self.opening }
    pub fn progress(&self) -> f32 { self.x }

    /// Reverse mid-flight, keeping position, velocity and pulse residue.
    pub fn retarget(&mut self, opening: bool) {
        if opening == self.opening { return; }
        self.carry = self.effects();
        self.opening = opening;
        self.t = 0.0;
    }

    pub fn advance(&mut self, dt: f32) {
        let dt = dt.clamp(0.0, 0.05);
        let (target, response, damping) = if self.opening {
            (1.0, RESPONSE * self.k, self.damping)
        } else {
            (0.0, RESPONSE * CLOSE_RATIO * self.k, CLOSE_DAMPING)
        };
        integrate(&mut self.x, &mut self.v, target, response, damping, dt);
        self.t += dt;
    }

    pub fn settled(&self) -> bool {
        let target = if self.opening { 1.0 } else { 0.0 };
        (self.x - target).abs() < 0.002 && self.v.abs() < 0.04 && self.t > 0.3 * self.k
    }

    /// Snap to the resting end so the last frame is exact.
    pub fn finish(&mut self) {
        self.x = if self.opening { 1.0 } else { 0.0 };
        self.v = 0.0;
        self.t = 10.0 * self.k;
        self.carry = Effects::default();
    }

    fn effects(&self) -> Effects {
        let p = if self.opening { OPEN } else { CLOSE };
        let fade = (-self.t / (CARRY_TAU * self.k)).exp();
        Effects {
            kick: pulse(p.kick, self.t, self.k) + self.carry.kick * fade,
            lens: pulse(p.lens, self.t, self.k) + self.carry.lens * fade,
            blur: pulse(p.blur, self.t, self.k) + self.carry.blur * fade,
            field: pulse(p.field, self.t, self.k) + self.carry.field * fade,
        }
    }

    /// Beside geometry (build 19): one glass shape whose rect
    /// interpolates pivot -> target, joined to the shrinking source
    /// by the shader neck. At progress 0 popup == source == pivot
    /// exactly (the resting button); at 1 popup == target, source
    /// gone. No centre-travel big circle.
    pub fn frame_beside(&self, g: &Geometry) -> Frame {
        let (p, s) = (self.x, g.scale);
        let c = p.clamp(0.0, 1.0);
        let fx = self.effects();
        let lerp = |a: f32, b: f32| a + (b - a) * p;
        let popup = Rect::new(lerp(g.pivot.x, g.target.x), lerp(g.pivot.y, g.target.y),
                              lerp(g.pivot.w, g.target.w).max(1.0), lerp(g.pivot.h, g.target.h).max(1.0));
        let pr = g.pivot.w.min(g.pivot.h) / 2.0;
        let gone = ((c - 0.5) / 0.45).clamp(0.0, 1.0);
        let shrink = (1.0 - 0.75 * p).max(0.0) * (1.0 - gone * gone * (3.0 - 2.0 * gone));
        let (sw, sh) = (g.pivot.w * shrink, g.pivot.h * shrink);
        let (px, py) = (g.pivot.x + g.pivot.w / 2.0, g.pivot.y + g.pivot.h / 2.0);
        Frame {
            popup,
            popup_radius: pr + (g.target_radius.min(pr) - pr) * c,
            popup_scale: (popup.w / g.target.w.max(1.0)).max(0.001),
            source: Rect::new(px - sw / 2.0, py - sh / 2.0, sw, sh),
            source_radius: pr * shrink,
            opacity: c,
            content_blur: 4.0 * (1.0 - c) * s,
            lens: fx.lens.abs() * s,
            lens_blur: fx.blur.max(0.0) * s,
            field: fx.field.clamp(0.0, 20.0) * s,
            alpha: 1.0,
        }
    }

    pub fn frame(&self, g: &Geometry) -> Frame {
        let (p, s) = (self.x, g.scale);
        let c = p.clamp(0.0, 1.0);
        let fx = self.effects();
        let (w, h) = (g.target.w, g.target.h);
        let s0 = (g.pivot.w.min(g.pivot.h) / 2.0) / w.max(h).max(1.0);
        let scale = (s0 + (1.0 - s0) * p).max(0.001);
        // Bounds go from (W, W) to (W, H) linearly in progress.
        let box_h = (w + (h - w) * p).max(1.0);
        let (bw, bh) = (w * scale, box_h * scale);
        let (px, py) = (g.pivot.x + g.pivot.w / 2.0, g.pivot.y + g.pivot.h / 2.0);
        let (tx, ty) = (g.target.x + w / 2.0, g.target.y + h / 2.0);
        let travel = ((ty - py) / s / -55.33).clamp(-2.0, 2.0);
        let cx = px + (tx - px) * p;
        let cy = py + (ty - py) * p + fx.kick * travel * s;
        let round = bw.min(bh) / 2.0;
        // Button shrinks, drifts 1/4 of the way and vanishes before landing.
        let gone = ((c - 0.5) / 0.45).clamp(0.0, 1.0);
        let shrink = if g.has_source {
            (1.0 - 0.75 * p).max(0.0) * (1.0 - gone * gone * (3.0 - 2.0 * gone))
        } else { 0.0 };
        let (sw, sh) = (g.pivot.w * shrink, g.pivot.h * shrink);
        let (sx, sy) = (px + (tx - px) * 0.25 * p, py + (ty - py) * 0.25 * p);
        Frame {
            popup: Rect::new(cx - bw / 2.0, cy - bh / 2.0, bw, bh),
            popup_radius: round + (g.target_radius.min(round) - round) * c,
            popup_scale: scale,
            source: Rect::new(sx - sw / 2.0, sy - sh / 2.0, sw, sh),
            source_radius: g.source_radius.map_or(sw.min(sh) / 2.0, |r| r * shrink),
            opacity: c,
            content_blur: 4.0 * (1.0 - c) * s,
            lens: fx.lens.abs() * s,
            lens_blur: fx.blur.max(0.0) * s,
            field: fx.field.clamp(0.0, 20.0) * s,
            alpha: if g.has_source { 1.0 } else { (c * 5.0).min(1.0) },
        }
    }
}

/// Sub-page push/pop (0 = old page, 1 = new page), interruptible.
pub struct PageMotion { x: f32, v: f32, forward: bool }
impl PageMotion {
    pub fn new(forward: bool) -> Self { Self { x: 0.0, v: 0.0, forward } }
    pub fn progress(&self) -> f32 { self.x }
    pub fn forward(&self) -> bool { self.forward }
    /// Swap endpoints; the picture does not jump, velocity carries.
    /// The caller must swap the two page textures too.
    pub fn reverse(&mut self) {
        self.forward = !self.forward;
        self.x = 1.0 - self.x;
        self.v = -self.v;
    }
    pub fn advance(&mut self, dt: f32) {
        let (r, d) = if self.forward { (RESPONSE, OPEN_DAMPING) }
                     else { (RESPONSE * CLOSE_RATIO, CLOSE_DAMPING) };
        integrate(&mut self.x, &mut self.v, 1.0, r, d, dt.clamp(0.0, 0.05));
    }
    pub fn settled(&self) -> bool { (self.x - 1.0).abs() < 0.002 && self.v.abs() < 0.04 }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn geo() -> Geometry {
        Geometry { target: Rect::new(500.0, 100.0, 440.0, 600.0),
                   pivot: Rect::new(980.0, 640.0, 44.0, 44.0),
                   has_source: true, target_radius: 28.0, source_radius: None, scale: 1.0 }
    }
    fn run(m: &mut Motion, n: u32) { for _ in 0..n { m.advance(1.0 / 240.0); } }

    #[test]
    fn lands_on_target() {
        let mut m = Motion::new(true, 0.35);
        run(&mut m, 240);
        assert!(m.settled());
        let f = m.frame(&geo());
        assert!((f.popup.x - 500.0).abs() < 1.0 && (f.popup.h - 600.0).abs() < 1.5);
        assert_eq!(f.source.w, 0.0);
    }
    #[test]
    fn beside_lands_exact() {
        let g = geo();
        let mut m = Motion::new(true, 0.35);
        let f0 = m.frame_beside(&g);
        assert_eq!((f0.popup.x, f0.popup.y, f0.popup.w), (g.pivot.x, g.pivot.y, g.pivot.w));
        assert_eq!(f0.source.w, g.pivot.w);
        run(&mut m, 240);
        let f = m.frame_beside(&g);
        assert!((f.popup.x - g.target.x).abs() < 1.0 && (f.popup.h - g.target.h).abs() < 1.5);
        assert_eq!(f.source.w, 0.0);
    }
    #[test]
    fn interrupt_is_continuous() {
        let mut m = Motion::new(true, 0.35);
        run(&mut m, 29);
        let a = m.frame(&geo());
        m.retarget(false);
        let b = m.frame(&geo());
        assert!((a.popup.y - b.popup.y).abs() < 0.5 && (a.lens - b.lens).abs() < 0.5);
        run(&mut m, 480);
        assert!(m.settled());
    }
    #[test]
    fn page_reverse_is_continuous() {
        let mut m = PageMotion::new(true);
        for _ in 0..29 { m.advance(1.0 / 240.0); }
        let before = m.progress();
        m.reverse();
        assert!((m.progress() - (1.0 - before)).abs() < 1e-6);
        for _ in 0..480 { m.advance(1.0 / 240.0); }
        assert!(m.settled());
    }
}
