//! What the page's thread hands over to be drawn: quads, and between them the drawings that are kept or move.
use crate::glass::Glass;
use crate::pictures::Blur;
use crate::ramps::WIDTH;
use crate::shapes::Rounded;
use crate::tint::Tint;
use anyrender::{Motion, Sides};
use kurbo::{Rect, Vec2};
use std::sync::Arc;

// Matched by shaders/quad.frag.
pub const FILL: f32 = 0.0;
pub const MASK: f32 = 1.0;
pub const PICTURE: f32 = 2.0;
pub const SHADOW: f32 = 3.0;
pub const RADIAL: f32 = 4.0;
pub const GLASS: f32 = 5.0;

/// The half size that stands for no clip at all.
pub const UNCLIPPED: f32 = 1e6;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Vertex {
    pub pos: [f32; 2],
    pub uv: [f32; 2],
    pub color: [u8; 4],
    pub kind: f32,
    /// A shadow's standard deviation, and 1 for one cast inside, 0 outside, -1 for both. A radial gradient's
    /// row in the ramps. For a picture the second is 1 for only its outline, or less than 0 for how much of it
    /// is covered by others that are masked as one with it.
    pub blur: [f32; 2],
    /// Boxes are their centre and half their size.
    pub shape: [f32; 4],
    pub radii: [f32; 4],
    /// The rounded box it is clipped to, or that casts the shadow.
    pub clip: [f32; 4],
    pub clip_radii: [f32; 4],
}

impl Vertex {
    pub fn is_sampled(&self) -> bool {
        match self.kind {
            PICTURE => self.blur[1] <= 0.0,
            FILL => self.uv[1] != 0.0,
            kind => kind == RADIAL,
        }
    }
}

/// `x * a + y * b + c` picks the texel in the ramp's row. Row 0 is no mask.
#[derive(Clone, Copy, PartialEq, Default)]
pub struct MaskGradient {
    pub a: f32,
    pub b: f32,
    pub c: f32,
    pub row: u16,
    /// Where along the ramp it is last wholly clear and first wholly opaque, if it is one or the other past them.
    pub fade: Option<[f32; 2]>,
}

impl MaskGradient {
    /// Of `area`, the strip where it fades, if it fades along an axis, and the part where it lets all through.
    pub fn split(&self, area: Rect) -> Option<(Rect, Rect)> {
        let [clear, opaque] = self.fade?;
        let (along_x, slope) = match (self.a, self.b) {
            (a, 0.0) if a != 0.0 => (true, a),
            (0.0, b) if b != 0.0 => (false, b),
            _ => return None,
        };
        // Linear filtering blends each texel of the ramp with its neighbours.
        let margin = 2.0 / WIDTH as f32 * (opaque - clear).signum();
        let at = |t: f32| ((t - self.c) / slope) as f64;
        let (clear, opaque) = (at(clear - margin), at(opaque + margin));
        let (from, to) = (clear.min(opaque).floor(), clear.max(opaque).ceil());
        let span = |from: f64, to: f64| {
            if along_x {
                Rect::new(from.max(area.x0), area.y0, to.min(area.x1), area.y1)
            } else {
                Rect::new(area.x0, from.max(area.y0), area.x1, to.min(area.y1))
            }
        };
        let shown = if opaque > clear {
            span(to, f64::INFINITY)
        } else {
            span(f64::NEG_INFINITY, from)
        };
        Some((span(from, to), shown))
    }
}

#[derive(Clone, Copy, PartialEq, Default)]
pub struct Masks([MaskGradient; Self::MOST]);

impl Masks {
    pub const MOST: usize = 3;

    /// Those past the most are left out.
    pub fn add(&mut self, mask: MaskGradient) {
        if let Some(slot) = self.0.iter_mut().find(|m| m.row == 0) {
            *slot = mask;
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &MaskGradient> {
        self.0.iter().filter(|m| m.row > 0)
    }

    pub fn len(&self) -> usize {
        self.iter().count()
    }

    pub fn map(&self, f: impl Fn(&MaskGradient) -> MaskGradient) -> Self {
        Self(self.0.map(|m| if m.row > 0 { f(&m) } else { m }))
    }

    pub fn without(&self, mask: &MaskGradient) -> Self {
        let mut left = Self::default();
        for kept in self.iter().filter(|m| *m != mask) {
            left.add(*kept);
        }
        left
    }

    /// For the shader, with each row beside its gradient.
    pub fn values(&self) -> [[f32; 4]; Self::MOST] {
        self.0.map(|m| [m.a, m.b, m.c, m.row as f32])
    }
}

/// A picture right beneath another that is drawn along with it.
#[derive(Clone, Copy, PartialEq)]
pub struct Under {
    pub picture: u64,
    /// What takes a place in the upper picture to the one beneath it: a scale, and what is added then.
    pub from_upper: [f32; 4],
}

#[derive(Clone, Copy, Default)]
pub struct Quad {
    pub picture: Option<u64>,
    pub masks: Masks,
    /// Its place among the glasses. The picture is then how it bends what is behind it.
    pub glass: Option<u16>,
    /// Its place among the cuts.
    pub cut: Option<u16>,
    /// For what a texture gives it. Other colours are tinted already.
    pub tint: Option<Tint>,
    pub under: Option<Under>,
}

#[derive(Clone)]
pub struct PictureUse {
    pub data: peniko::Blob<u8>,
    pub width: u32,
    pub height: u32,
    /// The whole picture's size on screen where it is drawn largest.
    pub drawn: (u32, u32),
    pub blur: Blur,
}

pub type Rounds = [Option<Rounded>; 2];

#[derive(Clone, Copy)]
pub struct Clip {
    pub rect: Rect,
    /// The rounded boxes around it, the one that cuts the most off it first.
    pub rounds: Rounds,
    pub alpha: f32,
    pub tint: Tint,
}

impl Clip {
    pub fn new(rect: Rect) -> Self {
        Self {
            rect,
            rounds: [None; 2],
            alpha: 1.0,
            tint: Tint::NONE,
        }
    }
}

/// A mask that is more than gradients across all of what it masks, so that it is drawn to a texture.
pub struct Cut {
    /// In whole pixels.
    pub area: Rect,
    pub quads: Vec<Quad>,
    pub vertices: Vec<Vertex>,
}

#[derive(Default)]
pub struct Drawing {
    pub quads: Vec<Quad>,
    /// Four for each quad.
    pub vertices: Vec<Vertex>,
    pub inner: Vec<Inner>,
    pub glasses: Vec<Glass>,
    pub cuts: Vec<Cut>,
    pub pictures: Vec<(u64, PictureUse)>,
}

/// A drawing in another, which cuts and masks it where it is shown.
pub struct Inner {
    pub drawing: Arc<Drawing>,
    /// How many of the outer one's quads are beneath it.
    pub above: usize,
    pub place: Place,
    /// Whether it fades as one picture, and not each quad by itself.
    pub is_flat: bool,
    pub clip: Clip,
    pub masks: Masks,
    pub cut: Option<u16>,
}

pub enum Place {
    /// How far from where it was drawn, in whole pixels so that its text stays as sharp.
    Moved(Vec2),
    Moving(Motion),
    /// Moved as far as the scroller is scrolled from `at`, or if it is pinned to where it shows, the other way and
    /// against what boxes it is in stick by, which had stuck as far as `around` then.
    Scrolled {
        scroller: u64,
        at: Vec2,
        is_pinned: bool,
        around: Vec2,
    },
    /// Moved to stay in view as the scroller is scrolled from `at`, in boxes that had stuck as far as `around` then.
    Stuck {
        scroller: u64,
        at: Vec2,
        sides: [Sides; 2],
        around: Vec2,
    },
}

/// How far a sticky box is moved once its scroller has scrolled by `by` more.
pub fn shift_of([across, down]: &[Sides; 2], by: Vec2) -> Vec2 {
    Vec2::new(across.shift(by.x), down.shift(by.y))
}

impl Drawing {
    pub fn is_empty(&self) -> bool {
        self.quads.is_empty() && self.inner.is_empty()
    }

    pub fn use_picture(&mut self, id: u64, make: impl FnOnce() -> PictureUse) -> &mut PictureUse {
        let at = self.pictures.iter().position(|p| p.0 == id);
        let at = at.unwrap_or_else(|| {
            self.pictures.push((id, make()));
            self.pictures.len() - 1
        });
        &mut self.pictures[at].1
    }

    /// Gives `f` every picture in it and in the drawings inside it.
    pub fn each_picture(&self, f: &mut impl FnMut(u64, &PictureUse)) {
        for (id, picture) in &self.pictures {
            f(*id, picture);
        }
        for inner in &self.inner {
            inner.drawing.each_picture(f);
        }
    }
}
