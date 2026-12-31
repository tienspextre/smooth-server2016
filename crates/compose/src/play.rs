//! What makes the bar feel alive: coming out from under the pointer, icons that give way and hop,
//! light spreading from a click. Sizes are physical pixels.
use crate::gfx::{Gfx, Layer};
use crate::glass::{fade, fade_late, go, go_at, scale, zoom, Glass};
use crate::visual::{Ease, Prop, Visual};
use crate::{Bitmap, Painter};
use smooth_motion::Spring;
use smooth_shapes::color::Color;
use smooth_shapes::{rect, Rect};
use std::cell::Cell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::Result;

/// How far something is from its place, and how large.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Away {
    pub x: f32,
    pub y: f32,
    pub scale: f32,
}

/// Takes a piece of glass over the edge of the screen and back. What the glass does by itself
/// happens inside, so neither has to know about the other.
pub struct Carrier {
    pub visual: Visual,
    /// From when on nothing of it can be seen.
    gone: Cell<Option<Instant>>,
}

impl Carrier {
    pub fn new(gfx: &Rc<Gfx>, glass: &Glass) -> Result<Carrier> {
        let visual = gfx.visual()?;
        visual.insert_top(&glass.root)?;
        glass.rest(&visual)?;
        Ok(Carrier { visual, gone: Cell::new(None) })
    }
    /// Out of sight, at once.
    pub fn stow(&self) -> Result<()> {
        self.gone.set(Some(Instant::now()));
        fade(&self.visual, None, 0.0, Duration::ZERO, Duration::ZERO)
    }
    /// Come from there to where it belongs. If it has not quite left yet, it just turns around.
    pub fn enter(&self, from: Away, on: Option<Spring>, after: Duration, time: Duration) -> Result<()> {
        let hidden = self.gone.take().is_some_and(|t| Instant::now() >= t);
        let start = |v| hidden.then_some(v);
        let after = if hidden { after } else { Duration::ZERO };
        go(&self.visual, Prop::OffsetX, start(from.x), 0.0, on, after)?;
        go(&self.visual, Prop::OffsetY, start(from.y), 0.0, on, after)?;
        scale(&self.visual, start(from.scale), 1.0, on, after)?;
        fade(&self.visual, start(0.0), 1.0, time, after)
    }
    /// Go there and disappear. `run_up`: see `Motion`.
    pub fn leave(&self, to: Away, on: Option<Spring>, after: Duration, time: Duration, run_up: Option<f32>) -> Result<()> {
        self.gone.set(Some(Instant::now() + after + time));
        let back = |way: f32| run_up.map(|r| -way * r);
        go_at(&self.visual, Prop::OffsetX, None, to.x, on, after, back(to.x))?;
        go_at(&self.visual, Prop::OffsetY, None, to.y, on, after, back(to.y))?;
        scale(&self.visual, None, to.scale, on, after)?;
        fade_late(&self.visual, 0.0, time, after)
    }
}

/// Leave the ground and land again, squashed a little on both occasions. `to`: how far it gets, in one of the four
/// directions. The centre point of the visual is where it stands.
pub fn hop(v: &Visual, to: (f32, f32), time: Duration) -> Result<()> {
    if time.is_zero() {
        return Ok(());
    }
    let rise = Ease::Cubic(0.2, 0.75, 0.45, 1.0);
    let fall = Ease::Cubic(0.55, 0.0, 0.8, 0.25);
    let (way, to, wide, high) = if to.0 != 0.0 { (Prop::OffsetX, to.0, Prop::ScaleY, Prop::ScaleX) } else { (Prop::OffsetY, to.1, Prop::ScaleX, Prop::ScaleY) };
    v.animate_keys(
        way,
        None,
        &[(0.08, 0.0, fall), (0.36, to, rise), (0.64, 0.0, fall), (0.80, to * 0.16, rise), (1.0, 0.0, fall)],
        time,
        Duration::ZERO,
        false,
    );
    v.animate_keys(
        wide,
        None,
        &[(0.08, 1.08, fall), (0.24, 0.95, rise), (0.60, 0.98, fall), (0.70, 1.10, rise), (1.0, 1.0, rise)],
        time,
        Duration::ZERO,
        false,
    );
    v.animate_keys(
        high,
        None,
        &[(0.08, 0.88, fall), (0.24, 1.07, rise), (0.60, 1.02, fall), (0.70, 0.88, rise), (1.0, 1.0, rise)],
        time,
        Duration::ZERO,
        false,
    );
    Ok(())
}

/// Sink by about so many pixels, in one of the four directions, and come back up: what it stands for went away.
pub fn dip(v: &Visual, to: (f32, f32), on: Option<Spring>) -> Result<()> {
    let Some(s) = on else { return Ok(()) };
    let (way, down) = if to.0 != 0.0 { (Prop::OffsetX, to.0) } else { (Prop::OffsetY, to.1) };
    v.animate_spring(way, None, 0.0, Some(down * s.omega * 1.7), s, Duration::ZERO);
    scale(v, None, 1.0, on, Duration::ZERO)
}

fn radial_pixels(n: u32, col: Color) -> Vec<u8> {
    let half = n as f32 / 2.0;
    let stops = [(0.0f32, 1.0f32), (0.35, 0.62), (0.7, 0.18), (1.0, 0.0)];
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let d = ((x as f32 + 0.5 - half).hypot(y as f32 + 0.5 - half) / half).clamp(0.0, 1.0);
            let mut k = 0.0;
            for i in 0..stops.len() - 1 {
                let (t0, v0) = stops[i];
                let (t1, v1) = stops[i + 1];
                if d >= t0 && d <= t1 {
                    k = v0 + (v1 - v0) * ((d - t0) / (t1 - t0));
                    break;
                }
            }
            let a = (col.a * k).clamp(0.0, 1.0);
            let b = (col.b * a * 255.0).round() as u8;
            let g = (col.g * a * 255.0).round() as u8;
            let r = (col.r * a * 255.0).round() as u8;
            out.extend_from_slice(&[b, g, r, (a * 255.0).round() as u8]);
        }
    }
    out
}

/// Round light, fading towards its rim.
fn light_layer(gfx: &Rc<Gfx>, col: Color) -> Result<Layer> {
    const N: u32 = 64;
    let px = radial_pixels(N, col);
    let layer = gfx.layer()?;
    layer.paint(N as f32, N as f32, 1.0, |p| p.raw(N, N, &px))?;
    layer.stretch()?;
    Ok(layer)
}

/// Something in the air above everything else. `w` and `h` as they are on the screen.
fn afloat(gfx: &Rc<Gfx>, w: f32, h: f32, k: f32, draw: impl Fn(&mut Painter)) -> Result<Visual> {
    let l = gfx.layer()?;
    l.paint(w / k, h / k, k, draw)?;
    let v = gfx.visual()?;
    v.insert_top(&l.visual)?;
    Ok(v)
}

/// What hangs on the pointer while it is dragged. It leans back from the way it goes.
pub struct Held {
    /// Its origin is the pointer.
    pub root: Visual,
    body: Visual,
}

impl Held {
    /// `grip` is the place in the picture the pointer has it by.
    pub fn new(gfx: &Rc<Gfx>, b: &Bitmap, (w, h): (f32, f32), grip: (f32, f32), k: f32, spring: Option<Spring>) -> Result<Held> {
        let body = afloat(gfx, w, h, k, |p| p.image(b, p.area(), 0.0, 1.0))?;
        body.set_center(grip.0, grip.1);
        body.set_offset(-grip.0, -grip.1);
        body.set_opacity(0.92);
        if spring.is_some() {
            scale(&body, Some(1.18), 1.0, spring, Duration::ZERO)?;
        }
        let root = gfx.visual()?;
        root.insert_top(&body)?;
        Ok(Held { root, body })
    }
    pub fn at(&self, x: f32, y: f32) -> Result<()> {
        self.root.set_offset(x, y);
        Ok(())
    }
    pub fn lean(&self, degrees: f32, spring: Option<Spring>) -> Result<()> {
        go(&self.body, Prop::Rotation, None, degrees, spring, Duration::ZERO)
    }
    /// It goes into what it was dropped on.
    pub fn leave(&self, spring: Option<Spring>, time: Duration) -> Result<()> {
        scale(&self.body, None, 0.35, spring, Duration::ZERO)?;
        fade(&self.body, None, 0.0, time, Duration::ZERO)
    }
}

/// A picture that flies from one place to another and shrinks on the way. `from` and `to` have the
/// same shape. A `fresh` one pops up where it starts. It is gone when `time` is over.
#[allow(clippy::too_many_arguments)]
pub fn fly(gfx: &Rc<Gfx>, b: &Bitmap, k: f32, from: Rect, to: Rect, radius: f32, fresh: bool, time: Duration) -> Result<Visual> {
    let q = radius * from.w / to.w.max(1.0);
    let v = afloat(gfx, from.w, from.h, k, |p| {
        let a = p.area();
        p.image(b, a, q / k, 1.0);
        p.stroke(a, q / k, 1.0, Color::WHITE.alpha(0.28));
    })?;
    let pop = Ease::Cubic(0.2, 0.9, 0.3, 1.0);
    let side = Ease::Cubic(0.5, 0.0, 0.3, 1.0);
    let down = Ease::Cubic(0.6, -0.12, 0.45, 1.0);
    let small = to.w / from.w.max(1.0);
    let keys = |prop: Prop, start: f32, there: f32, end: f32, ease: Ease| {
        let list = if fresh { vec![(0.0, start, Ease::Linear), (0.24, there, pop), (1.0, end, ease)] } else { vec![(0.0, there, Ease::Linear), (1.0, end, ease)] };
        v.animate_keys(prop, Some(list[0].1), &list, time, Duration::ZERO, false);
    };
    let (x, y) = (from.cx() - from.w * 0.35, from.cy() - from.h * 0.35);
    keys(Prop::OffsetX, x, from.x, to.x, side);
    keys(Prop::OffsetY, y, from.y, to.y, down);
    keys(Prop::ScaleX, 0.7, 1.0, small, side);
    keys(Prop::ScaleY, 0.7, 1.0, small, side);
    if fresh {
        v.animate_keys(Prop::Opacity, Some(0.0), &[(0.0, 0.0, Ease::Linear), (0.12, 1.0, Ease::Linear), (1.0, 1.0, Ease::Linear)], time, Duration::ZERO, false);
    }
    Ok(v)
}

/// Light that spreads from the point of a click inside a rounded place. Stays for `time`.
pub fn bloom(gfx: &Rc<Gfx>, r: Rect, radius: f32, at: (f32, f32), col: Color, time: Duration) -> Result<Visual> {
    let spot = gfx.visual()?;
    spot.set_offset(r.x, r.y);
    spot.set_size(r.w, r.h);
    let q = radius.min(r.w / 2.0).min(r.h / 2.0);
    spot.set_rounded_clip(rect(0.0, 0.0, r.w, r.h), q)?;
    let (x, y) = (at.0 - r.x, at.1 - r.y);
    let reach = x.max(r.w - x).hypot(y.max(r.h - y)) * 1.35;
    let light = light_layer(gfx, col)?;
    let v = &light.visual;
    v.set_size(reach * 2.0, reach * 2.0);
    v.set_offset(x - reach, y - reach);
    v.set_center(reach, reach);
    spot.insert_top(v)?;
    zoom(v, Some(0.12), 1.0, time)?;
    shine(v, &[(0.0, 0.7, Ease::Linear), (0.15, 1.0, Ease::Linear), (0.4, 0.75, Ease::Linear), (1.0, 0.0, Ease::Linear)], time);
    Ok(spot)
}

fn shine(v: &Visual, keys: &[(f32, f32, Ease)], time: Duration) {
    v.animate_keys(Prop::Opacity, keys.first().map(|k| k.1), keys, time, Duration::ZERO, false);
}

/// A glow on the edge of the screen where the pointer touches it.
pub struct Touch {
    pub visual: Visual,
    layer: Layer,
    size: (f32, f32),
}

impl Touch {
    pub fn new(gfx: &Rc<Gfx>, size: (f32, f32), col: Color) -> Result<Touch> {
        let layer = light_layer(gfx, col)?;
        let visual = layer.visual.clone();
        visual.set_size(size.0, size.1);
        visual.set_center(size.0 / 2.0, size.1 / 2.0);
        visual.set_opacity(0.0);
        Ok(Touch { visual, layer, size })
    }
    pub fn tint(&self, col: Color) -> Result<()> {
        let px = radial_pixels(64, col);
        self.layer.paint(64.0, 64.0, 1.0, |p| p.raw(64, 64, &px))?;
        self.visual.set_size(self.size.0, self.size.1);
        Ok(())
    }
    /// Light up around a point and go out again.
    pub fn at(&self, x: f32, y: f32, time: Duration) -> Result<()> {
        if time.is_zero() {
            return Ok(());
        }
        self.visual.set_offset(x - self.size.0 / 2.0, y - self.size.1 / 2.0);
        shine(&self.visual, &[(0.0, 0.0, Ease::Linear), (0.16, 1.0, Ease::Linear), (1.0, 0.0, Ease::Linear)], time);
        zoom(&self.visual, Some(0.35), 1.0, time)
    }
}
