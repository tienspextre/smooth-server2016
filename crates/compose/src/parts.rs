//! Small things that move on top of painted content. Sizes are physical pixels.
use crate::gfx::{Gfx, Layer};
use crate::glass::{fade, go, put};
use crate::painter::TextStyle;
use crate::visual::{Ease, Prop, Visual, WeakVisual, FRAME};
use smooth_motion::{Animated, Spring};
use smooth_shapes::color::Color;
use smooth_shapes::{rect, Rect};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};
use windows::core::Result;

/// Move a visual to a place, on a spring or at once.
pub fn glide(v: &Visual, x: f32, y: f32, on: Option<Spring>) -> Result<()> {
    match on {
        Some(s) => {
            go(v, Prop::OffsetX, None, x, Some(s), Duration::ZERO)?;
            go(v, Prop::OffsetY, None, y, Some(s), Duration::ZERO)
        }
        None => {
            v.set_offset(x, y);
            put(v, Prop::OffsetX, x)?;
            put(v, Prop::OffsetY, y)
        }
    }
}

struct FrameInner {
    gfx: Rc<Gfx>,
    layer: Layer,
    line: f32,
    color: Color,
    radius: f32,
    values: [Animated; 4],
    at: Option<Rect>,
    painted: (i32, i32, i32),
    animating: bool,
}

impl FrameInner {
    fn apply(&mut self, now: Instant) {
        let [x, y, w, h] = [0, 1, 2, 3].map(|i| self.values[i].value(now));
        self.layer.visual.set_offset(x, y);
        if w < 1.0 || h < 1.0 {
            return;
        }
        let pw = w.round().max(1.0);
        let ph = h.round().max(1.0);
        let q = self.radius.max(0.0).min(pw / 2.0).min(ph / 2.0);
        let key = (pw as i32, ph as i32, q.round() as i32);
        if key != self.painted {
            let (line, col) = (self.line, self.color);
            let res = self.layer.paint(pw, ph, 1.0, |p| {
                let a = rect(0.0, 0.0, pw, ph);
                if line > 0.0 {
                    p.stroke(a, q, line, col);
                } else {
                    p.fill(a, q, col);
                }
            });
            if res.is_ok() {
                self.painted = key;
            }
        }
    }

    fn move_to(&mut self, r: Rect, spring: Option<Spring>, now: Instant) -> bool {
        let target = [r.x, r.y, r.w, r.h];
        let mut moving = false;
        for (i, a) in self.values.iter_mut().enumerate() {
            if a.target() != target[i] || (spring.is_none() && !a.settled(now)) {
                a.go(now, target[i], spring);
            }
            moving |= !a.settled(now);
        }
        self.apply(now);
        moving
    }
}

/// A rounded outline or highlight that glides from place to place.
pub struct Frame {
    pub visual: Visual,
    inner: Rc<RefCell<FrameInner>>,
}

impl Frame {
    /// `line`: thickness of the outline; 0 for a filled highlight.
    pub fn new(gfx: &Rc<Gfx>, _area: (f32, f32), line: f32, col: Color) -> Result<Frame> {
        let layer = gfx.layer()?;
        let visual = layer.visual.clone();
        visual.set_opacity(0.0);
        let inner = Rc::new(RefCell::new(FrameInner {
            gfx: gfx.clone(),
            layer,
            line,
            color: col,
            radius: 0.0,
            values: [Animated::new(0.0); 4],
            at: None,
            painted: (-1, -1, -1),
            animating: false,
        }));
        Ok(Frame { visual, inner })
    }

    pub fn color(&self, _gfx: &Rc<Gfx>, col: Color) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        if inner.color != col {
            inner.color = col;
            inner.painted = (-1, -1, -1);
            if inner.at.is_some() {
                inner.apply(Instant::now());
            }
        }
        Ok(())
    }

    pub fn at(&self) -> Option<Rect> {
        self.inner.borrow().at
    }

    fn start_anim(&self, inner: &mut FrameInner) {
        if inner.animating {
            return;
        }
        inner.animating = true;
        let weak = Rc::downgrade(&self.inner);
        inner.gfx.add_anim(Box::new(move |t| {
            let Some(rc) = weak.upgrade() else { return None };
            let mut inner = rc.borrow_mut();
            inner.apply(t);
            if inner.values.iter().all(|v| v.settled(t)) {
                inner.animating = false;
                None
            } else {
                Some(t + FRAME)
            }
        }));
    }

    /// Glides when it is already showing, otherwise appears in place.
    pub fn go(&self, r: Rect, radius: f32, on: Option<Spring>, time: Duration) -> Result<()> {
        let was_none = {
            let mut inner = self.inner.borrow_mut();
            let was = inner.at.replace(r);
            if was == Some(r) {
                return Ok(());
            }
            if (inner.radius - radius).abs() > 0.25 {
                inner.radius = radius;
                inner.painted = (-1, -1, -1);
            }
            let moving = inner.move_to(r, on.filter(|_| was.is_some()), Instant::now());
            if moving {
                self.start_anim(&mut inner);
            }
            was.is_none()
        };
        if was_none {
            fade(&self.visual, None, 1.0, time, Duration::ZERO)?;
        }
        Ok(())
    }

    /// Draw in by `by` under a finger, and out again with 0.
    pub fn squeeze(&self, by: f32, on: Option<Spring>) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        if let (Some(r), Some(s)) = (inner.at, on) {
            if inner.move_to(r.inset(by, by), Some(s), Instant::now()) {
                self.start_anim(&mut inner);
            }
        }
        Ok(())
    }

    pub fn hide(&self, time: Duration) -> Result<()> {
        if self.inner.borrow_mut().at.take().is_some() {
            fade(&self.visual, None, 0.0, time, Duration::ZERO)?;
        }
        Ok(())
    }
}

struct WaveInner {
    gfx: Rc<Gfx>,
    layer: Layer,
    size: (f32, f32),
    color: Color,
    cur: [f32; 5],
    from: [f32; 5],
    to: [f32; 5],
    start: Instant,
    dur: Duration,
    animating: bool,
}

impl WaveInner {
    fn paint_bars(&self) {
        let (rw, rh) = self.size;
        let step = rw / 5.0;
        let bw = (step * 0.62).round().max(2.0);
        let col = self.color;
        let levels = self.cur;
        let _ = self.layer.paint(rw, rh, 1.0, |p| {
            for (i, lvl) in levels.iter().enumerate() {
                let tall = bw + (rh - bw) * lvl.clamp(0.0, 1.0);
                let x = (i as f32 * step + (step - bw) / 2.0).round();
                let y = (rh - tall) / 2.0;
                p.fill(rect(x, y, bw, tall), bw / 2.0, col);
            }
        });
    }
}

/// Bars that dance to the music.
pub struct Wave {
    pub visual: Visual,
    inner: Rc<RefCell<WaveInner>>,
}

impl Wave {
    pub fn new(gfx: &Rc<Gfx>, r: Rect, col: Color) -> Result<Wave> {
        let layer = gfx.layer()?;
        let visual = layer.visual.clone();
        visual.set_offset(r.x, r.y);
        let now = Instant::now();
        let inner = Rc::new(RefCell::new(WaveInner {
            gfx: gfx.clone(),
            layer,
            size: (r.w, r.h),
            color: col,
            cur: [0.0; 5],
            from: [0.0; 5],
            to: [0.0; 5],
            start: now,
            dur: Duration::ZERO,
            animating: false,
        }));
        inner.borrow().paint_bars();
        Ok(Wave { visual, inner })
    }

    pub fn color(&self, _gfx: &Rc<Gfx>, col: Color) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.color = col;
        inner.paint_bars();
        Ok(())
    }

    /// Loudness of each bar, 0–1; it is reached in `time`.
    pub fn set(&self, levels: &[f32; 5], time: Duration) -> Result<()> {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        let to = levels.map(|v| v.clamp(0.0, 1.0));
        if time.is_zero() {
            inner.cur = to;
            inner.from = to;
            inner.to = to;
            inner.dur = Duration::ZERO;
            inner.paint_bars();
            return Ok(());
        }
        inner.from = inner.cur;
        inner.to = to;
        inner.start = now;
        inner.dur = time;
        if !inner.animating {
            inner.animating = true;
            let weak = Rc::downgrade(&self.inner);
            inner.gfx.add_anim(Box::new(move |t| {
                let Some(rc) = weak.upgrade() else { return None };
                let mut inner = rc.borrow_mut();
                let dur = inner.dur.as_secs_f32();
                let frac = if dur <= 0.0 { 1.0 } else { (t.saturating_duration_since(inner.start).as_secs_f32() / dur).clamp(0.0, 1.0) };
                for i in 0..5 {
                    inner.cur[i] = inner.from[i] + (inner.to[i] - inner.from[i]) * frac;
                }
                inner.paint_bars();
                if frac >= 1.0 {
                    inner.animating = false;
                    None
                } else {
                    Some(t + FRAME)
                }
            }));
        }
        Ok(())
    }
}

/// A line of text too long for its place, passing by horizontally.
pub struct Marquee {
    pub visual: Visual,
    _text: Layer,
}

impl Marquee {
    pub fn new(gfx: &Rc<Gfx>, r: Rect, scale: f32, text: &str, style: TextStyle) -> Result<Marquee> {
        const SOFT: f32 = 8.0;
        let r = rect(r.x - SOFT * scale, r.y, r.w + SOFT * scale, r.h);
        let one = gfx.shared.measure(text, style.size, style.weight, None).0.ceil() + 36.0;
        let (w, h) = (r.w / scale, r.h / scale);
        let line = gfx.layer()?;
        line.paint(one + w, h, scale, |p| {
            p.text(text, rect(SOFT, 0.0, one, h), style);
            p.text(text, rect(SOFT + one, 0.0, one, h), style);
        })?;
        let visual = gfx.visual()?;
        visual.set_offset(r.x, r.y);
        visual.set_size(r.w, r.h);
        visual.set_clip_rect(rect(0.0, 0.0, r.w, r.h))?;
        visual.insert_top(&line.visual)?;

        let (rest, go_t) = (3.0f32, one / 32.0);
        let total = rest + go_t;
        line.visual.animate_keys(
            Prop::OffsetX,
            Some(0.0),
            &[(0.0, 0.0, Ease::Linear), (rest / total, 0.0, Ease::Linear), (1.0, -(one * scale).round(), Ease::Linear)],
            Duration::from_secs_f32(total),
            Duration::ZERO,
            true,
        );
        Ok(Marquee { visual, _text: line })
    }
}

/// Soft edge masking requires `CompositionMaskBrush` (unavailable on Windows Server 2016).
pub fn soft_edges(_gfx: &Rc<Gfx>, _strip: &Layer, _scroller: &Visual, _y: f32, _view: f32, _total: f32, _soft: f32) -> Result<()> {
    Ok(())
}

/// The blinking line in a text field.
pub struct Caret {
    pub visual: Visual,
}

impl Caret {
    pub fn new(gfx: &Rc<Gfx>, col: Color) -> Result<Caret> {
        let visual = gfx.solid_visual(col)?;
        Ok(Caret { visual })
    }
    /// Every move starts the blink over, so it is always visible while typing.
    pub fn place(&self, r: Rect) -> Result<()> {
        self.visual.set_offset(r.x.round(), r.y.round());
        self.visual.set_size(r.w.max(1.0).round(), r.h.round());
        self.visual.animate_keys(
            Prop::Opacity,
            Some(1.0),
            &[(0.0, 1.0, Ease::Linear), (0.5, 0.0, Ease::Step), (1.0, 1.0, Ease::Step)],
            Duration::from_millis(1060),
            Duration::ZERO,
            true,
        );
        Ok(())
    }
}

struct LensInner {
    gfx: Rc<Gfx>,
    x: f32,
    k: f32,
    k_from: f32,
    k_to: f32,
    k_start: Instant,
    k_dur: Duration,
    animating: bool,
    targets: Vec<(WeakVisual, f32, f32)>,
}

impl LensInner {
    fn apply(&mut self) {
        let (lx, lk) = (self.x, self.k);
        self.targets.retain(|(weak, reach, max)| {
            let Some(v) = weak.upgrade() else { return false };
            let (ox, _) = v.offset();
            let (sw, _) = v.size();
            let near = (1.0 - (ox + sw / 2.0 - lx).abs() / *reach).max(0.0);
            let s = 1.0 + lk * (*max - 1.0) * near * near * (3.0 - 2.0 * near);
            v.set_lens_scale(s);
            true
        });
    }
}

/// How far the pointer reaches: icons near it grow. One per bar.
pub struct Lens {
    inner: Rc<RefCell<LensInner>>,
}

impl Lens {
    pub fn new(gfx: &Rc<Gfx>) -> Result<Lens> {
        Ok(Lens {
            inner: Rc::new(RefCell::new(LensInner {
                gfx: gfx.clone(),
                x: 0.0,
                k: 0.0,
                k_from: 0.0,
                k_to: 0.0,
                k_start: Instant::now(),
                k_dur: Duration::ZERO,
                animating: false,
                targets: Vec::new(),
            })),
        })
    }

    /// Let a visual centred at `x` (in the lens' coordinates) grow up to `max` times.
    pub fn attach(&self, v: &Visual, reach: f32, max: f32) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.targets.retain(|(w, ..)| w.upgrade().is_some());
        inner.targets.push((v.downgrade(), reach, max));
        inner.apply();
        Ok(())
    }

    pub fn follow(&self, x: f32) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.x = x;
        inner.apply();
        Ok(())
    }

    /// 1 while the pointer is over the bar, 0 otherwise.
    pub fn strength(&self, k: f32, time: Duration) -> Result<()> {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        let dur = time.max(Duration::from_millis(1));
        inner.k_from = inner.k;
        inner.k_to = k;
        inner.k_start = now;
        inner.k_dur = dur;
        if time.is_zero() {
            inner.k = k;
            inner.apply();
            return Ok(());
        }
        if !inner.animating {
            inner.animating = true;
            let weak = Rc::downgrade(&self.inner);
            inner.gfx.add_anim(Box::new(move |t| {
                let Some(rc) = weak.upgrade() else { return None };
                let mut inner = rc.borrow_mut();
                let secs = inner.k_dur.as_secs_f32();
                let frac = if secs <= 0.0 { 1.0 } else { (t.saturating_duration_since(inner.k_start).as_secs_f32() / secs).clamp(0.0, 1.0) };
                inner.k = inner.k_from + (inner.k_to - inner.k_from) * frac;
                inner.apply();
                if frac >= 1.0 {
                    inner.animating = false;
                    None
                } else {
                    Some(t + FRAME)
                }
            }));
        }
        Ok(())
    }
}
