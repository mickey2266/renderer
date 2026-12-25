//! What the page's thread hands over to be drawn: quads, and between them the drawings that are kept or move.
use crate::glass::Glass;
use crate::pictures::Blur;
use crate::ramps::WIDTH;
use crate::shapes::Rounded;
use crate::tint::Tint;
use anyrender::{Along, Motion, Scrolled};
use kurbo::{Point, Rect, Vec2};
use std::collections::HashMap;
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
    /// Whether it is in view as it is painted, and not just painted ahead for when that has scrolled on.
    pub is_in_view: bool,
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

pub fn bounds(corners: &[Vertex]) -> Rect {
    let at = |v: &Vertex| Point::new(v.pos[0] as f64, v.pos[1] as f64);
    let across = Rect::from_points(at(&corners[0]), at(&corners[3]));
    across.union_pt(at(&corners[1])).union_pt(at(&corners[2]))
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
    /// What it covers, or nothing where that depends on what moves in it.
    pub bounds: Option<Rect>,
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
    /// Along with a scroller, by its id.
    Scrolled(u64, Scrolled),
}

/// Where the scrollers of a recording are, by their ids.
pub type Scrolls = HashMap<u64, Scroll>;

/// In pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Scroll {
    /// Where it was as the recording was painted.
    pub painted: Vec2,
    /// Whole pixels from there.
    pub shown: Vec2,
}

fn along(at: Vec2, is_down: bool) -> f64 {
    if is_down { at.y } else { at.x }
}

/// How far what goes along with a scroller is from where it was painted.
pub fn moved_by(scrolls: &Scrolls, scroller: u64, how: &Scrolled) -> Vec2 {
    let Some(scroll) = scrolls.get(&scroller) else {
        return Vec2::ZERO;
    };
    let on = scroll.shown - scroll.painted;
    match how {
        Scrolled::With => -on,
        Scrolled::Against => on,
        Scrolled::Stuck { is_down, sides } => {
            let by = sides.shift(along(on, *is_down)) - sides.shift(0.0);
            if *is_down {
                Vec2::new(0.0, by)
            } else {
                Vec2::new(by, 0.0)
            }
        }
    }
}

/// Where the scroller is that stands for a motion's time.
pub fn place_of(scrolls: &Scrolls, along_: &Along) -> Option<f64> {
    let scroll = scrolls.get(&along_.scroller)?;
    Some(along(scroll.shown, along_.is_down))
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

    /// Gives `f` the pictures that show in `view` as it is painted, and those that may once something has moved.
    pub fn each_in_view(&self, view: Rect, f: &mut impl FnMut(u64)) {
        let own = self.quads.iter().zip(self.vertices.as_chunks::<4>().0);
        let cuts = self.cuts.iter();
        let cuts = cuts.flat_map(|cut| cut.quads.iter().zip(cut.vertices.as_chunks::<4>().0));
        for (quad, corners) in own.chain(cuts) {
            if let Some(id) = quad.picture
                && !bounds(corners).intersect(view).is_zero_area()
            {
                f(id);
            }
        }
        for inner in &self.inner {
            match inner.place {
                Place::Moved(by) => {
                    let view = view.intersect(inner.clip.rect) - by;
                    inner.drawing.each_in_view(view, f);
                }
                Place::Scrolled(..) => {
                    let view = view.intersect(inner.clip.rect);
                    inner.drawing.each_in_view(view, f);
                }
                Place::Moving(_) => inner.drawing.each_picture(&mut |id, _| f(id)),
            }
        }
    }

    /// Notes what it covers, once it is painted.
    pub fn measure(&mut self) {
        let own = self
            .vertices
            .as_chunks::<4>()
            .0
            .iter()
            .map(|q| Some(bounds(q)));
        let inner = self.inner.iter().map(|inner| match inner.place {
            Place::Moved(by) => inner
                .drawing
                .bounds
                .map(|b| (b + by).intersect(inner.clip.rect)),
            _ => None,
        });
        self.bounds = own.chain(inner).reduce(|a, b| Some(a?.union(b?))).flatten();
    }
}
