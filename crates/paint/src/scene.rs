use crate::atlas::{self, Drawn, Entry};
use crate::clips::{centre, fit, placed, tightest};
use crate::drawing::{
    Clip, Cut, Drawing, FILL, GLASS, Inner, MASK, MaskGradient, PICTURE, PictureUse, Place, Quad,
    RADIAL, SHADOW, Vertex, shift_of,
};
use crate::glass::{Glass, Recipe, uncovered};
use crate::painted;
use crate::pictures::{Blur, blurred_id, id_of};
use crate::recorder::Memory;
use crate::shapes::{Rounded, is_closed, is_upright, rounded, rounded_outline, scale_of};
use crate::tint::Tint;
use anyrender::filters::FilterEffect;
use anyrender::{
    AntiAliasing, BoxShadowKind, CURRENT_COLOR, Filter, Glyph, GlyphPixelSnap, MaskMode, Motion,
    NonUniformRoundedRect, NormalizedCoord, Paint, PaintRef, PaintScene, RenderContext, Sides,
    Still, Timeline,
};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape, Stroke, Vec2};
use peniko::color::Srgb;
use peniko::{
    BlendMode, Color, ColorStop, Compose, Extend, Fill, FontData, Gradient, GradientKind,
    ImageBrushRef, StyleRef,
};
use std::collections::HashMap;
use std::sync::Arc;

/// A smaller hole costs more as four quads around it than it saves.
const LEAST_HOLE: f64 = 64.0 * 64.0;

const EVERYWHERE: Rect = Rect::new(-1e7, -1e7, 1e7, 1e7);

#[derive(Clone, Copy, PartialEq)]
enum LayerKind {
    Content,
    Mask,
}

#[derive(Clone, Copy)]
struct Shade {
    offset: [f32; 2],
    sigma: f32,
    color: Color,
}

#[derive(Clone, Copy)]
struct Layer {
    clip: Clip,
    /// What pictures and glyphs in it are blurred by.
    blur: f32,
    shade: Option<Shade>,
    kind: LayerKind,
    /// How many quads, and how many drawings, were painted before it.
    first: (usize, usize),
    /// Its clip's place in `Scene::path_clips`, for a shape other than a box.
    path_clip: Option<usize>,
}

impl Layer {
    fn open(rect: Rect) -> Self {
        Self {
            clip: Clip::new(rect),
            blur: 0.0,
            shade: None,
            kind: LayerKind::Content,
            first: (0, 0),
            path_clip: None,
        }
    }
}

enum Begun {
    Kept {
        id: u64,
        version: u64,
        transform: Affine,
    },
    Moving(Motion),
    Scrolled {
        scroller: u64,
        at: Vec2,
        is_pinned: bool,
        around: Vec2,
    },
    Stuck {
        scroller: u64,
        at: Vec2,
        sides: [Sides; 2],
        around: Vec2,
    },
    Flat,
}

/// What waits while a drawing inside it is painted.
struct Outer {
    drawing: Drawing,
    layers: Vec<Layer>,
    begun: Begun,
    is_turning: bool,
}

/// Paints to a [`Drawing`], in device pixels.
pub struct Scene<'a> {
    memory: &'a mut Memory,
    drawing: Drawing,
    layers: Vec<Layer>,
    /// Nothing for content that asked for a drawing of its own and is painted to the one it is in.
    outer: Vec<Option<Outer>>,
    is_turning: bool,
    /// Layers whose filters or blending were left out.
    skipped_layers: u32,
    path_clips: Vec<(BezPath, Affine, Fill)>,
    current_color: Option<Color>,
    scrolled: HashMap<u64, Vec2>,
}

fn is_current_color(color: Color) -> bool {
    let (a, b) = (color.to_rgba8(), CURRENT_COLOR.to_rgba8());
    (a.r, a.g, a.b) == (b.r, b.g, b.b)
}

fn pack(c: Color, alpha: f32, tint: &Tint) -> [u8; 4] {
    let [r, g, b, a] = c.components;
    let a = a * alpha;
    let color = tint.apply([r * a, g * a, b * a, a]);
    color.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)
}

fn corners(r: &NonUniformRoundedRect, scale: f64) -> [f32; 4] {
    let r = &r.radii;
    [r.top_left, r.top_right, r.bottom_right, r.bottom_left]
        .map(|v| ((v.x + v.y) / 2.0 * scale) as f32)
}

/// Where a linear gradient's ramp falls: `x * a + y * b + c`.
fn line_of(gradient: &Gradient, transform: Affine) -> Option<(f64, f64, f64)> {
    let GradientKind::Linear(line) = &gradient.kind else {
        return None;
    };
    let (from, to) = (transform * line.start, transform * line.end);
    let d = to - from;
    let l = d.hypot2();
    (l > 0.0).then_some((d.x / l, d.y / l, -(from.x * d.x + from.y * d.y) / l))
}

fn fade_of(gradient: &Gradient) -> Option<[f32; 2]> {
    if gradient.extend != Extend::Pad {
        return None;
    }
    let stops = &gradient.stops;
    let alpha = |stop: &ColorStop| stop.color.components[3];
    let leading = |value: f32| stops.iter().take_while(|s| alpha(s) == value).last();
    let trailing = |value: f32| stops.iter().rev().take_while(|s| alpha(s) == value).last();
    let (clear, opaque) = match (alpha(stops.first()?), alpha(stops.last()?)) {
        (0.0, 1.0) => (leading(0.0)?, trailing(1.0)?),
        (1.0, 0.0) => (trailing(0.0)?, leading(1.0)?),
        _ => return None,
    };
    Some([clear.offset, opaque.offset])
}

fn middle_color(gradient: &Gradient) -> Color {
    let stop = &gradient.stops[gradient.stops.len() / 2];
    stop.color.to_alpha_color::<Srgb>()
}

/// Takes a point to where a radial gradient is a circle of radius 1 around zero.
fn circle_of(gradient: &Gradient, transform: Affine) -> Option<Affine> {
    let GradientKind::Radial(circle) = &gradient.kind else {
        return None;
    };
    let radius = circle.end_radius as f64;
    let is_flat = radius <= 0.0 || transform.determinant().abs() < 1e-9;
    let to_centre = Affine::translate(-circle.end_center.to_vec2());
    (!is_flat).then(|| Affine::scale(1.0 / radius) * to_centre * transform.inverse())
}

/// Drawn on pictures and glyphs alone.
fn blur_of(filter: &Filter) -> f32 {
    let blurs = filter.nodes().iter().filter_map(|node| match &node.effect {
        FilterEffect::GaussianBlur(blur) => Some(blur.std_deviation_x),
        _ => None,
    });
    blurs.fold(0.0, f32::max)
}

/// Whether a filter draws a picture of its own, which is better left out than shown as what it was given.
fn makes_its_own(filter: &Filter) -> bool {
    let mut nodes = filter.nodes().iter();
    nodes.any(|node| {
        matches!(
            node.effect,
            FilterEffect::Turbulence(_) | FilterEffect::Flood(_)
        )
    })
}

fn shade_of(filter: &Filter, scale: f32) -> Option<Shade> {
    filter.nodes().iter().find_map(|node| match &node.effect {
        FilterEffect::DropShadow(shadow) => Some(Shade {
            offset: [shadow.dx * scale, shadow.dy * scale],
            sigma: shadow.std_deviation_x * scale,
            color: shadow.color,
        }),
        _ => None,
    })
}

/// The part of a rounded box between its corners, clear of its smoothed edges.
fn middle((rect, [a, b, c, d]): &Rounded) -> Rect {
    let (top, bottom) = (a.max(*b) as f64, c.max(*d) as f64);
    Rect::new(
        rect.x0 + 1.0,
        rect.y0 + top + 1.0,
        rect.x1 - 1.0,
        rect.y1 - bottom - 1.0,
    )
}

/// What a quad shows, beside where it goes.
#[derive(Clone, Copy)]
struct Look {
    uv: Rect,
    color: [u8; 4],
    kind: f32,
    shape: Rounded,
    blur: [f32; 2],
    picture: Option<u64>,
    tint: Option<Tint>,
    /// In place of the layer's own.
    clip: Option<Rounded>,
}

impl Look {
    fn new(kind: f32, color: [u8; 4], shape: Rounded) -> Self {
        Self {
            uv: Rect::ZERO,
            color,
            kind,
            shape,
            blur: [0.0; 2],
            picture: None,
            tint: None,
            clip: None,
        }
    }
}

impl<'a> Scene<'a> {
    pub(crate) fn new(memory: &'a mut Memory, (width, height): (u32, u32)) -> Self {
        let window = Rect::new(0.0, 0.0, width as f64, height as f64);
        Self {
            memory,
            drawing: Drawing::default(),
            layers: vec![Layer::open(window)],
            outer: Vec::new(),
            is_turning: false,
            skipped_layers: 0,
            path_clips: Vec::new(),
            current_color: None,
            scrolled: HashMap::new(),
        }
    }

    fn in_current_color<'b>(&self, paint: PaintRef<'b>) -> PaintRef<'b> {
        match (paint, self.current_color) {
            (Paint::Solid(color), Some(current)) if is_current_color(color) => {
                Paint::Solid(current.multiply_alpha(color.components[3]))
            }
            (paint, _) => paint,
        }
    }

    /// The drawing, how many layers had filters or blending that were left out, and where what scrolls was
    /// painted.
    pub(crate) fn finish(self) -> (Drawing, u32, HashMap<u64, Vec2>) {
        (self.drawing, self.skipped_layers, self.scrolled)
    }

    fn layer(&self) -> Layer {
        *self.layers.last().unwrap()
    }

    /// Whether what is painted now can be moved by itself.
    fn can_scroll(&self) -> bool {
        let is_filtered = self
            .layers
            .iter()
            .any(|l| l.blur > 0.0 || l.shade.is_some());
        self.layer().kind != LayerKind::Mask && !is_filtered
    }

    /// How far the boxes around what is painted are moved to stick to a scroller.
    fn stuck_by(&self, scroller: u64) -> Vec2 {
        let mut outer = self.outer.iter().rev().flatten();
        let stuck = outer.find_map(|outer| match &outer.begun {
            Begun::Stuck {
                scroller: held_by,
                sides,
                around,
                ..
            } if *held_by == scroller => Some(*around + shift_of(sides, Vec2::ZERO)),
            _ => None,
        });
        stuck.unwrap_or_default()
    }

    fn clip(&self) -> Clip {
        self.layer().clip
    }

    fn begin(&mut self, begun: Begun, layer: Layer) {
        self.outer.push(Some(Outer {
            drawing: std::mem::take(&mut self.drawing),
            layers: std::mem::replace(&mut self.layers, vec![layer]),
            begun,
            is_turning: self.is_turning,
        }));
    }

    fn end(&mut self) {
        let Some(outer) = self.outer.pop().flatten() else {
            return;
        };
        self.layers = outer.layers;
        self.is_turning = outer.is_turning;
        let drawing = Arc::new(std::mem::replace(&mut self.drawing, outer.drawing));
        let is_flat = matches!(outer.begun, Begun::Flat);
        let place = match outer.begun {
            Begun::Flat => Place::Moved(Vec2::ZERO),
            Begun::Moving(motion) => Place::Moving(motion),
            Begun::Scrolled {
                scroller,
                at,
                is_pinned,
                around,
            } => Place::Scrolled {
                scroller,
                at,
                is_pinned,
                around,
            },
            Begun::Stuck {
                scroller,
                at,
                sides,
                around,
            } => Place::Stuck {
                scroller,
                at,
                sides,
                around,
            },
            Begun::Kept {
                id,
                version,
                transform,
            } => {
                self.memory.keep(id, version, transform, drawing.clone());
                Place::Moved(Vec2::ZERO)
            }
        };
        self.put(drawing, place, is_flat);
    }

    fn put(&mut self, drawing: Arc<Drawing>, place: Place, is_flat: bool) {
        if drawing.is_empty() {
            return;
        }
        self.drawing.inner.push(Inner {
            drawing,
            above: self.drawing.quads.len(),
            place,
            is_flat,
            clip: self.clip(),
            masks: Default::default(),
            cut: None,
        });
    }

    fn push(&mut self, shape: &impl Shape, transform: Affine, alpha: f32, kind: LayerKind) {
        let Layer {
            clip: parent, blur, ..
        } = self.layer();
        let (rect, radii) = rounded(shape, transform).unwrap_or_else(|| {
            (
                transform.transform_rect_bbox(shape.bounding_box()),
                [0.0; 4],
            )
        });
        let cut = parent.rect.intersect(rect);
        let [first, second] = parent.rounds;
        self.layers.push(Layer {
            clip: Clip {
                rect: cut,
                rounds: tightest(cut, [Some((rect, radii)), first, second]),
                alpha: parent.alpha * alpha,
                tint: parent.tint,
            },
            blur,
            shade: None,
            kind,
            first: (self.drawing.quads.len(), self.drawing.inner.len()),
            path_clip: None,
        });
    }

    /// A turned box still clips to the box around it.
    fn clip_to_path(&mut self, rule: Fill, transform: Affine, shape: &impl Shape) {
        if self.layer().kind == LayerKind::Mask || rounded(shape, Affine::IDENTITY).is_some() {
            return;
        }
        self.path_clips.push((shape.to_path(0.1), transform, rule));
        self.layers.last_mut().unwrap().path_clip = Some(self.path_clips.len() - 1);
    }

    fn mask_to_path(&mut self, index: usize) {
        let (path, transform, rule) = self.path_clips[index].clone();
        self.push(&path, transform, 1.0, LayerKind::Mask);
        let mask = self.layers.last_mut().unwrap();
        (mask.clip.alpha, mask.clip.tint) = (1.0, Tint::NONE);
        self.fill_path(&path, rule, &Paint::Solid(Color::WHITE), transform, None);
        let mask = self.layers.pop().unwrap();
        self.cut(mask);
    }

    /// Cut to the clip here, so that a clip never breaks a batch.
    fn quad(&mut self, area: Rect, look: Look) {
        let clip = self.clip();
        let cut = area.intersect(clip.rect);
        let clear = look.color[3] == 0 && look.kind != PICTURE;
        if cut.width() <= 0.0 || cut.height() <= 0.0 || clear || clip.alpha <= 0.001 {
            return;
        }
        let u = |x: f64| (look.uv.x0 + (x - area.x0) / area.width() * look.uv.width()) as f32;
        let v = |y: f64| (look.uv.y0 + (y - area.y0) / area.height() * look.uv.height()) as f32;
        let (shape, round) = fit(look.kind, look.blur, look.shape, cut, clip.rounds);
        let (clip_box, clip_radii) = placed(look.clip.or(round));
        let vertex = Vertex {
            color: look.color,
            kind: look.kind,
            blur: look.blur,
            shape: centre(shape.0),
            radii: shape.1,
            clip: clip_box,
            clip_radii,
            ..Default::default()
        };
        for (x, y) in [
            (cut.x0, cut.y0),
            (cut.x1, cut.y0),
            (cut.x0, cut.y1),
            (cut.x1, cut.y1),
        ] {
            self.drawing.vertices.push(Vertex {
                pos: [x as f32, y as f32],
                uv: [u(x), v(y)],
                ..vertex
            });
        }
        self.drawing.quads.push(Quad {
            picture: look.picture,
            tint: look.tint,
            ..Default::default()
        });
    }

    fn glass(&mut self, shape: &impl Shape, transform: Affine, alpha: f32, filter: &Filter) {
        let Some((rect, radii)) = rounded(shape, transform) else {
            self.skipped_layers += 1;
            return;
        };
        let area = rect.intersect(self.clip().rect).expand();
        if area.width() <= 0.0 || area.height() <= 0.0 {
            return;
        }
        let recipe = Recipe::of(filter);
        let scale = scale_of(&transform) as f32;
        let first = self.drawing.quads.len();
        let white = [(255.0 * self.clip().alpha * alpha + 0.5) as u8; 4];
        let look = || Look {
            uv: Rect::new(0.0, 0.0, 1.0, 1.0),
            ..Look::new(GLASS, white, (rect, radii))
        };
        // Half a pixel more around the box, for the shader to smooth its edge in.
        let outer = rect.inflate(0.5, 0.5);
        if recipe.maps.is_empty() {
            self.quad(outer, look());
        }
        let places: Vec<Rect> = recipe
            .maps
            .iter()
            .map(|(_, place)| transform.transform_rect_bbox(*place))
            .collect();
        for (((map, _), place), shown) in recipe.maps.iter().zip(&places).zip(uncovered(&places)) {
            let id = id_of(&map.data);
            self.drawing.use_picture(id, || PictureUse {
                data: map.data.clone(),
                width: map.width,
                height: map.height,
                drawn: (map.width, map.height),
                blur: Blur::NONE,
            });
            let grown = |at: f64, edge: f64, by: f64| {
                if (at - edge).abs() < 0.01 {
                    at + by
                } else {
                    at
                }
            };
            let shown = Rect::new(
                grown(shown.x0, rect.x0, -0.5),
                grown(shown.y0, rect.y0, -0.5),
                grown(shown.x1, rect.x1, 0.5),
                grown(shown.y1, rect.y1, 0.5),
            );
            let across = |x: f64| (x - place.x0) / place.width();
            let down = |y: f64| (y - place.y0) / place.height();
            let look = Look {
                uv: Rect::new(
                    across(shown.x0),
                    down(shown.y0),
                    across(shown.x1),
                    down(shown.y1),
                ),
                picture: Some(id),
                ..look()
            };
            self.quad(shown, look);
        }
        for quad in &mut self.drawing.quads[first..] {
            quad.glass = Some(self.drawing.glasses.len() as u16);
        }
        self.drawing.glasses.push(Glass {
            area,
            blur: recipe.blur * scale,
            bend: recipe.bend * scale,
            colors: recipe.colors,
        });
    }

    /// `outer` with `inner` cut out of it.
    fn ring(&mut self, outer: Rounded, inner: Rounded, color: Color) {
        let color = pack(color, self.clip().alpha, &self.clip().tint);
        let look = Look {
            clip: Some(inner),
            ..Look::new(SHADOW, color, outer)
        };
        self.quad_around(middle(&inner), outer.0.inflate(0.5, 0.5), look);
    }

    /// A quad that would show nothing in `hole`.
    fn quad_around(&mut self, hole: Rect, area: Rect, look: Look) {
        let hole = hole.intersect(area);
        if hole.width() <= 0.0 || hole.height() <= 0.0 || hole.area() < LEAST_HOLE {
            return self.quad(area, look);
        }
        for side in [
            Rect::new(area.x0, area.y0, area.x1, hole.y0),
            Rect::new(area.x0, hole.y1, area.x1, area.y1),
            Rect::new(area.x0, hole.y0, hole.x0, hole.y1),
            Rect::new(hole.x1, hole.y0, area.x1, hole.y1),
        ] {
            self.quad(side, look);
        }
    }

    fn fill_box(
        &mut self,
        shape: Rounded,
        paint: &PaintRef<'_>,
        transform: Affine,
        brush: Option<Affine>,
    ) {
        let Layer { clip, blur, .. } = self.layer();
        // Half a pixel more, for the shader to smooth the edge in.
        let area = shape.0.inflate(0.5, 0.5);
        match paint {
            Paint::Solid(color) => {
                let look = Look {
                    uv: Rect::new(0.5, 0.0, 0.5, 0.0),
                    ..Look::new(FILL, pack(*color, clip.alpha, &clip.tint), shape)
                };
                self.quad(area, look);
            }
            Paint::Gradient(gradient) => {
                let transform = transform * brush.unwrap_or_default();
                let white = [(255.0 * clip.alpha + 0.5) as u8; 4];
                let first = self.drawing.vertices.len();
                if let Some(to_circle) = circle_of(gradient, transform) {
                    let row = self.memory.ramps.row(gradient) as f32;
                    let look = Look {
                        blur: [row, 0.0],
                        tint: Some(clip.tint),
                        ..Look::new(RADIAL, white, shape)
                    };
                    self.quad(area, look);
                    for v in &mut self.drawing.vertices[first..] {
                        let p = to_circle * Point::new(v.pos[0] as f64, v.pos[1] as f64);
                        v.uv = [p.x as f32, p.y as f32];
                    }
                    return;
                }
                let Some((a, b, c)) = line_of(gradient, transform) else {
                    return self.fill_box(
                        shape,
                        &Paint::Solid(middle_color(gradient)),
                        transform,
                        None,
                    );
                };
                let row = self.memory.ramps.row(gradient) as f32;
                let look = Look {
                    tint: Some(clip.tint),
                    ..Look::new(FILL, white, shape)
                };
                self.quad(area, look);
                for v in &mut self.drawing.vertices[first..] {
                    v.uv = [(a * v.pos[0] as f64 + b * v.pos[1] as f64 + c) as f32, row];
                }
            }
            Paint::Image(image) => {
                let (width, height) = (image.image.width, image.image.height);
                let whole = (transform * brush.unwrap_or_default()).transform_rect_bbox(Rect::new(
                    0.0,
                    0.0,
                    width as f64,
                    height as f64,
                ));
                let rect = shape.0;
                let blur = Blur {
                    sigma: blur,
                    ..Blur::NONE
                };
                let id = blurred_id(id_of(&image.image.data), blur);
                let used = self.drawing.use_picture(id, || PictureUse {
                    data: image.image.data.clone(),
                    width,
                    height,
                    drawn: (0, 0),
                    blur,
                });
                used.drawn.0 = used.drawn.0.max(whole.width().round() as u32);
                used.drawn.1 = used.drawn.1.max(whole.height().round() as u32);
                let white = (255.0 * clip.alpha * image.sampler.alpha + 0.5) as u8;
                let look = Look {
                    uv: Rect::new(
                        (rect.x0 - whole.x0) / whole.width(),
                        (rect.y0 - whole.y0) / whole.height(),
                        (rect.x1 - whole.x0) / whole.width(),
                        (rect.y1 - whole.y0) / whole.height(),
                    ),
                    picture: Some(id),
                    tint: Some(clip.tint),
                    ..Look::new(PICTURE, [white; 4], shape)
                };
                self.quad(rect, look);
            }
            _ => {}
        }
    }

    fn fill_path(
        &mut self,
        path: &BezPath,
        rule: Fill,
        paint: &PaintRef<'_>,
        transform: Affine,
        brush: Option<Affine>,
    ) {
        let color = match paint {
            Paint::Solid(color) => *color,
            Paint::Gradient(gradient) => {
                let size = transform.transform_rect_bbox(path.bounding_box()).size();
                if size.width.max(size.height) <= painted::LARGEST {
                    return self.fill_painted(path, rule, gradient, transform, brush);
                }
                middle_color(gradient)
            }
            _ => return,
        };
        let color = pack(color, self.clip().alpha, &self.clip().tint);
        if color[3] == 0 {
            return;
        }
        let at = transform.translation().floor();
        let bounds = transform.transform_rect_bbox(path.bounding_box()) - at;
        if bounds.width().max(bounds.height()) <= atlas::LARGEST {
            if let Some(mask) = self
                .memory
                .atlas
                .path(path, rule, transform, None, self.is_turning)
            {
                let corner = at + Vec2::new(mask.left as f64, mask.top as f64);
                self.mask_quad(mask, corner.to_point(), color);
            }
            return;
        }
        let shown = bounds.intersect(self.clip().rect - at);
        let tile = atlas::TILE as i32;
        let first = |v: f64| (v.floor() as i32).div_euclid(tile);
        for row in first(shown.y0)..=first(shown.y1) {
            for column in first(shown.x0)..=first(shown.x1) {
                let start = (column * tile, row * tile);
                if let Some(mask) =
                    self.memory
                        .atlas
                        .path(path, rule, transform, Some(start), self.is_turning)
                {
                    let corner = at + Vec2::new(start.0 as f64, start.1 as f64);
                    self.mask_quad(mask, corner.to_point(), color);
                }
            }
        }
    }

    fn fill_painted(
        &mut self,
        path: &BezPath,
        rule: Fill,
        gradient: &Gradient,
        transform: Affine,
        brush: Option<Affine>,
    ) {
        let clip = self.clip();
        let brush = transform * brush.unwrap_or_default();
        let painted = self
            .memory
            .painted
            .get(path, rule, transform, gradient, brush);
        let Some(painted) = painted else { return };
        let area = painted.area + transform.translation().floor();
        let id = id_of(&painted.picture);
        self.drawing.use_picture(id, || PictureUse {
            data: painted.picture,
            width: painted.width,
            height: painted.height,
            drawn: (painted.width, painted.height),
            blur: Blur::NONE,
        });
        let look = Look {
            uv: Rect::new(0.0, 0.0, 1.0, 1.0),
            picture: Some(id),
            tint: Some(clip.tint),
            ..Look::new(
                PICTURE,
                [(255.0 * clip.alpha + 0.5) as u8; 4],
                (area, [0.0; 4]),
            )
        };
        self.quad(area, look);
    }

    fn mask_quad(&mut self, mask: Entry, corner: Point, color: [u8; 4]) {
        let (width, height) = mask.size();
        let area = Rect::from_origin_size(corner, (width as f64, height as f64));
        let look = Look {
            uv: mask.uv(),
            ..Look::new(MASK, color, (area, [0.0; 4]))
        };
        self.quad(area, look);
    }

    /// Masks what is already painted in the layer it closes over, if it is a gradient across all of it.
    fn mask(&mut self, paint: &PaintRef<'_>, shape: Rect, transform: Affine) -> bool {
        let mask = self.mask_layer();
        let Paint::Gradient(gradient) = paint else {
            return false;
        };
        let whole = mask.clip.rect.inflate(-0.5, -0.5);
        if shape.union(whole) != shape || self.drawing.quads.len() > mask.first.0 {
            return false;
        }
        let Some((a, b, c)) = line_of(gradient, transform) else {
            return false;
        };
        let mask = MaskGradient {
            a: a as f32,
            b: b as f32,
            c: c as f32,
            row: self.memory.ramps.row(gradient),
            fade: fade_of(gradient),
        };
        let mut layers = self.layers.iter().rev();
        let content = layers.find(|layer| layer.kind == LayerKind::Content);
        let (quads, inner) = content.unwrap().first;
        for quad in &mut self.drawing.quads[quads..] {
            quad.masks.add(mask);
        }
        for inner in &mut self.drawing.inner[inner..] {
            inner.masks.add(mask);
        }
        true
    }

    fn mask_layer(&self) -> Layer {
        let mut layers = self.layers.iter();
        *layers.find(|layer| layer.kind == LayerKind::Mask).unwrap()
    }

    fn cut(&mut self, mask: Layer) {
        let first = mask.first.0;
        let area = mask.clip.rect.expand();
        let quads = self.drawing.quads.split_off(first);
        let vertices = self.drawing.vertices.split_off(first * 4);
        if quads.is_empty() || area.width() <= 0.0 || area.height() <= 0.0 {
            return;
        }
        let place = Some(self.drawing.cuts.len() as u16);
        let (quad, inner) = self.layer().first;
        for quad in &mut self.drawing.quads[quad..] {
            quad.cut = quad.cut.or(place);
        }
        for inner in &mut self.drawing.inner[inner..] {
            inner.cut = inner.cut.or(place);
        }
        self.drawing.cuts.push(Cut {
            area,
            quads,
            vertices,
        });
    }

    /// Paints the shadow of a layer's quads beneath them.
    fn cast(&mut self, (first, inner): (usize, usize), shade: Shade) {
        let quads = self.drawing.quads.split_off(first);
        let vertices = self.drawing.vertices.split_off(first * 4);
        let [dx, dy] = shade.offset;
        for (quad, corners) in quads.iter().zip(vertices.as_chunks::<4>().0) {
            let [a, .., d] = corners;
            let color = pack(shade.color, a.color[3] as f32 / 255.0, &Tint::NONE);
            let mut quad = Quad {
                tint: None,
                ..*quad
            };
            let mut cast = Vertex { color, ..*a };
            let (area, uv) = if a.kind == MASK {
                let side = self.memory.atlas.side();
                let place = |v: f32| (v * side as f32).round() as u16;
                let sharp = Entry {
                    x: place(a.uv[0]),
                    y: place(a.uv[1]),
                    width: place(d.uv[0] - a.uv[0]),
                    height: place(d.uv[1] - a.uv[1]),
                    left: 0,
                    top: 0,
                    shrink: 1,
                    side: side as u16,
                };
                let Some(blurred) = self.memory.atlas.blur(sharp, shade.sigma.max(0.3)) else {
                    continue;
                };
                let corner = [
                    a.pos[0] + blurred.left as f32,
                    a.pos[1] - blurred.top as f32,
                ];
                let (width, height) = blurred.size();
                let place = blurred.uv();
                (
                    [
                        corner,
                        [corner[0] + width as f32, corner[1] + height as f32],
                    ],
                    [[place.x0, place.y0], [place.x1, place.y1]].map(|p| p.map(|v| v as f32)),
                )
            } else if a.kind == PICTURE {
                let mut known = self.drawing.pictures.iter();
                let Some((_, sharp)) = known.find(|p| Some(p.0) == quad.picture).cloned() else {
                    continue;
                };
                let ([u0, v0], [u1, v1]) = (a.uv, d.uv);
                if u1 <= u0 || v1 <= v0 {
                    continue;
                }
                let whole = [
                    (d.pos[0] - a.pos[0]) / (u1 - u0),
                    (d.pos[1] - a.pos[1]) / (v1 - v0),
                ];
                let reach = 3.0 * shade.sigma;
                let room = whole.map(|side| reach / side);
                let blur = Blur {
                    sigma: shade.sigma,
                    room,
                };
                let id = blurred_id(id_of(&sharp.data), blur);
                self.drawing
                    .use_picture(id, || PictureUse { blur, ..sharp });
                quad.picture = Some(id);
                // Only its outline is drawn, in the shadow's colour.
                cast.blur = [0.0, 1.0];
                let fit = |u: f32, room: f32| (u + room) / (1.0 + 2.0 * room);
                (
                    [a.pos.map(|v| v - reach), d.pos.map(|v| v + reach)],
                    [
                        [fit(u0 - room[0], room[0]), fit(v0 - room[1], room[1])],
                        [fit(u1 + room[0], room[0]), fit(v1 + room[1], room[1])],
                    ],
                )
            } else if a.kind != SHADOW && a.kind != GLASS {
                let reach = 3.0 * shade.sigma;
                cast.kind = SHADOW;
                cast.blur = [shade.sigma, -1.0];
                (cast.clip, cast.clip_radii) = placed(None);
                (
                    [a.pos.map(|v| v - reach), d.pos.map(|v| v + reach)],
                    [a.uv, d.uv],
                )
            } else {
                continue;
            };
            cast.shape[0] += dx;
            cast.shape[1] += dy;
            let [[x0, y0], [x1, y1]] = area.map(|[x, y]| [x + dx, y + dy]);
            let [[u0, v0], [u1, v1]] = uv;
            for (pos, uv) in [
                ([x0, y0], [u0, v0]),
                ([x1, y0], [u1, v0]),
                ([x0, y1], [u0, v1]),
                ([x1, y1], [u1, v1]),
            ] {
                self.drawing.vertices.push(Vertex { pos, uv, ..cast });
            }
            self.drawing.quads.push(quad);
        }
        let added = self.drawing.quads.len() - first;
        for inner in &mut self.drawing.inner[inner..] {
            inner.above += added;
        }
        self.drawing.quads.extend(quads);
        self.drawing.vertices.extend(vertices);
    }
}

impl RenderContext for Scene<'_> {}

impl PaintScene for Scene<'_> {
    fn reset(&mut self) {}

    fn begin_group(&mut self, id: u64, version: u64, transform: Affine) -> bool {
        let is_filtered = self
            .layers
            .iter()
            .any(|l| l.blur > 0.0 || l.shade.is_some());
        if self.layer().kind == LayerKind::Mask || is_filtered {
            self.outer.push(None);
            return true;
        }
        if let Some((drawing, moved)) = self.memory.find(id, version, transform) {
            self.put(drawing, Place::Moved(moved), false);
            return false;
        }
        let begun = Begun::Kept {
            id,
            version,
            transform,
        };
        self.begin(begun, Layer::open(EVERYWHERE));
        true
    }

    fn end_group(&mut self) {
        self.end();
    }

    fn begin_moving(&mut self, motion: Motion) -> bool {
        let Layer { kind, blur, .. } = self.layer();
        if kind == LayerKind::Mask {
            return false;
        }
        let layer = Layer {
            blur,
            ..Layer::open(EVERYWHERE)
        };
        let turns = motion.stills.iter().any(|s| !is_upright(&s.transform));
        self.begin(Begun::Moving(motion), layer);
        self.is_turning |= turns;
        true
    }

    fn end_moving(&mut self) {
        self.end();
    }

    fn begin_scrolled(&mut self, scroller: u64, at: Vec2, is_pinned: bool) -> bool {
        if !self.can_scroll() {
            return false;
        }
        if !is_pinned {
            self.scrolled.insert(scroller, at);
        }
        let begun = Begun::Scrolled {
            scroller,
            at,
            is_pinned,
            around: self.stuck_by(scroller),
        };
        self.begin(begun, Layer::open(EVERYWHERE));
        true
    }

    fn begin_stuck(&mut self, scroller: u64, at: Vec2, sides: [Sides; 2]) -> bool {
        if !self.can_scroll() {
            return false;
        }
        let around = self.stuck_by(scroller);
        let begun = Begun::Stuck {
            scroller,
            at,
            sides,
            around,
        };
        self.begin(begun, Layer::open(EVERYWHERE));
        true
    }

    fn end_scrolled(&mut self) {
        self.end();
    }

    fn draw_view(&mut self, view: u64, transform: Affine) {
        let Some(drawing) = self.memory.views.get(&view).cloned() else {
            return;
        };
        let still = Still {
            transform,
            alpha: 1.0,
        };
        let motion = Motion {
            start: 0.0,
            step: 1.0,
            stills: vec![still],
            repeats: false,
            timeline: Timeline::Time,
        };
        self.put(drawing, Place::Moving(motion), true);
    }

    fn begin_flat(&mut self) {
        self.begin(Begun::Flat, Layer::open(EVERYWHERE));
    }

    fn end_flat(&mut self) {
        self.end();
    }

    fn set_current_color(&mut self, color: Option<Color>) {
        self.current_color = color;
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        if blend.into().compose != Compose::SrcOver {
            self.skipped_layers += 1;
        }
        if let Some(filter) = backdrop_filter.filter(|_| self.layer().kind == LayerKind::Content) {
            self.glass(clip, transform, alpha, &filter);
        }
        self.push(clip, transform, alpha, self.layer().kind);
        self.clip_to_path(fill, transform, clip);
        if let Some(filter) = filter {
            let scale = scale_of(&transform) as f32;
            let layer = self.layers.last_mut().unwrap();
            layer.blur = layer.blur.max(blur_of(&filter) * scale);
            let colors = Recipe::of(&filter).colors;
            layer.clip.tint = layer.clip.tint.after(&Tint::of(&colors));
            layer.clip.alpha *= colors[3][3];
            layer.shade = shade_of(&filter, scale);
            if makes_its_own(&filter) {
                layer.clip.alpha = 0.0;
            }
        }
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.push(clip, transform, 1.0, self.layer().kind);
        self.clip_to_path(fill, transform, clip);
    }

    fn push_mask_layer(
        &mut self,
        _fill: Fill,
        _mode: MaskMode,
        transform: Affine,
        clip: &impl Shape,
    ) {
        self.push(clip, transform, 1.0, LayerKind::Mask);
    }

    fn pop_layer(&mut self) {
        if let Some(index) = self.layer().path_clip {
            self.mask_to_path(index);
        }
        let layer = self.layers.pop().unwrap();
        if layer.kind == LayerKind::Mask && self.layer().kind == LayerKind::Content {
            return self.cut(layer);
        }
        if let Some(shade) = layer.shade {
            self.cast(layer.first, shade);
        }
    }

    fn stroke<'b>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'b>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        _anti_aliasing: AntiAliasing,
    ) {
        let paint = self.in_current_color(brush.into());
        let is_whole = style.dash_pattern.is_empty() && shape.as_path_slice().is_none_or(is_closed);
        if let (Paint::Solid(color), true, Some((rect, radii))) =
            (&paint, is_whole, rounded(shape, transform))
        {
            let half = style.width * scale_of(&transform) / 2.0;
            let grown = |by: f64| {
                let round = |r: f32| {
                    if r > 0.0 {
                        (r + by as f32).max(0.0)
                    } else {
                        0.0
                    }
                };
                (rect.inflate(by, by), radii.map(round))
            };
            return self.ring(grown(half), grown(-half), *color);
        }
        let path = kurbo::stroke(shape.path_elements(0.1), style, &Default::default(), 0.1);
        self.fill_path(&path, Fill::NonZero, &paint, transform, brush_transform);
    }

    fn fill<'b>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'b>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        _anti_aliasing: AntiAliasing,
    ) {
        let paint = self.in_current_color(brush.into());
        if self.layer().kind == LayerKind::Mask {
            let bounds = transform.transform_rect_bbox(shape.bounding_box());
            let brush = transform * brush_transform.unwrap_or_default();
            if self.mask(&paint, bounds, brush) {
                return;
            }
        } else if let Paint::Gradient(gradient) = &paint
            && gradient.stops.iter().all(|s| s.color.components[3] == 0.0)
        {
            return;
        }
        if let Some(found) = rounded(shape, transform) {
            return self.fill_box(found, &paint, transform, brush_transform);
        }
        let path = shape.to_path(0.1);
        let parts = path.elements();
        if parts.len() <= 40 && path.area().abs() < 0.01 {
            return;
        }
        // Borders come as a box inside another, or as a box for each of two sides.
        let second = parts
            .iter()
            .skip(1)
            .position(|e| matches!(e, PathEl::MoveTo(_)));
        if let (Paint::Solid(color), Some(at), true) = (&paint, second, is_upright(&transform)) {
            let (one, other) = parts.split_at(at + 1);
            if let (Some(a), Some(b)) = (
                rounded_outline(one, transform),
                rounded_outline(other, transform),
            ) {
                let (outer, inner) = if a.0.area() >= b.0.area() {
                    (a, b)
                } else {
                    (b, a)
                };
                if outer.0.union(inner.0) == outer.0 {
                    return self.ring(outer, inner, *color);
                }
                if outer.0.intersect(inner.0).area() <= 0.0 {
                    self.fill_box(outer, &paint, transform, None);
                    return self.fill_box(inner, &paint, transform, None);
                }
            }
        }
        self.fill_path(&path, style, &paint, transform, brush_transform);
    }

    fn draw_glyphs<'b, 's: 'b>(
        &'s mut self,
        font: &'b FontData,
        font_size: f32,
        _pixel_snap: GlyphPixelSnap,
        normalized_coords: &'b [NormalizedCoord],
        _embolden: Vec2,
        _style: impl Into<StyleRef<'b>>,
        brush: impl Into<PaintRef<'b>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
        _anti_aliasing: AntiAliasing,
    ) {
        let Paint::Solid(color) = self.in_current_color(brush.into()) else {
            return;
        };
        let Layer { clip, blur, .. } = self.layer();
        let color = pack(color, clip.alpha * brush_alpha, &clip.tint);
        if color[3] == 0 {
            return;
        }
        let size = font_size as f64 * scale_of(&transform);
        let slant = glyph_transform.map_or(0.0, |t| -t.as_coeffs()[2] as f32);
        for glyph in glyphs {
            let at = transform * Point::new(glyph.x as f64, glyph.y as f64);
            if at.x > clip.rect.x1 || at.x < clip.rect.x0 - size * 2.0 {
                continue;
            }
            let atlas = &mut self.memory.atlas;
            let place = |left: i32, top: i32, width: u32, height: u32| {
                let corner = Point::new(at.x.floor() + left as f64, at.y.round() - top as f64);
                Rect::from_origin_size(corner, (width as f64, height as f64))
            };
            // A blurred one is the same wherever it falls within a pixel.
            let x = if blur > 0.3 { at.x.floor() } else { at.x };
            match atlas.glyph(font, glyph.id, size as f32, normalized_coords, slant, x) {
                Some(Drawn::Mask(mut mask)) => {
                    if blur > 0.3 {
                        match atlas.blur(mask, blur) {
                            Some(blurred) => mask = blurred,
                            None => continue,
                        }
                    }
                    let (width, height) = mask.size();
                    let area = place(mask.left, mask.top, width, height);
                    let look = Look {
                        uv: mask.uv(),
                        ..Look::new(MASK, color, (area, [0.0; 4]))
                    };
                    self.quad(area, look);
                }
                Some(Drawn::Color(glyph)) => {
                    let area = place(glyph.left, glyph.top, glyph.width, glyph.height);
                    let id = id_of(&glyph.picture);
                    self.drawing.use_picture(id, || PictureUse {
                        data: glyph.picture,
                        width: glyph.width,
                        height: glyph.height,
                        drawn: (glyph.width, glyph.height),
                        blur: Blur::NONE,
                    });
                    let look = Look {
                        uv: Rect::new(0.0, 0.0, 1.0, 1.0),
                        picture: Some(id),
                        tint: Some(clip.tint),
                        ..Look::new(PICTURE, [color[3]; 4], (area, [0.0; 4]))
                    };
                    self.quad(area, look);
                }
                None => {}
            }
        }
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        let k = scale_of(&transform);
        let inset = kind == BoxShadowKind::Inset;
        let mut shadow = box_shape.spread(if inset { -spread } else { spread });
        shadow.rect = shadow.rect + offset;
        let caster = transform.transform_rect_bbox(box_shape.rect);
        let rect = transform.transform_rect_bbox(shadow.rect);
        if inset && (shadow.rect.width() <= 0.0 || shadow.rect.height() <= 0.0) {
            let whole = (caster, corners(box_shape, k));
            return self.fill_box(whole, &Paint::Solid(color), transform, None);
        }
        let sigma = std_dev * k;
        let reach = 3.0 * sigma + 1.0;
        let area = if inset {
            caster.inflate(0.5, 0.5)
        } else {
            rect.inflate(reach, reach)
        };
        let side = match kind {
            BoxShadowKind::Inset => 1.0,
            BoxShadowKind::Outset => 0.0,
            _ => -1.0,
        };
        let look = Look {
            blur: [sigma.max(0.0) as f32, side],
            clip: (side >= 0.0).then(|| (caster, corners(box_shape, k))),
            ..Look::new(
                SHADOW,
                pack(color, self.clip().alpha, &self.clip().tint),
                (rect, corners(&shadow, k)),
            )
        };
        let hole = if inset {
            // Where the shader's blur ends.
            middle(&look.shape).inflate(-1.8 * sigma, -1.8 * sigma)
        } else {
            middle(&(caster, corners(box_shape, k)))
        };
        self.quad_around(hole, area, look);
    }

    fn draw_image(&mut self, image: ImageBrushRef, transform: Affine) {
        let whole = Rect::new(
            0.0,
            0.0,
            image.image.width as f64,
            image.image.height as f64,
        );
        let rect = transform.transform_rect_bbox(whole);
        self.fill_box((rect, [0.0; 4]), &Paint::Image(image), transform, None);
    }
}
