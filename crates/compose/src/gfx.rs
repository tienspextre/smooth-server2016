//! Devices shared by the whole process, and surfaces to paint on.
use crate::painter::{Painter, Shared};
use crate::visual::Visual;
use smooth_shapes::color::Color;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use windows::core::*;
use windows::Win32::Foundation::{HMODULE, HWND, POINT};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows_numerics::Matrix3x2;

type AnimFn = Box<dyn FnMut(Instant) -> Option<Instant>>;

/// A DirectComposition target bound to a top-level Win32 window.
pub struct Target {
    _target: IDCompositionTarget,
    root: Visual,
}

impl Target {
    pub fn root(&self) -> &Visual {
        &self.root
    }
}

pub struct Gfx {
    pub dcomp: IDCompositionDesktopDevice,
    pub factory: ID2D1Factory1,
    device: RefCell<ID2D1Device>,
    d3d: RefCell<ID3D11Device>,
    surfaces: RefCell<IDCompositionSurfaceFactory>,
    pub shared: Rc<Shared>,
    /// Bumped when the graphics device is replaced; every surface must be painted again.
    generation: Cell<u64>,
    dirty: Cell<bool>,
    anims: RefCell<Vec<AnimFn>>,
}

/// Painting happens on the processor: a page is a few milliseconds of work, once, and every
/// movement after that belongs to the system compositor. A device on the graphics card paints no
/// faster and costs some 80 MB of driver memory, a dozen threads, and on laptops an awake card.
fn d3d_device() -> Result<ID3D11Device> {
    unsafe {
        let mut dev = None;
        let mut last = Error::empty();
        for kind in [D3D_DRIVER_TYPE_WARP, D3D_DRIVER_TYPE_HARDWARE] {
            match D3D11CreateDevice(None, kind, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut dev), None, None) {
                Ok(()) => break,
                Err(e) => last = e,
            }
        }
        dev.ok_or(last)
    }
}

impl Gfx {
    pub fn new() -> Result<Rc<Gfx>> {
        unsafe {
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let d3d = d3d_device()?;
            let device = factory.CreateDevice(&d3d.cast::<IDXGIDevice>()?)?;
            let dev_unk: IUnknown = device.cast()?;
            let dcomp: IDCompositionDesktopDevice = DCompositionCreateDevice2(&dev_unk)?;
            let surfaces = dcomp.CreateSurfaceFactory(&dev_unk)?;
            Ok(Rc::new(Gfx {
                dcomp,
                shared: Rc::new(Shared::new(&factory)?),
                factory,
                device: RefCell::new(device),
                d3d: RefCell::new(d3d),
                surfaces: RefCell::new(surfaces),
                generation: Cell::new(1),
                dirty: Cell::new(false),
                anims: RefCell::new(Vec::new()),
            }))
        }
    }
    /// Only what is needed to measure text.
    pub fn fonts() -> Result<Shared> {
        unsafe { Shared::new(&D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?) }
    }
    pub fn generation(&self) -> u64 {
        self.generation.get()
    }
    /// Call when the display changes or painting fails. Returns true when everything must be repainted.
    pub fn recover(&self) -> bool {
        unsafe {
            let d3d_ok = self.d3d.borrow().GetDeviceRemovedReason().is_ok();
            let dcomp_ok = self.dcomp.cast::<IDCompositionDevice>().is_ok_and(|d| d.CheckDeviceState().is_ok_and(|ok| ok.as_bool()));
            if d3d_ok && dcomp_ok {
                return false;
            }
            let made = (|| -> Result<()> {
                let d3d = d3d_device()?;
                let device = self.factory.CreateDevice(&d3d.cast::<IDXGIDevice>()?)?;
                let dev_unk: IUnknown = device.cast()?;
                let surfaces = self.dcomp.CreateSurfaceFactory(&dev_unk)?;
                *self.d3d.borrow_mut() = d3d;
                *self.device.borrow_mut() = device;
                *self.surfaces.borrow_mut() = surfaces;
                Ok(())
            })();
            if made.is_ok() {
                self.generation.set(self.generation.get() + 1);
                self.mark_dirty();
            }
            made.is_ok()
        }
    }
    /// Give back memory kept for speed; called when nothing is open.
    pub fn trim(&self) {
        unsafe {
            self.device.borrow().ClearResources(0);
            if let Ok(d) = self.d3d.borrow().cast::<IDXGIDevice3>() {
                d.Trim();
            }
        }
    }
    pub fn visual(self: &Rc<Self>) -> Result<Visual> {
        Visual::new(self)
    }
    pub fn target(self: &Rc<Self>, hwnd: isize) -> Result<Target> {
        unsafe {
            let target = self.dcomp.CreateTargetForHwnd(HWND(hwnd as _), false)?;
            let root = self.visual()?;
            target.SetRoot(&root.raw())?;
            self.mark_dirty();
            Ok(Target { _target: target, root })
        }
    }
    pub fn layer(self: &Rc<Self>) -> Result<Layer> {
        Ok(Layer { visual: self.visual()?, gfx: self.clone(), surface: RefCell::new(None), size: Cell::new((0, 0)), painted: Cell::new(0) })
    }
    /// Create a tiny solid-colour surface suitable for stretching to any rectangle.
    pub fn solid_surface(&self, col: Color) -> Result<IDCompositionSurface> {
        unsafe {
            let surf = self.surfaces.borrow().CreateSurface(16, 16, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
            let mut at = POINT::default();
            let dc: ID2D1DeviceContext = surf.BeginDraw(None, &mut at)?;
            dc.SetDpi(96.0, 96.0);
            dc.SetTransform(&Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: at.x as f32, M32: at.y as f32 });
            dc.Clear(None);
            let brush = dc.CreateSolidColorBrush(&D2D1_COLOR_F { r: col.r, g: col.g, b: col.b, a: col.a }, None)?;
            dc.FillRectangle(&D2D_RECT_F { left: 0.0, top: 0.0, right: 16.0, bottom: 16.0 }, &brush);
            drop(dc);
            surf.EndDraw()?;
            self.mark_dirty();
            Ok(surf)
        }
    }
    pub fn solid_visual(self: &Rc<Self>, col: Color) -> Result<Visual> {
        let v = self.visual()?;
        let surf = self.solid_surface(col)?;
        v.set_content(&surf, 16.0, 16.0)?;
        v.set_stretch(true);
        Ok(v)
    }
    pub fn mark_dirty(&self) {
        self.dirty.set(true);
    }
    pub(crate) fn add_anim(&self, f: AnimFn) {
        self.anims.borrow_mut().push(f);
    }
    pub fn commit(&self) {
        if self.dirty.replace(false) {
            unsafe {
                let _ = self.dcomp.Commit();
            }
        }
    }
    /// Step all active CPU-driven animations, commit visual changes, and return the next wake time.
    pub fn tick(&self, now: Instant) -> Option<Instant> {
        let mut list = std::mem::take(&mut *self.anims.borrow_mut());
        let mut next: Option<Instant> = None;
        let mut kept = Vec::with_capacity(list.len());
        for mut f in list.drain(..) {
            if let Some(t) = f(now) {
                next = Some(next.map_or(t, |n| n.min(t)));
                kept.push(f);
            }
        }
        let mut cur = self.anims.borrow_mut();
        if !cur.is_empty() {
            next = Some(next.map_or(now, |n| n.min(now)));
        }
        kept.append(&mut *cur);
        *cur = kept;
        drop(cur);
        self.commit();
        next
    }
    /// Paint into memory instead of on screen. Pixels are premultiplied BGRA.
    pub fn offscreen(&self, w: u32, h: u32, scale: f32, draw: impl FnOnce(&mut Painter)) -> Result<Vec<u8>> {
        unsafe {
            let dc = self.device.borrow().CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let format = D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED };
            let mut props = D2D1_BITMAP_PROPERTIES1 { pixelFormat: format, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET, ..Default::default() };
            let size = D2D_SIZE_U { width: w, height: h };
            let target = dc.CreateBitmap(size, None, 0, &props)?;
            props.bitmapOptions = D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW;
            let read = dc.CreateBitmap(size, None, 0, &props)?;
            dc.SetTarget(&target);
            dc.BeginDraw();
            dc.Clear(None);
            let base = Matrix3x2 { M11: scale, M12: 0.0, M21: 0.0, M22: scale, M31: 0.0, M32: 0.0 };
            draw(&mut Painter::new(&dc, self, base, scale, (w as f32 / scale, h as f32 / scale)));
            dc.EndDraw(None, None)?;
            read.CopyFromBitmap(None, &target, None)?;
            let m = read.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h as usize {
                out.extend_from_slice(std::slice::from_raw_parts(m.bits.add(y * m.pitch as usize), w as usize * 4));
            }
            read.Unmap()?;
            Ok(out)
        }
    }
}

/// A piece of painted content: one visual, one surface.
pub struct Layer {
    pub visual: Visual,
    gfx: Rc<Gfx>,
    surface: RefCell<Option<IDCompositionSurface>>,
    size: Cell<(i32, i32)>,
    painted: Cell<u64>,
}

impl Layer {
    /// Paint `w`×`h` DIPs at `scale`. The surface is reused while the size and device generation stay the same.
    pub fn paint(&self, w: f32, h: f32, scale: f32, draw: impl FnOnce(&mut Painter)) -> Result<()> {
        let px = ((w * scale).ceil().max(1.0) as i32, (h * scale).ceil().max(1.0) as i32);
        unsafe {
            let mut slot = self.surface.borrow_mut();
            let recreate = slot.is_none() || self.size.get() != px || self.painted.get() != self.gfx.generation();
            if recreate {
                let s = self.gfx.surfaces.borrow().CreateSurface(px.0 as u32, px.1 as u32, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_ALPHA_MODE_PREMULTIPLIED)?;
                self.visual.set_content(&s, px.0 as f32, px.1 as f32)?;
                *slot = Some(s);
                self.size.set(px);
            }
            let s = slot.as_ref().unwrap();
            self.visual.set_size(px.0 as f32, px.1 as f32);
            let mut at = POINT::default();
            let dc: ID2D1DeviceContext = s.BeginDraw(None, &mut at)?;
            dc.SetDpi(96.0, 96.0);
            let base = Matrix3x2 { M11: scale, M12: 0.0, M21: 0.0, M22: scale, M31: at.x as f32, M32: at.y as f32 };
            dc.SetTransform(&base);
            dc.Clear(None);
            draw(&mut Painter::new(&dc, &self.gfx, base, scale, (w, h)));
            drop(dc);
            s.EndDraw()?;
            self.painted.set(self.gfx.generation());
            self.gfx.mark_dirty();
            Ok(())
        }
    }
    /// Pixels that scale with the visual, for things that get magnified.
    pub fn stretch(&self) -> Result<()> {
        self.visual.set_stretch(true);
        Ok(())
    }
    /// The device was replaced since this was painted.
    pub fn stale(&self) -> bool {
        self.painted.get() != self.gfx.generation()
    }
    pub fn surface(&self) -> Option<(IDCompositionSurface, f32, f32)> {
        let s = self.surface.borrow().clone()?;
        let (w, h) = self.size.get();
        Some((s, w as f32, h as f32))
    }
}
