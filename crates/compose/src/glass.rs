//! A piece of glass: backdrop, tint, rim, shadow and content that all follow one shape.
//!
//! The shape is five spring-animated numbers driven on the CPU and applied to DirectComposition
//! visuals together each frame, so no part can lag behind another.
use crate::gfx::{Gfx, Layer};
use crate::painter::Bitmap;
use crate::visual::{Ease, Prop, Visual, WeakVisual, FRAME};
use smooth_motion::{Animated, Spring};
use smooth_shapes::color::{Color, Palette};
use smooth_shapes::{rect, Rect};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::Result;
use windows::Win32::Graphics::DirectComposition::IDCompositionSurface;

/// Quick start, long soft landing.
pub const EASE: Ease = Ease::Cubic(0.16, 1.0, 0.3, 1.0);

/// How the glass is made; shared by all pieces on one screen.
#[derive(Clone)]
pub enum Backdrop {
    /// Live host backdrop blur (unavailable on Windows Server 2016; falls back to solid tint).
    Live,
    /// The wallpaper, blurred once. Placed at the origin of the overlay.
    Wallpaper(IDCompositionSurface, f32, f32),
    Solid,
}

pub struct GlassStyle {
    pub backdrop: Backdrop,
    /// None at all, if nobody wants one.
    shadow: Option<Rc<Bitmap>>,
    shadow_inset: f32,
    pub shadow_reach: f32,
    /// How far it falls, and which way.
    shadow_drop: (f32, f32),
}

impl GlassStyle {
    /// `round`: 1 for a shadow of round corners, 0 for one of square ones. `way`: where it falls, `(0, 1)` is down.
    pub fn new(_gfx: &Rc<Gfx>, backdrop: Backdrop, scale: f32, (strength, round): (f32, f32), way: (f32, f32)) -> Result<GlassStyle> {
        let (reach, corner) = ((34.0 * scale).round(), (22.0 * scale * round).round());
        let inset = reach + corner;
        let shadow = if strength > 0.0 {
            let n = (inset * 2.0) as u32 + 2;
            Some(Bitmap::new(n, n, shadow_pixels(n, reach, corner, strength)))
        } else {
            None
        };
        let drop = (reach * 0.18).round();
        Ok(GlassStyle { backdrop, shadow, shadow_inset: inset, shadow_reach: reach, shadow_drop: (way.0 * drop, way.1 * drop) })
    }
}

fn shadow_pixels(n: u32, reach: f32, corner: f32, strength: f32) -> Vec<u8> {
    let half = n as f32 / 2.0;
    let edge = half - reach;
    let mut out = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (px, py) = ((x as f32 + 0.5 - half).abs(), (y as f32 + 0.5 - half).abs());
            let (qx, qy) = (px - edge + corner, py - edge + corner);
            let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - corner;
            // A wide soft fall-off plus a tight contact shadow.
            let soft = (1.0 - (d / reach + 0.12).clamp(0.0, 1.0)).powi(3) * 0.62;
            let tight = (1.0 - (d / (reach * 0.22)).clamp(0.0, 1.0)).powi(2) * 0.30;
            let a = ((soft + tight) * strength).clamp(0.0, 1.0);
            out.extend_from_slice(&[0, 0, 0, (a * 255.0).round() as u8]);
        }
    }
    out
}

/// Where a piece of glass is, in physical pixels of its overlay. `ax`/`ay` say which point of it
/// stays put while it grows: `(0.5, 1.0)` is the middle of the bottom edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shape {
    pub rect: Rect,
    pub radius: f32,
}

struct GlassInner {
    gfx: Rc<Gfx>,
    body: Visual,
    backdrop: Visual,
    tint: Layer,
    shadow: Layer,
    shadow_bmp: Option<Rc<Bitmap>>,
    shadow_inset: f32,
    shadow_key: (i32, i32),
    shadow_drop: (f32, f32),
    shadow_flat: bool,
    rim: Layer,
    rim_key: (i32, i32, i32),
    rim_colors: (Color, Color),
    rim_width: f32,
    shadow_reach: f32,
    wallpaper: bool,
    overlay: (f32, f32),
    anchor: (f32, f32),
    values: [Animated; 5],
    visible: bool,
    pressed: bool,
    bare: bool,
    lifted: (f32, f32),
    fade_until: Option<Instant>,
    pinned: Vec<(WeakVisual, f32, f32)>,
    rests: Vec<WeakVisual>,
    animating: bool,
}

impl GlassInner {
    fn numbers(&self, s: Shape) -> [f32; 5] {
        let (ax, ay) = self.anchor;
        [s.rect.x + s.rect.w * ax, s.rect.y + s.rect.h * ay, s.rect.w, s.rect.h, s.radius]
    }

    fn current_shape(&self, now: Instant) -> Shape {
        let [px, py, w, h, r] = [0, 1, 2, 3, 4].map(|i| self.values[i].value(now));
        let (ax, ay) = self.anchor;
        Shape { rect: rect(px - w * ax, py - h * ay, w, h), radius: r }
    }

    fn apply_shape(&mut self, now: Instant) {
        let [px, py, w, h, r] = [0, 1, 2, 3, 4].map(|i| self.values[i].value(now));
        let (ax, ay) = self.anchor;
        let x = px - w * ax;
        let y = py - h * ay;
        let clamped_r = r.min(w / 2.0).min(h / 2.0).max(0.0);

        let _ = self.body.set_rounded_clip(rect(x, y, w.max(0.0), h.max(0.0)), clamped_r);

        if self.wallpaper {
            self.backdrop.set_offset(0.0, 0.0);
            self.backdrop.set_size(self.overlay.0, self.overlay.1);
        } else {
            self.backdrop.set_offset(x, y);
            self.backdrop.set_size(w.max(0.0), h.max(0.0));
        }

        self.tint.visual.set_offset(x, y);
        self.tint.visual.set_size(w.max(0.0), h.max(0.0));

        let sr = self.shadow_reach;
        self.shadow.visual.set_offset(x - sr + self.shadow_drop.0, y - sr + self.shadow_drop.1);
        if !self.shadow_flat && w >= 1.0 && h >= 1.0 {
            if let Some(bmp) = self.shadow_bmp.clone() {
                self.shadow.visual.set_visible(true);
                let sw = (w + sr * 2.0).round().max(1.0);
                let sh = (h + sr * 2.0).round().max(1.0);
                let skey = (sw as i32, sh as i32);
                if skey != self.shadow_key {
                    let inset = self.shadow_inset;
                    if self.shadow.paint(sw, sh, 1.0, |p| p.nine_slice(&bmp, inset, sw, sh)).is_ok() {
                        self.shadow_key = skey;
                    }
                }
            } else {
                self.shadow.visual.set_visible(false);
            }
        } else {
            self.shadow.visual.set_visible(false);
        }

        self.rim.visual.set_offset(x, y);
        if w >= 1.0 && h >= 1.0 {
            self.rim.visual.set_visible(true);
            let key = (w.round() as i32, h.round() as i32, clamped_r.round() as i32);
            if key != self.rim_key {
                let (top, bot) = self.rim_colors;
                let rw = w.round().max(1.0);
                let rh = h.round().max(1.0);
                let rr = clamped_r.min(rw / 2.0).min(rh / 2.0);
                let line = self.rim_width;
                if self.rim.paint(rw, rh, 1.0, |p| p.stroke_gradient(rect(0.0, 0.0, rw, rh), rr, line, &[(0.0, top), (1.0, bot)])).is_ok() {
                    self.rim_key = key;
                }
            }
        } else {
            self.rim.visual.set_visible(false);
        }

        self.pinned.retain(|(weak, pw, ph)| {
            let Some(v) = weak.upgrade() else { return false };
            v.set_offset(px - *pw * ax, py - *ph * ay);
            true
        });
        self.rests.retain(|weak| {
            let Some(v) = weak.upgrade() else { return false };
            v.set_center(px, py);
            true
        });
    }
}

pub struct Glass {
    pub root: Visual,
    /// Clipped to the shape; its origin is the overlay's origin.
    pub content: Visual,
    /// Not clipped; its origin is the overlay's origin too.
    pub above: Visual,
    inner: Rc<RefCell<GlassInner>>,
}

impl Glass {
    pub fn new(gfx: &Rc<Gfx>, overlay: (f32, f32)) -> Result<Glass> {
        let root = gfx.visual()?;
        let shadow = gfx.layer()?;
        let body = gfx.visual()?;
        body.set_size(overlay.0, overlay.1);
        let backdrop = gfx.visual()?;
        let tint = gfx.layer()?;
        let content = gfx.visual()?;
        body.insert_top(&backdrop)?;
        body.insert_top(&tint.visual)?;
        body.insert_top(&content)?;

        let rim = gfx.layer()?;
        let above = gfx.visual()?;

        root.insert_top(&shadow.visual)?;
        root.insert_top(&body)?;
        root.insert_top(&rim.visual)?;
        root.insert_top(&above)?;
        root.set_visible(false);

        let inner = Rc::new(RefCell::new(GlassInner {
            gfx: gfx.clone(),
            body,
            backdrop,
            tint,
            shadow,
            shadow_bmp: None,
            shadow_inset: 0.0,
            shadow_key: (-1, -1),
            shadow_drop: (0.0, 0.0),
            shadow_flat: false,
            rim,
            rim_key: (-1, -1, -1),
            rim_colors: (Color::WHITE.alpha(0.0), Color::WHITE.alpha(0.0)),
            rim_width: 1.0,
            shadow_reach: 0.0,
            wallpaper: false,
            overlay,
            anchor: (0.0, 0.0),
            values: [Animated::new(0.0); 5],
            visible: false,
            pressed: false,
            bare: false,
            lifted: (0.0, 0.0),
            fade_until: None,
            pinned: Vec::new(),
            rests: Vec::new(),
            animating: false,
        }));
        Ok(Glass { root, content, above, inner })
    }

    /// On Windows 11 this blurs glass stacked on top of other glass. Without live host blur the
    /// underlying backdrop is already opaque, so this is a no-op.
    pub fn over(&self) -> Result<()> {
        Ok(())
    }

    pub fn style(&self, s: &GlassStyle, p: &Palette) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        match &s.backdrop {
            Backdrop::Wallpaper(surf, bw, bh) => {
                inner.wallpaper = true;
                inner.backdrop.set_content(surf, *bw, *bh)?;
                inner.backdrop.set_stretch(true);
                inner.backdrop.set_offset(0.0, 0.0);
                inner.backdrop.set_size(inner.overlay.0, inner.overlay.1);
            }
            Backdrop::Live | Backdrop::Solid => {
                inner.wallpaper = false;
                let surf = inner.gfx.solid_surface(p.solid)?;
                inner.backdrop.set_content(&surf, 16.0, 16.0)?;
                inner.backdrop.set_stretch(true);
            }
        }
        inner.tint.paint(16.0, 64.0, 1.0, |paint| paint.fill_gradient(paint.area(), 0.0, &[(0.0, p.tint.0), (1.0, p.tint.1)], false))?;
        inner.tint.stretch()?;

        inner.rim_colors = p.rim;
        inner.rim_width = if p.edge.is_some() { 2.0 } else { 1.0 };
        inner.rim_key = (-1, -1, -1);

        inner.shadow_bmp = s.shadow.clone();
        inner.shadow_inset = s.shadow_inset;
        inner.shadow_reach = s.shadow_reach;
        inner.shadow_drop = s.shadow_drop;
        inner.shadow_key = (-1, -1);

        inner.apply_shape(Instant::now());
        Ok(())
    }

    pub fn resize_overlay(&self, w: f32, h: f32) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.overlay = (w, h);
        inner.body.set_size(w, h);
        if inner.wallpaper {
            inner.backdrop.set_size(w, h);
        }
        Ok(())
    }

    /// Tie content of size `w`×`h` to the resting point: while the glass grows from its bottom
    /// edge the content stays on that edge and is only uncovered.
    pub fn pin(&self, v: &Visual, w: f32, h: f32) -> Result<()> {
        v.set_size(w, h);
        let mut inner = self.inner.borrow_mut();
        let now = Instant::now();
        let [px, py, ..] = [0, 1, 2, 3, 4].map(|i| inner.values[i].value(now));
        let (ax, ay) = inner.anchor;
        v.set_offset(px - w * ax, py - h * ay);
        inner.pinned.retain(|(weak, ..)| weak.upgrade().is_some());
        inner.pinned.push((v.downgrade(), w, h));
        Ok(())
    }

    /// Change the resting point without moving anything.
    pub fn set_anchor(&self, ax: f32, ay: f32) -> Result<()> {
        let shape = {
            let mut inner = self.inner.borrow_mut();
            if inner.anchor == (ax, ay) {
                return Ok(());
            }
            let shape = inner.current_shape(Instant::now());
            inner.anchor = (ax, ay);
            shape
        };
        self.move_to(shape, None)
    }

    /// Head for a shape. `None` jumps there.
    pub fn move_to(&self, s: Shape, spring: Option<Spring>) -> Result<()> {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        let target = inner.numbers(s);
        let mut moving = false;
        for (i, a) in inner.values.iter_mut().enumerate() {
            if a.target() != target[i] || (spring.is_none() && !a.settled(now)) {
                a.go(now, target[i], spring);
            }
            moving |= !a.settled(now);
        }
        inner.apply_shape(now);
        if moving && !inner.animating {
            inner.animating = true;
            let weak = Rc::downgrade(&self.inner);
            inner.gfx.add_anim(Box::new(move |t| {
                let Some(rc) = weak.upgrade() else { return None };
                let mut inner = rc.borrow_mut();
                inner.apply_shape(t);
                if inner.values.iter().all(|v| v.settled(t)) {
                    inner.animating = false;
                    None
                } else {
                    Some(t + FRAME)
                }
            }));
        }
        Ok(())
    }

    /// Put what has arrived where it belongs once more.
    pub fn settle(&self) -> Result<()> {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        let mut changed = false;
        for a in &mut inner.values {
            if a.settled(now) {
                let to = a.target();
                if (a.value(now) - to).abs() > 1e-4 {
                    a.go(now, to, None);
                    changed = true;
                }
            }
        }
        if changed {
            inner.apply_shape(now);
        }
        Ok(())
    }

    /// Where it is on screen right now.
    pub fn shape(&self, now: Instant) -> Shape {
        self.inner.borrow().current_shape(now)
    }

    pub fn target(&self) -> Shape {
        let inner = self.inner.borrow();
        let [px, py, w, h, r] = [0, 1, 2, 3, 4].map(|i| inner.values[i].target());
        let (ax, ay) = inner.anchor;
        Shape { rect: rect(px - w * ax, py - h * ay, w, h), radius: r }
    }

    /// How long until nothing of it is more than a pixel from where it belongs.
    pub fn left(&self, now: Instant) -> Duration {
        self.inner.borrow().values.iter().map(|v| v.left(now, 1.0)).max().unwrap_or_default()
    }

    pub fn settled(&self, now: Instant) -> bool {
        self.inner.borrow().values.iter().all(|v| v.settled(now))
    }

    pub fn visible(&self) -> bool {
        self.inner.borrow().visible
    }

    pub fn show(&self) -> Result<()> {
        {
            let mut inner = self.inner.borrow_mut();
            inner.visible = true;
            inner.fade_until = None;
        }
        self.root.set_visible(true);
        fade(&self.root, None, 1.0, Duration::ZERO, Duration::ZERO)?;
        scale(&self.root, None, 1.0, None, Duration::ZERO)
    }

    pub fn hide(&self) -> Result<()> {
        {
            let mut inner = self.inner.borrow_mut();
            inner.visible = false;
            inner.fade_until = None;
        }
        self.root.set_visible(false);
        Ok(())
    }

    /// On Windows 11 this refreshes live host blur. Without live blur this is a no-op.
    pub fn freshen(&self) -> Result<()> {
        Ok(())
    }

    /// Only what is in it can be seen, because it lies on glass that is there for several.
    pub fn bare(&self, on: bool, time: Duration) -> Result<()> {
        let parts = {
            let mut inner = self.inner.borrow_mut();
            if inner.bare == on {
                return Ok(());
            }
            inner.bare = on;
            [inner.shadow.visual.clone(), inner.backdrop.clone(), inner.tint.visual.clone(), inner.rim.visual.clone()]
        };
        let to = if on { 0.0 } else { 1.0 };
        parts.iter().try_for_each(|v| fade(v, None, to, time, Duration::ZERO))
    }

    /// It ends where windows begin, so it throws no shadow on them.
    pub fn flat(&self) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.shadow_flat = true;
        inner.shadow.visual.set_visible(false);
        Ok(())
    }

    /// Give way a little under the finger.
    pub fn press(&self, down: bool, on: Option<Spring>) -> Result<()> {
        let r = {
            let mut inner = self.inner.borrow_mut();
            if inner.pressed == down {
                return Ok(());
            }
            inner.pressed = down;
            let [px, py, w, h, _] = [0, 1, 2, 3, 4].map(|i| inner.values[i].target());
            let (ax, ay) = inner.anchor;
            rect(px - w * ax, py - h * ay, w, h)
        };
        self.root.set_center(r.cx(), r.cy());
        scale(&self.root, None, if down { 0.955 } else { 1.0 }, on, Duration::ZERO)
    }

    /// Rise towards the pointer by so many pixels; `(0.0, 0.0)` to lie down again.
    pub fn lift(&self, by: (f32, f32), on: Option<Spring>) -> Result<()> {
        let was = {
            let mut inner = self.inner.borrow_mut();
            let old = inner.lifted;
            inner.lifted = by;
            old
        };
        if was.0 != by.0 {
            go(&self.root, Prop::OffsetX, None, by.0, on, Duration::ZERO)?;
        }
        if was.1 != by.1 {
            go(&self.root, Prop::OffsetY, None, by.1, on, Duration::ZERO)?;
        }
        Ok(())
    }

    /// Tie a visual's centre point to the glass's resting point.
    pub(crate) fn rest(&self, v: &Visual) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        let now = Instant::now();
        let [px, py, ..] = [0, 1, 2, 3, 4].map(|i| inner.values[i].value(now));
        v.set_center(px, py);
        inner.rests.retain(|w| w.upgrade().is_some());
        inner.rests.push(v.downgrade());
        Ok(())
    }

    pub fn anchor(&self) -> (f32, f32) {
        self.inner.borrow().anchor
    }

    /// Fade and scale in from the point nearest its owner.
    pub fn pop_in(&self, from: (f32, f32), time: Duration) -> Result<()> {
        self.show()?;
        if time.is_zero() {
            return Ok(());
        }
        self.root.set_center(from.0, from.1);
        fade(&self.root, Some(0.0), 1.0, time, Duration::ZERO)?;
        zoom(&self.root, Some(0.93), 1.0, time)
    }

    pub fn pop_out(&self, time: Duration) -> Result<()> {
        if time.is_zero() || !self.visible() {
            return self.hide();
        }
        self.fade_out(time)?;
        zoom(&self.root, None, 0.96, time)
    }

    /// Appear in place. On its way out it turns around where it is.
    pub fn fade_in(&self, time: Duration) -> Result<()> {
        let from = (!self.leaving()).then_some(0.0);
        {
            let mut inner = self.inner.borrow_mut();
            inner.visible = true;
            inner.fade_until = None;
        }
        self.root.set_visible(true);
        fade(&self.root, from, 1.0, time, Duration::ZERO)
    }

    pub fn fade_out(&self, time: Duration) -> Result<()> {
        {
            let mut inner = self.inner.borrow_mut();
            inner.visible = false;
            inner.fade_until = Some(Instant::now() + time);
        }
        fade(&self.root, None, 0.0, time, Duration::ZERO)
    }

    /// On its way out, but still to be seen.
    pub fn leaving(&self) -> bool {
        self.inner.borrow().fade_until.is_some()
    }

    /// Finish a `pop_out`. Returns when to call again.
    pub fn tick(&self, now: Instant) -> Result<Option<Instant>> {
        let until = self.inner.borrow().fade_until;
        match until {
            Some(t) if now >= t => self.hide().map(|_| None),
            other => Ok(other),
        }
    }
}

pub fn fade(v: &Visual, from: Option<f32>, to: f32, time: Duration, delay: Duration) -> Result<()> {
    fade_by(EASE, v, from, to, time, delay)
}

/// Stays in sight for most of the time, for what should be seen leaving.
pub fn fade_late(v: &Visual, to: f32, time: Duration, delay: Duration) -> Result<()> {
    fade_by(Ease::Cubic(0.4, 0.0, 0.85, 1.0), v, None, to, time, delay)
}

fn fade_by(ease: Ease, v: &Visual, from: Option<f32>, to: f32, time: Duration, delay: Duration) -> Result<()> {
    if time.is_zero() {
        if delay.is_zero() {
            v.set_opacity(to);
            return put(v, Prop::Opacity, to);
        }
        v.animate_keys(Prop::Opacity, from, &[(0.0, to, Ease::Step), (1.0, to, Ease::Step)], Duration::from_millis(1), delay, false);
        return Ok(());
    }
    let mut keys = Vec::with_capacity(2);
    if let Some(f) = from {
        keys.push((0.0, f, Ease::Linear));
    }
    keys.push((1.0, to, ease));
    v.animate_keys(Prop::Opacity, from, &keys, time, delay, false);
    Ok(())
}

pub fn zoom(v: &Visual, from: Option<f32>, to: f32, time: Duration) -> Result<()> {
    let dur = time.max(Duration::from_millis(1));
    let mut keys = Vec::with_capacity(2);
    if let Some(f) = from {
        keys.push((0.0, f, Ease::Linear));
    }
    keys.push((1.0, to, EASE));
    for p in [Prop::ScaleX, Prop::ScaleY] {
        v.animate_keys(p, from, &keys, dur, Duration::ZERO, false);
    }
    Ok(())
}

pub fn put(v: &Visual, prop: Prop, val: f32) -> Result<()> {
    v.set_prop(prop, val);
    Ok(())
}

pub fn go(v: &Visual, prop: Prop, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration) -> Result<()> {
    go_at(v, prop, from, to, on, after, None)
}

/// The same with a speed of its own to set out with.
pub fn go_at(v: &Visual, prop: Prop, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration, speed: Option<f32>) -> Result<()> {
    let Some(s) = on.filter(|_| from != Some(to)) else {
        return put(v, prop, to);
    };
    v.animate_spring(prop, from, to, speed, s, after);
    Ok(())
}

pub fn scale(v: &Visual, from: Option<f32>, to: f32, on: Option<Spring>, after: Duration) -> Result<()> {
    for p in [Prop::ScaleX, Prop::ScaleY] {
        go(v, p, from, to, on, after)?;
    }
    Ok(())
}
