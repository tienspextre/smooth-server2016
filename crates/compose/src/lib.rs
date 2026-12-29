//! The drawing side of the shell. Visuals live in Win32 DirectComposition and are painted
//! with Direct2D only when their content changes.
pub mod gfx;
pub mod glass;
pub mod painter;
pub mod parts;
pub mod play;
pub mod thumbs;
pub mod visual;

pub use gfx::{Gfx, Layer, Target};
pub use glass::{Backdrop, Glass, GlassStyle, Shape};
pub use painter::{Align, Bitmap, Painter, TextStyle};
pub use thumbs::Thumbs;
pub use visual::{Ease, Prop, Visual};
