//! Draws AnyRender scenes with OpenGL ES 2 or 3, as batches of textured quads. Only masks and what a glass
//! shows are drawn offscreen. A [`Recorder`] and the [`Painter`] it records for can be on different threads.
#![cfg_attr(
    all(feature = "subtitles", target_arch = "arm", target_feature = "neon"),
    feature(stdarch_arm_neon_intrinsics)
)]
mod atlas;
mod clips;
#[cfg(target_vendor = "apple")]
mod coretext;
mod drawing;
mod frame;
mod gl;
mod glass;
mod layered;
mod offscreen;
mod painted;
mod painter;
mod pictures;
mod programs;
mod ramps;
mod recorder;
mod scene;
mod shapes;
mod stand_ins;
#[cfg(feature = "subtitles")]
mod subtitles;
mod tint;

pub use drawing::{Scroll, Scrolls};
pub use painter::{Fetched, FrameStats, Hole, Painter};
pub use pictures::{Blur, Pictures, Pixels};
pub use recorder::{Recorder, Recording};
pub use scene::Scene;
