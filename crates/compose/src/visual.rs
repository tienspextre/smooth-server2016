//! A DirectComposition visual wrapper with CPU-driven spring and keyframe animations.
use crate::gfx::Gfx;
use smooth_motion::Spring;
use smooth_shapes::Rect;
use std::cell::RefCell;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};
use windows::core::{IUnknown, Interface, Result};
use windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F;
use windows::Win32::Graphics::DirectComposition::{
    IDCompositionEffect, IDCompositionEffectGroup, IDCompositionRectangleClip, IDCompositionSurface, IDCompositionVisual, IDCompositionVisual2,
    DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR, DCOMPOSITION_BORDER_MODE_HARD,
};
use windows_numerics::Matrix3x2;

/// Target animation tick interval (~60 Hz).
pub const FRAME: Duration = Duration::from_millis(16);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Prop {
    OffsetX = 0,
    OffsetY = 1,
    ScaleX = 2,
    ScaleY = 3,
    Rotation = 4,
    Opacity = 5,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ease {
    Linear,
    Step,
    Cubic(f32, f32, f32, f32),
}

/// Evaluate a CSS-style cubic-bezier(x1, y1, x2, y2) timing curve at normalised time `t`.
pub fn cubic_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    if t <= 0.0 || t >= 1.0 {
        return t;
    }
    let sample_x = |u: f32| ((1.0 - 3.0 * x2 + 3.0 * x1) * u + (3.0 * x2 - 6.0 * x1)) * u * u + 3.0 * x1 * u;
    let sample_dx = |u: f32| (3.0 * (1.0 - 3.0 * x2 + 3.0 * x1) * u + 2.0 * (3.0 * x2 - 6.0 * x1)) * u + 3.0 * x1;
    let sample_y = |u: f32| ((1.0 - 3.0 * y2 + 3.0 * y1) * u + (3.0 * y2 - 6.0 * y1)) * u * u + 3.0 * y1 * u;

    let mut u = t;
    for _ in 0..8 {
        let err = sample_x(u) - t;
        if err.abs() < 1e-5 {
            return sample_y(u);
        }
        let d = sample_dx(u);
        if d.abs() < 1e-6 {
            break;
        }
        u = (u - err / d).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    u = t;
    for _ in 0..16 {
        let x = sample_x(u);
        if (x - t).abs() < 1e-5 {
            break;
        }
        if x < t {
            lo = u;
        } else {
            hi = u;
        }
        u = 0.5 * (lo + hi);
    }
    sample_y(u)
}

#[derive(Clone, Debug)]
enum Track {
    Spring { start: Instant, hold: Option<f32>, from: f32, v0: f32, target: f32, spring: Spring, started: bool },
    Keyframes { start: Instant, hold: Option<f32>, duration: Duration, repeat: bool, keys: Vec<(f32, f32, Ease)>, started: bool },
}

impl Track {
    fn velocity(&self, now: Instant) -> f32 {
        match self {
            Track::Spring { start, from, v0, target, spring, started: true, .. } if now >= *start => {
                let t = now.saturating_duration_since(*start).as_secs_f32();
                if t > spring.settle(0.0005) {
                    0.0
                } else {
                    spring.sample(*from, *v0, *target, t).1
                }
            }
            _ => 0.0,
        }
    }

    fn eval(&mut self, cur: f32, now: Instant) -> (f32, Option<Instant>) {
        match self {
            Track::Spring { start, hold, from, v0, target, spring, started } => {
                if now < *start {
                    return (hold.unwrap_or(cur), Some(*start));
                }
                if !*started {
                    *started = true;
                    *from = hold.unwrap_or(cur);
                }
                let t = now.saturating_duration_since(*start).as_secs_f32();
                if t > spring.settle(0.0005) {
                    (*target, None)
                } else {
                    (spring.sample(*from, *v0, *target, t).0, Some(now + FRAME))
                }
            }
            Track::Keyframes { start, hold, duration, repeat, keys, started } => {
                if now < *start {
                    return (hold.unwrap_or(cur), Some(*start));
                }
                if !*started {
                    *started = true;
                    let init = hold.unwrap_or(cur);
                    if keys.first().is_none_or(|k| k.0 > 0.0) {
                        keys.insert(0, (0.0, init, Ease::Linear));
                    }
                }
                let last = keys.last().map_or(cur, |k| k.1);
                if duration.is_zero() || keys.len() < 2 {
                    return (last, None);
                }
                let elapsed = now.saturating_duration_since(*start);
                if !*repeat && elapsed >= *duration {
                    return (last, None);
                }
                let dur_secs = duration.as_secs_f64();
                let cycle_secs = if *repeat { elapsed.as_secs_f64() % dur_secs } else { elapsed.as_secs_f64() };
                let frac = (cycle_secs / dur_secs).clamp(0.0, 1.0) as f32;
                let mut seg = 0;
                for (i, k) in keys.iter().enumerate().take(keys.len() - 1) {
                    if frac >= k.0 {
                        seg = i;
                    }
                }
                let (t0, v0, _) = keys[seg];
                let (t1, v1, ease) = keys[seg + 1];
                let val = match ease {
                    Ease::Step => {
                        if frac >= t1 {
                            v1
                        } else {
                            v0
                        }
                    }
                    Ease::Linear => {
                        let span = (t1 - t0).max(1e-6);
                        let p = ((frac - t0) / span).clamp(0.0, 1.0);
                        v0 + (v1 - v0) * p
                    }
                    Ease::Cubic(x1, y1, x2, y2) => {
                        let span = (t1 - t0).max(1e-6);
                        let p = cubic_bezier(x1, y1, x2, y2, (frac - t0) / span);
                        v0 + (v1 - v0) * p
                    }
                };
                let all_step = keys.iter().skip(1).all(|k| k.2 == Ease::Step);
                let next = if all_step {
                    let rem_frac = (t1 - frac).max(0.001) as f64;
                    now + Duration::from_secs_f64(rem_frac * dur_secs)
                } else {
                    now + FRAME
                };
                (val, Some(next))
            }
        }
    }
}

#[derive(Clone, Copy)]
struct MatrixParams {
    offset: (f32, f32),
    size: (f32, f32),
    center: (f32, f32),
    scale: (f32, f32),
    lens_scale: f32,
    rotation: f32,
    content_size: (f32, f32),
    stretch: bool,
}

fn compute_matrix(p: MatrixParams) -> Matrix3x2 {
    let sx = p.scale.0 * p.lens_scale;
    let sy = p.scale.1 * p.lens_scale;
    let (s, c) = p.rotation.to_radians().sin_cos();
    let mut m11 = sx * c;
    let mut m12 = sx * s;
    let mut m21 = -sy * s;
    let mut m22 = sy * c;
    let m31 = -p.center.0 * m11 - p.center.1 * m21 + p.center.0 + p.offset.0;
    let m32 = -p.center.0 * m12 - p.center.1 * m22 + p.center.1 + p.offset.1;
    if p.stretch && p.content_size.0 > 0.0 && p.content_size.1 > 0.0 && p.size.0 > 0.0 && p.size.1 > 0.0 {
        let fx = p.size.0 / p.content_size.0;
        let fy = p.size.1 / p.content_size.1;
        m11 *= fx;
        m12 *= fx;
        m21 *= fy;
        m22 *= fy;
    }
    Matrix3x2 { M11: m11, M12: m12, M21: m21, M22: m22, M31: m31, M32: m32 }
}

struct VisualInner {
    gfx: Rc<Gfx>,
    raw: IDCompositionVisual2,
    offset: (f32, f32),
    size: (f32, f32),
    center: (f32, f32),
    scale: (f32, f32),
    lens_scale: f32,
    rotation: f32,
    opacity: f32,
    visible: bool,
    content: Option<IDCompositionSurface>,
    content_size: (f32, f32),
    stretch: bool,
    effect: Option<IDCompositionEffectGroup>,
    clip: Option<IDCompositionRectangleClip>,
    children: Vec<Visual>,
    tracks: [Option<Track>; 6],
    animating: bool,
}

impl VisualInner {
    fn prop(&self, p: Prop) -> f32 {
        match p {
            Prop::OffsetX => self.offset.0,
            Prop::OffsetY => self.offset.1,
            Prop::ScaleX => self.scale.0,
            Prop::ScaleY => self.scale.1,
            Prop::Rotation => self.rotation,
            Prop::Opacity => self.opacity,
        }
    }

    fn set_prop_raw(&mut self, p: Prop, val: f32) -> (bool, bool) {
        match p {
            Prop::OffsetX => {
                self.offset.0 = val;
                (true, false)
            }
            Prop::OffsetY => {
                self.offset.1 = val;
                (true, false)
            }
            Prop::ScaleX => {
                self.scale.0 = val;
                (true, false)
            }
            Prop::ScaleY => {
                self.scale.1 = val;
                (true, false)
            }
            Prop::Rotation => {
                self.rotation = val;
                (true, false)
            }
            Prop::Opacity => {
                self.opacity = val.clamp(0.0, 1.0);
                (false, true)
            }
        }
    }

    fn apply_transform(&self) {
        let has_content = self.content.is_some();
        let m = compute_matrix(MatrixParams {
            offset: self.offset,
            size: self.size,
            center: self.center,
            scale: self.scale,
            lens_scale: self.lens_scale,
            rotation: self.rotation,
            content_size: if has_content { self.content_size } else { (0.0, 0.0) },
            stretch: self.stretch,
        });
        unsafe {
            let _ = self.raw.SetTransform2(&m);
        }
        self.gfx.mark_dirty();
    }

    fn apply_opacity(&mut self) {
        let eff = if self.visible { self.opacity.clamp(0.0, 1.0) } else { 0.0 };
        if eff >= 0.9999 {
            if self.effect.take().is_some() {
                unsafe {
                    let _ = self.raw.SetEffect(None::<&IDCompositionEffect>);
                }
            }
        } else {
            let eg = match self.effect.as_ref() {
                Some(eg) => Some(eg.clone()),
                None => {
                    let made = unsafe { self.gfx.dcomp.CreateEffectGroup() }.ok();
                    if let Some(ref g) = made {
                        if let Ok(eff_if) = g.cast::<IDCompositionEffect>() {
                            unsafe {
                                let _ = self.raw.SetEffect(&eff_if);
                            }
                        }
                        self.effect = Some(g.clone());
                    }
                    made
                }
            };
            if let Some(g) = eg {
                unsafe {
                    let _ = g.SetOpacity2(eff);
                }
            }
        }
        self.gfx.mark_dirty();
    }
}

#[derive(Clone)]
pub struct Visual {
    inner: Rc<RefCell<VisualInner>>,
}

#[derive(Clone)]
pub struct WeakVisual {
    inner: Weak<RefCell<VisualInner>>,
}

impl WeakVisual {
    pub fn upgrade(&self) -> Option<Visual> {
        self.inner.upgrade().map(|inner| Visual { inner })
    }
}

impl Visual {
    pub(crate) fn new(gfx: &Rc<Gfx>) -> Result<Visual> {
        let raw = unsafe { gfx.dcomp.CreateVisual()? };
        Ok(Visual {
            inner: Rc::new(RefCell::new(VisualInner {
                gfx: gfx.clone(),
                raw,
                offset: (0.0, 0.0),
                size: (0.0, 0.0),
                center: (0.0, 0.0),
                scale: (1.0, 1.0),
                lens_scale: 1.0,
                rotation: 0.0,
                opacity: 1.0,
                visible: true,
                content: None,
                content_size: (0.0, 0.0),
                stretch: false,
                effect: None,
                clip: None,
                children: Vec::new(),
                tracks: std::array::from_fn(|_| None),
                animating: false,
            })),
        })
    }

    pub fn downgrade(&self) -> WeakVisual {
        WeakVisual { inner: Rc::downgrade(&self.inner) }
    }

    pub(crate) fn raw(&self) -> IDCompositionVisual2 {
        self.inner.borrow().raw.clone()
    }

    pub fn insert_top(&self, child: &Visual) -> Result<()> {
        let child_raw = child.raw();
        let mut inner = self.inner.borrow_mut();
        if inner.children.iter().any(|c| Rc::ptr_eq(&c.inner, &child.inner)) {
            inner.children.retain(|c| !Rc::ptr_eq(&c.inner, &child.inner));
            unsafe {
                let _ = inner.raw.RemoveVisual(&child_raw);
            }
        }
        // DirectComposition: with NULL referenceVisual, insertAbove=false places the child on top (front-most).
        unsafe { inner.raw.AddVisual(&child_raw, false, None::<&IDCompositionVisual>)? };
        inner.children.push(child.clone());
        inner.gfx.mark_dirty();
        Ok(())
    }

    pub fn insert_bottom(&self, child: &Visual) -> Result<()> {
        let child_raw = child.raw();
        let mut inner = self.inner.borrow_mut();
        if inner.children.iter().any(|c| Rc::ptr_eq(&c.inner, &child.inner)) {
            inner.children.retain(|c| !Rc::ptr_eq(&c.inner, &child.inner));
            unsafe {
                let _ = inner.raw.RemoveVisual(&child_raw);
            }
        }
        // DirectComposition: with NULL referenceVisual, insertAbove=true places the child at the bottom (back-most).
        unsafe { inner.raw.AddVisual(&child_raw, true, None::<&IDCompositionVisual>)? };
        inner.children.push(child.clone());
        inner.gfx.mark_dirty();
        Ok(())
    }

    pub fn insert_above(&self, child: &Visual, sibling: &Visual) -> Result<()> {
        let child_raw = child.raw();
        let sib_raw = sibling.raw();
        let mut inner = self.inner.borrow_mut();
        if inner.children.iter().any(|c| Rc::ptr_eq(&c.inner, &child.inner)) {
            inner.children.retain(|c| !Rc::ptr_eq(&c.inner, &child.inner));
            unsafe {
                let _ = inner.raw.RemoveVisual(&child_raw);
            }
        }
        unsafe { inner.raw.AddVisual(&child_raw, true, &sib_raw)? };
        inner.children.push(child.clone());
        inner.gfx.mark_dirty();
        Ok(())
    }

    pub fn remove(&self, child: &Visual) -> Result<()> {
        let child_raw = child.raw();
        let mut inner = self.inner.borrow_mut();
        inner.children.retain(|c| !Rc::ptr_eq(&c.inner, &child.inner));
        unsafe {
            let _ = inner.raw.RemoveVisual(&child_raw);
        }
        inner.gfx.mark_dirty();
        Ok(())
    }

    pub fn set_content(&self, surf: &IDCompositionSurface, buf_w: f32, buf_h: f32) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        let unk: IUnknown = surf.cast()?;
        unsafe {
            inner.raw.SetContent(&unk)?;
            inner.raw.SetBitmapInterpolationMode(DCOMPOSITION_BITMAP_INTERPOLATION_MODE_LINEAR)?;
            inner.raw.SetBorderMode(DCOMPOSITION_BORDER_MODE_HARD)?;
        }
        inner.content = Some(surf.clone());
        inner.content_size = (buf_w, buf_h);
        inner.apply_transform();
        Ok(())
    }

    pub fn set_stretch(&self, on: bool) {
        let mut inner = self.inner.borrow_mut();
        if inner.stretch != on {
            inner.stretch = on;
            inner.apply_transform();
        }
    }

    pub fn set_offset(&self, x: f32, y: f32) {
        let mut inner = self.inner.borrow_mut();
        inner.tracks[Prop::OffsetX as usize] = None;
        inner.tracks[Prop::OffsetY as usize] = None;
        inner.offset = (x, y);
        inner.apply_transform();
    }

    pub fn offset(&self) -> (f32, f32) {
        self.inner.borrow().offset
    }

    pub fn set_size(&self, w: f32, h: f32) {
        let mut inner = self.inner.borrow_mut();
        inner.size = (w, h);
        if inner.stretch {
            inner.apply_transform();
        }
    }

    pub fn size(&self) -> (f32, f32) {
        self.inner.borrow().size
    }

    pub fn set_center(&self, cx: f32, cy: f32) {
        let mut inner = self.inner.borrow_mut();
        inner.center = (cx, cy);
        inner.apply_transform();
    }

    pub fn set_lens_scale(&self, s: f32) {
        let mut inner = self.inner.borrow_mut();
        if (inner.lens_scale - s).abs() > 1e-4 {
            inner.lens_scale = s;
            inner.apply_transform();
        }
    }

    pub fn set_opacity(&self, o: f32) {
        let mut inner = self.inner.borrow_mut();
        inner.tracks[Prop::Opacity as usize] = None;
        inner.opacity = o.clamp(0.0, 1.0);
        inner.apply_opacity();
    }

    pub fn set_visible(&self, on: bool) {
        let mut inner = self.inner.borrow_mut();
        if inner.visible != on {
            inner.visible = on;
            inner.apply_opacity();
        }
    }

    pub fn visible(&self) -> bool {
        self.inner.borrow().visible
    }

    pub fn set_prop(&self, prop: Prop, val: f32) {
        let mut inner = self.inner.borrow_mut();
        inner.tracks[prop as usize] = None;
        let (t, o) = inner.set_prop_raw(prop, val);
        if t {
            inner.apply_transform();
        }
        if o {
            inner.apply_opacity();
        }
    }

    pub fn set_clip_rect(&self, r: Rect) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.clip = None;
        let d = D2D_RECT_F { left: r.x, top: r.y, right: r.right(), bottom: r.bottom() };
        unsafe { inner.raw.SetClip2(&d)? };
        inner.gfx.mark_dirty();
        Ok(())
    }

    pub fn set_rounded_clip(&self, r: Rect, radius: f32) -> Result<()> {
        let mut inner = self.inner.borrow_mut();
        let clip = match inner.clip.as_ref() {
            Some(c) => c.clone(),
            None => {
                let c = unsafe { inner.gfx.dcomp.CreateRectangleClip()? };
                unsafe { inner.raw.SetClip(&c)? };
                inner.clip = Some(c.clone());
                c
            }
        };
        let q = radius.clamp(0.0, (r.w / 2.0).min(r.h / 2.0).max(0.0));
        unsafe {
            clip.SetLeft2(r.x)?;
            clip.SetTop2(r.y)?;
            clip.SetRight2(r.right())?;
            clip.SetBottom2(r.bottom())?;
            clip.SetTopLeftRadiusX2(q)?;
            clip.SetTopLeftRadiusY2(q)?;
            clip.SetTopRightRadiusX2(q)?;
            clip.SetTopRightRadiusY2(q)?;
            clip.SetBottomLeftRadiusX2(q)?;
            clip.SetBottomLeftRadiusY2(q)?;
            clip.SetBottomRightRadiusX2(q)?;
            clip.SetBottomRightRadiusY2(q)?;
            inner.raw.SetClip(&clip)?;
        }
        inner.gfx.mark_dirty();
        Ok(())
    }

    fn ensure_animating(&self, inner: &mut VisualInner) {
        if inner.animating {
            return;
        }
        inner.animating = true;
        let weak = self.downgrade();
        inner.gfx.add_anim(Box::new(move |now| {
            let v = weak.upgrade()?;
            let mut inner = v.inner.borrow_mut();
            let mut next: Option<Instant> = None;
            let mut dirty_t = false;
            let mut dirty_o = false;
            for i in 0..6 {
                let prop = match i {
                    0 => Prop::OffsetX,
                    1 => Prop::OffsetY,
                    2 => Prop::ScaleX,
                    3 => Prop::ScaleY,
                    4 => Prop::Rotation,
                    _ => Prop::Opacity,
                };
                let cur = inner.prop(prop);
                let Some(mut track) = inner.tracks[i].take() else { continue };
                let (val, wake) = track.eval(cur, now);
                let (t, o) = inner.set_prop_raw(prop, val);
                dirty_t |= t;
                dirty_o |= o;
                if let Some(w) = wake {
                    inner.tracks[i] = Some(track);
                    next = Some(next.map_or(w, |n| n.min(w)));
                }
            }
            if dirty_t {
                inner.apply_transform();
            }
            if dirty_o {
                inner.apply_opacity();
            }
            if next.is_none() {
                inner.animating = false;
            }
            next
        }));
    }

    pub fn animate_spring(&self, prop: Prop, from: Option<f32>, to: f32, v0: Option<f32>, spring: Spring, delay: Duration) {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        let idx = prop as usize;
        let existing_v = inner.tracks[idx].as_ref().map_or(0.0, |tr| tr.velocity(now));
        let cur = inner.prop(prop);
        let init_v = v0.unwrap_or(if from.is_some() { 0.0 } else { existing_v });
        if let Some(f) = from {
            let (t, o) = inner.set_prop_raw(prop, f);
            if t {
                inner.apply_transform();
            }
            if o {
                inner.apply_opacity();
            }
        }
        let start = now + delay;
        let started = delay.is_zero();
        let start_from = from.unwrap_or(cur);
        inner.tracks[idx] = Some(Track::Spring { start, hold: from, from: start_from, v0: init_v, target: to, spring, started });
        self.ensure_animating(&mut inner);
    }

    pub fn animate_keys(&self, prop: Prop, hold: Option<f32>, keys: &[(f32, f32, Ease)], duration: Duration, delay: Duration, repeat: bool) {
        let now = Instant::now();
        let mut inner = self.inner.borrow_mut();
        let idx = prop as usize;
        let cur = inner.prop(prop);
        if let Some(h) = hold {
            let (t, o) = inner.set_prop_raw(prop, h);
            if t {
                inner.apply_transform();
            }
            if o {
                inner.apply_opacity();
            }
        }
        let mut list = keys.to_vec();
        if delay.is_zero() && list.first().is_none_or(|k| k.0 > 0.0) {
            list.insert(0, (0.0, hold.unwrap_or(cur), Ease::Linear));
        }
        inner.tracks[idx] = Some(Track::Keyframes { start: now + delay, hold, duration, repeat, keys: list, started: delay.is_zero() });
        self.ensure_animating(&mut inner);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cubic_bezier_hits_endpoints_and_is_monotonic() {
        assert_eq!(cubic_bezier(0.16, 1.0, 0.3, 1.0, 0.0), 0.0);
        assert_eq!(cubic_bezier(0.16, 1.0, 0.3, 1.0, 1.0), 1.0);
        let mut prev = 0.0;
        for i in 1..=20 {
            let v = cubic_bezier(0.16, 1.0, 0.3, 1.0, i as f32 / 20.0);
            assert!(v >= prev && v <= 1.0001);
            prev = v;
        }
    }

    #[test]
    fn matrix_keeps_center_point_fixed_and_stretches_surface() {
        let m = compute_matrix(MatrixParams {
            offset: (10.0, 20.0),
            size: (100.0, 50.0),
            center: (50.0, 25.0),
            scale: (2.0, 2.0),
            lens_scale: 1.0,
            rotation: 0.0,
            content_size: (0.0, 0.0),
            stretch: false,
        });
        let cx = 50.0 * m.M11 + 25.0 * m.M21 + m.M31;
        let cy = 50.0 * m.M12 + 25.0 * m.M22 + m.M32;
        assert!((cx - 60.0).abs() < 1e-3 && (cy - 45.0).abs() < 1e-3);

        let r = compute_matrix(MatrixParams {
            offset: (0.0, 0.0),
            size: (100.0, 100.0),
            center: (50.0, 50.0),
            scale: (1.0, 1.0),
            lens_scale: 1.0,
            rotation: 90.0,
            content_size: (50.0, 25.0),
            stretch: true,
        });
        // Buffer pixel (50, 0) corresponds to local (100, 0), rotated 90° around (50, 50) -> (100, 100).
        let x = 50.0 * r.M11 + 0.0 * r.M21 + r.M31;
        let y = 50.0 * r.M12 + 0.0 * r.M22 + r.M32;
        assert!((x - 100.0).abs() < 1e-3 && (y - 100.0).abs() < 1e-3);
    }
}
