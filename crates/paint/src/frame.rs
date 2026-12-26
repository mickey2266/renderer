//! A recording as it looks at one time: its quads where they are then, in the draw calls they take.
use crate::clips::{box_of, centre, fit, is_hollow, placed, tightest};
use crate::drawing::{
    Clip, Drawing, FILL, Inner, MaskGradient, Masks, PICTURE, Place, Quad, SHADOW, UNCLIPPED,
    Under, Vertex, shift_of,
};
use crate::glass::{Colors, Glass};
use crate::offscreen::Part;
use crate::painter::Hole;
use crate::pictures::flat_id;
use crate::programs::Sort;
use crate::shapes::{Rounded, is_upright};
use crate::tint::Tint;

use anyrender::{Motion, Still, Timeline};
use kurbo::{Affine, Point, Rect, Vec2};
use std::collections::HashMap;
use std::ops::Range;

#[derive(Clone, Copy, PartialEq)]
pub struct Batch {
    pub picture: Option<u64>,
    pub masks: Masks,
    /// What its own program draws, where it covers enough for one.
    pub sort: Option<Sort>,
    /// Nothing beneath it shows, unless through its picture.
    pub is_opaque: bool,
    /// Its place in `Frame::panes`.
    pub pane: Option<u16>,
    /// Its place in `Frame::cuts`.
    pub cut: Option<u16>,
    pub tint: Option<Tint>,
    pub under: Option<Under>,
    pub first: u32,
    pub count: u32,
}

/// A glass where it is in this frame.
pub struct Pane {
    pub behind: Part,
    pub bend: f32,
    pub colors: Colors,
    /// The first quad that isn't beneath it.
    pub first: usize,
}

/// What fades as one picture, which is drawn to a texture before the frame is.
pub struct Flat {
    pub part: Part,
    pub frame: Frame,
    /// Among all flats, those in others too.
    pub index: usize,
    /// The quad that shows it.
    pub quad: usize,
}

#[derive(Default)]
pub struct Frame {
    size: (f64, f64),
    quads: Vec<Quad>,
    /// Four for each quad, then those of the cuts.
    pub vertices: Vec<Vertex>,
    pub batches: Vec<Batch>,
    pub panes: Vec<Pane>,
    pub flats: Vec<Flat>,
    pub flat_count: usize,
    pub cuts: Vec<(Part, Vec<Batch>)>,
    cut_out: Vec<(Part, Vec<Quad>, Vec<Vertex>)>,
    /// What all of it lies on, where that is a single colour.
    pub backdrop: Option<[u8; 4]>,
    pub is_moving: bool,
    pub overdraw: f64,
}

/// All in ms, with where what scrolls is scrolled to then, in device pixels.
#[derive(Clone, Copy)]
pub struct Clock<'a> {
    pub now: f64,
    /// When the recording was painted, and how much later it was first shown.
    pub painted: f64,
    pub late: f64,
    pub scrolled: &'a HashMap<u64, Vec2>,
}

impl Clock<'_> {
    /// The time for a motion, as one that began as it was painted begins as it is shown.
    fn of(&self, motion: &Motion) -> f64 {
        let is_new = (motion.start - self.painted).abs() < 1e-3;
        if is_new {
            self.now - self.late
        } else {
            self.now
        }
    }
}

/// What a drawing is in: where it goes, and how it is cut and masked there.
#[derive(Clone, Copy)]
struct Around {
    transform: Affine,
    clip: Clip,
    masks: Masks,
    cut: Option<u16>,
    /// The scroller of the last sticky box around it, and how far that and those around it are moved to stick.
    stuck: Option<(u64, Vec2)>,
}

/// Where a drawing's glasses and cuts are among the frame's.
struct Places {
    panes: Vec<Option<u16>>,
    cuts: Vec<Option<u16>>,
}

impl Around {
    fn new(clip: Rect) -> Self {
        Self {
            transform: Affine::IDENTITY,
            clip: Clip::new(clip),
            masks: Masks::default(),
            cut: None,
            stuck: None,
        }
    }

    fn within(&self, inner: &Inner, still: Still, cut: Option<u16>) -> Self {
        let own = inner.clip;
        let rect = self.rect(own.rect).intersect(self.clip.rect);
        let rounds = own.rounds.map(|round| round.map(|r| self.round(r)));
        Self {
            transform: self.transform * still.transform,
            clip: Clip {
                rect,
                rounds: tightest(rect, rounds.into_iter().chain(self.clip.rounds)),
                alpha: self.clip.alpha * own.alpha * still.alpha,
                tint: self.clip.tint.after(&own.tint),
            },
            masks: self.masks_over(&inner.masks),
            cut,
            stuck: self.stuck,
        }
    }

    /// How far the sticky boxes around it are moved to stick to a scroller.
    fn stuck_by(&self, scroller: u64) -> Vec2 {
        let stuck = self.stuck.filter(|(held_by, _)| *held_by == scroller);
        stuck.map_or(Vec2::ZERO, |(_, shift)| shift)
    }

    fn hides_all(&self) -> bool {
        self.clip.alpha <= 0.001 || self.clip.rect.is_zero_area()
    }

    fn is_turned(&self) -> bool {
        let scales = self.scales();
        !is_upright(&self.transform) || scales.x < 0.0 || scales.y < 0.0
    }

    fn scales(&self) -> Vec2 {
        let [across, _, _, down, ..] = self.transform.as_coeffs();
        Vec2::new(across, down)
    }

    /// Text is only sharp at whole pixels.
    fn shift(&self) -> Vec2 {
        let offset = self.transform.translation();
        if self.scales() == Vec2::new(1.0, 1.0) {
            offset.round()
        } else {
            offset
        }
    }

    fn scale(&self) -> f32 {
        let scales = self.scales();
        ((scales.x + scales.y) / 2.0) as f32
    }

    fn rect(&self, rect: Rect) -> Rect {
        let scales = self.scales();
        let scale = Affine::scale_non_uniform(scales.x, scales.y);
        (Affine::translate(self.shift()) * scale).transform_rect_bbox(rect)
    }

    fn round(&self, (rect, radii): Rounded) -> Rounded {
        (self.rect(rect), radii.map(|r| r * self.scale()))
    }

    fn masks_over(&self, masks: &Masks) -> Masks {
        let (scale, shift) = (self.scales(), self.shift());
        let mut all = masks.map(|m| {
            let (a, b) = (m.a / scale.x as f32, m.b / scale.y as f32);
            MaskGradient {
                a,
                b,
                c: m.c - a * shift.x as f32 - b * shift.y as f32,
                ..*m
            }
        });
        for mask in self.masks.iter() {
            all.add(*mask);
        }
        all
    }

    fn pane(&self, glass: &Glass, first: usize) -> Pane {
        Pane {
            behind: Part::blurred(self.rect(glass.area).expand(), glass.blur * self.scale()),
            bend: glass.bend * self.scale(),
            colors: glass.colors,
            first,
        }
    }

    /// Nothing when it is out of sight.
    fn place(&self, corners: &[Vertex; 4]) -> Option<[Vertex; 4]> {
        let clip = &self.clip;
        let [a, b, c, d] = corners;
        let (scale, shift) = (self.scales(), self.shift());
        let moved = |[x, y]: [f32; 2]| {
            [
                x * scale.x as f32 + shift.x as f32,
                y * scale.y as f32 + shift.y as f32,
            ]
        };
        let ([x0, y0], [x1, y1]) = (moved(a.pos), moved(d.pos));
        let [left, top, right, bottom] =
            [clip.rect.x0, clip.rect.y0, clip.rect.x1, clip.rect.y1].map(|v| v as f32);
        let (cx0, cy0) = (x0.max(left), y0.max(top));
        let (cx1, cy1) = (x1.min(right), y1.min(bottom));
        if cx1 <= cx0 || cy1 <= cy0 {
            return None;
        }
        let boxed = |[x, y, half_width, half_height]: [f32; 4]| {
            let [x, y] = moved([x, y]);
            [
                x,
                y,
                half_width * scale.x as f32,
                half_height * scale.y as f32,
            ]
        };
        let grown = |radii: [f32; 4]| radii.map(|r| r * self.scale());
        let mut shape = (boxed(a.shape), grown(a.radii));
        let mut round = (a.clip, a.clip_radii);
        if a.clip[2] < UNCLIPPED {
            round = (boxed(a.clip), grown(a.clip_radii));
        }
        if clip.rounds[0].is_some() {
            let cut = Rect::new(cx0 as f64, cy0 as f64, cx1 as f64, cy1 as f64);
            let is_hollow = is_hollow(a.kind, a.blur);
            let is_cut = !is_hollow && a.clip[2] < UNCLIPPED;
            let own = is_cut.then(|| (box_of(round.0), round.1));
            let rounds = tightest(cut, [own, clip.rounds[0], clip.rounds[1]]);
            let fitted = fit(a.kind, a.blur, (box_of(shape.0), shape.1), cut, rounds);
            shape = (centre(fitted.0.0), fitted.0.1);
            if !is_hollow {
                round = placed(fitted.1);
            }
        }
        let mut out = *corners;
        for v in &mut out {
            v.pos = moved(v.pos);
            (v.shape, v.radii) = shape;
            (v.clip, v.clip_radii) = round;
            if v.kind == SHADOW {
                v.blur[0] *= self.scale();
            }
            self.color(v);
        }
        if (cx0, cy0, cx1, cy1) != (x0, y0, x1, y1) {
            // Both coordinates can change along either side, as a slanted gradient's do.
            let across = |i: usize| (b.uv[i] - a.uv[i]) / (x1 - x0);
            let down = |i: usize| (c.uv[i] - a.uv[i]) / (y1 - y0);
            let places = [(cx0, cy0), (cx1, cy0), (cx0, cy1), (cx1, cy1)];
            for (v, (x, y)) in out.iter_mut().zip(places) {
                v.pos = [x, y];
                v.uv = [0, 1].map(|i| a.uv[i] + across(i) * (x - x0) + down(i) * (y - y0));
            }
        }
        Some(out)
    }

    /// For a flat alone: the boxes that shape other quads have to be upright.
    fn place_turned(&self, corners: &[Vertex; 4]) -> Option<[Vertex; 4]> {
        let mut out = *corners;
        for v in &mut out {
            let at = self.transform * Point::new(v.pos[0] as f64, v.pos[1] as f64);
            v.pos = [at.x as f32, at.y as f32];
        }
        let area = bounds(&out);
        let seen = area.intersect(self.clip.rect);
        if seen.is_zero_area() {
            return None;
        }
        let round = match tightest(seen, self.clip.rounds)[0] {
            Some((rect, radii)) => Some((rect.intersect(self.clip.rect), radii)),
            None => (seen != area).then_some((self.clip.rect, [0.0; 4])),
        };
        let (clip, clip_radii) = placed(round);
        for v in &mut out {
            v.shape = centre(area);
            (v.clip, v.clip_radii) = (clip, clip_radii);
            self.color(v);
        }
        Some(out)
    }

    fn color(&self, v: &mut Vertex) {
        let Clip { alpha, tint, .. } = self.clip;
        if alpha < 0.999 {
            v.color = v.color.map(|c| (c as f32 * alpha + 0.5) as u8);
        }
        if tint != Tint::NONE && !v.is_sampled() {
            let color = tint.apply(v.color.map(f32::from));
            v.color = color.map(|c| (c + 0.5) as u8);
        }
    }
}

impl Frame {
    /// `is_opaque` says it of a picture by its id, and `has` whether there is a program for a sort.
    pub fn fill(
        &mut self,
        drawing: &Drawing,
        (width, height): (u32, u32),
        clock: Clock<'_>,
        is_opaque: impl Fn(u64) -> bool,
        mut has: impl FnMut(Sort) -> bool,
    ) {
        self.size = (width as f64, height as f64);
        self.quads.clear();
        self.vertices.clear();
        self.panes.clear();
        self.flats.clear();
        self.flat_count = 0;
        self.cuts.clear();
        self.is_moving = false;
        let window = Rect::new(0.0, 0.0, width as f64, height as f64);
        self.add(drawing, &Around::new(window), clock);
        self.flatten_fades(&is_opaque);
        self.finish(&is_opaque, &mut has);
    }

    fn finish(&mut self, is_opaque: &impl Fn(u64) -> bool, has: &mut impl FnMut(Sort) -> bool) {
        for flat in &mut self.flats {
            flat.frame.finish(is_opaque, has);
        }
        self.batch(is_opaque, has);
        for (part, quads, mut vertices) in std::mem::take(&mut self.cut_out) {
            let first = self.vertices.len() / 4;
            self.vertices.append(&mut vertices);
            let batches = join(&quads, &self.vertices, first, f64::INFINITY);
            self.cuts.push((part, batches));
        }
    }

    fn add(&mut self, drawing: &Drawing, around: &Around, clock: Clock<'_>) {
        let mut places = Places {
            panes: vec![None; drawing.glasses.len()],
            cuts: vec![None; drawing.cuts.len()],
        };
        let mut next = 0;
        for inner in &drawing.inner {
            self.add_quads(drawing, next..inner.above, around, &mut places);
            next = inner.above;
            let mut stuck = around.stuck;
            let still = match &inner.place {
                Place::Moved(offset) => Still {
                    transform: Affine::translate(*offset),
                    ..Still::AT_REST
                },
                Place::Moving(motion) => {
                    let now = match motion.timeline {
                        Timeline::Time => {
                            let now = clock.of(motion);
                            self.is_moving |= !motion.is_over(now);
                            now
                        }
                        Timeline::Scroll {
                            scroller,
                            is_vertical,
                        } => {
                            let offset = clock.scrolled.get(&scroller).copied();
                            let offset = offset.unwrap_or_default();
                            if is_vertical { offset.y } else { offset.x }
                        }
                    };
                    motion.at(now)
                }
                Place::Scrolled {
                    scroller,
                    at,
                    is_pinned,
                    around: had_stuck,
                } => {
                    let by = clock
                        .scrolled
                        .get(scroller)
                        .map_or(Vec2::ZERO, |now| *now - *at)
                        .round();
                    let by = if *is_pinned {
                        by - (around.stuck_by(*scroller) - *had_stuck)
                    } else {
                        -by
                    };
                    Still {
                        transform: Affine::translate(by),
                        ..Still::AT_REST
                    }
                }
                Place::Stuck {
                    scroller,
                    at,
                    sides,
                    around: had_stuck,
                } => {
                    // Rounded as the content it is in is, for it to stay still against the scroller.
                    let by = clock
                        .scrolled
                        .get(scroller)
                        .map_or(Vec2::ZERO, |now| (*now - *at).round());
                    // What the boxes around it stick by leaves it nearer to where it sticks itself.
                    let outer = around.stuck_by(*scroller);
                    let shift = shift_of(sides, by - (outer - *had_stuck));
                    stuck = Some((*scroller, outer + shift));
                    Still {
                        transform: Affine::translate(shift - shift_of(sides, Vec2::ZERO)),
                        ..Still::AT_REST
                    }
                }
            };
            let cut = self.cut(drawing, inner.cut, around, &mut places);
            let around = Around {
                stuck,
                ..around.within(inner, still, cut)
            };
            if around.hides_all() {
                continue;
            }
            if around.is_turned() || inner.is_flat && around.clip.alpha < 0.999 {
                self.add_flat(&inner.drawing, &around, clock);
            } else {
                self.add(&inner.drawing, &around, clock);
            }
        }
        self.add_quads(drawing, next..drawing.quads.len(), around, &mut places);
    }

    fn add_flat(&mut self, drawing: &Drawing, around: &Around, clock: Clock<'_>) {
        let mut frame = Frame {
            size: self.size,
            flat_count: self.flat_count,
            ..Default::default()
        };
        let is_turned = around.is_turned();
        let mut window = Rect::new(0.0, 0.0, self.size.0, self.size.1);
        if is_turned {
            window = around.transform.inverse().transform_rect_bbox(window);
        }
        let own = Around {
            stuck: around.stuck,
            ..Around::new(window)
        };
        frame.add(drawing, &own, clock);
        self.is_moving |= frame.is_moving;
        let boxes = (0..frame.quads.len()).map(|quad| box_of_quad(&frame.vertices, quad));
        let Some(mut area) = boxes.reduce(|a, b| a.union(b)).map(|area| area.expand()) else {
            return;
        };
        if is_turned {
            // Its sides are only smooth next to clear pixels.
            area = area.inflate(1.0, 1.0);
        }
        let corners = flat_corners(area);
        let placed = if is_turned {
            around.place_turned(&corners)
        } else {
            around.place(&corners)
        };
        let Some(corners) = placed else {
            return;
        };
        let (index, quad) = (frame.flat_count, self.quads.len());
        self.flat_count = index + 1;
        self.vertices.extend(corners);
        self.quads.push(Quad {
            picture: Some(flat_id(index)),
            masks: around.masks_over(&Masks::default()),
            cut: around.cut,
            tint: Some(around.clip.tint),
            ..Default::default()
        });
        self.flats.push(Flat {
            part: Part::whole(area),
            frame,
            index,
            quad,
        });
    }

    /// A mask fades each quad by itself, so where quads overlap in a gradient's fade, those beneath show through.
    /// There they are drawn to a texture that the mask fades as one.
    fn flatten_fades(&mut self, is_opaque: &impl Fn(u64) -> bool) {
        let mut first = 0;
        while first < self.quads.len() {
            first = match self.masked_run(first) {
                Some((mask, end)) if self.flatten_fade(first..end, mask, is_opaque) => end + 1,
                Some((_, end)) => end,
                None => first + 1,
            };
        }
    }

    fn masked_run(&self, first: usize) -> Option<(MaskGradient, usize)> {
        let quads = &self.quads[first..];
        let fading = self.quads[first].masks.iter().filter(|m| m.fade.is_some());
        let runs = fading.map(|mask| {
            let on = quads
                .iter()
                .take_while(|q| q.masks.iter().any(|m| m == mask));
            (*mask, first + on.count())
        });
        runs.max_by_key(|&(_, end)| end)
            .filter(|&(_, end)| end > first + 1)
    }

    fn flatten_fade(
        &mut self,
        run: Range<usize>,
        mask: MaskGradient,
        is_opaque: &impl Fn(u64) -> bool,
    ) -> bool {
        let boxes: Vec<Rect> = run
            .clone()
            .map(|i| box_of_quad(&self.vertices, i))
            .collect();
        let area = boxes.iter().fold(boxes[0], |all, b| all.union(*b));
        let Some((strip, shown)) = mask.split(area) else {
            return false;
        };
        let crossing: Vec<usize> = run
            .clone()
            .filter(|&i| overlap(boxes[i - run.start], strip))
            .collect();
        let is_flattened = |i: usize| self.flats.iter().any(|flat| flat.quad == i);
        let can_move = |i: &usize| {
            let quad = &self.quads[*i];
            quad.glass.is_none() && quad.cut.is_none() && !is_flattened(*i)
        };
        let is_under_glass = self
            .panes
            .iter()
            .any(|pane| run.start < pane.first && pane.first < run.end);
        if !self.overlap_apart(&crossing, strip, is_opaque)
            || !crossing.iter().all(can_move)
            || is_under_glass
        {
            return false;
        }
        let mut faded = Frame {
            size: self.size,
            ..Default::default()
        };
        let to_strip = Around::new(strip);
        for &i in &crossing {
            if let Some(corners) = to_strip.place(self.vertices[i * 4..].first_chunk().unwrap()) {
                faded.vertices.extend(corners);
                let masks = self.quads[i].masks.without(&mask);
                faded.quads.push(Quad {
                    masks,
                    ..self.quads[i]
                });
            }
        }
        let to_shown = Around::new(shown);
        for i in run.clone() {
            self.quads[i].masks = self.quads[i].masks.without(&mask);
            match to_shown.place(self.vertices[i * 4..].first_chunk().unwrap()) {
                Some(corners) => self.vertices[i * 4..i * 4 + 4].copy_from_slice(&corners),
                None => self.hide(i),
            }
        }
        let mut masks = Masks::default();
        masks.add(mask);
        self.insert_flat(run.end, faded, strip.expand(), masks);
        true
    }

    /// Not counting pictures stacked the same size, which `mask_as_one` fades as one. Past a few, some are taken to.
    fn overlap_apart(
        &self,
        quads: &[usize],
        strip: Rect,
        is_opaque: &impl Fn(u64) -> bool,
    ) -> bool {
        if quads.len() > MOST_COMPARED {
            return true;
        }
        let boxes: Vec<Rect> = quads
            .iter()
            .map(|&i| box_of_quad(&self.vertices, i).intersect(strip))
            .collect();
        let is_one_stack = |below: usize, above: usize| {
            (below..above)
                .all(|i| self.is_stacked(i) && self.quads[i + 1].picture.is_some_and(is_opaque))
        };
        (0..quads.len()).any(|n| {
            (n + 1..quads.len())
                .any(|m| overlap(boxes[n], boxes[m]) && !is_one_stack(quads[n], quads[m]))
        })
    }

    fn insert_flat(&mut self, at: usize, frame: Frame, area: Rect, masks: Masks) {
        let index = self.flat_count;
        self.flat_count += 1;
        self.vertices.splice(at * 4..at * 4, flat_corners(area));
        self.quads.insert(
            at,
            Quad {
                picture: Some(flat_id(index)),
                masks,
                ..Default::default()
            },
        );
        for pane in &mut self.panes {
            pane.first += (pane.first >= at) as usize;
        }
        for flat in &mut self.flats {
            flat.quad += (flat.quad >= at) as usize;
        }
        let part = Part::whole(area);
        self.flats.push(Flat {
            part,
            frame,
            index,
            quad: at,
        });
    }

    fn add_quads(
        &mut self,
        drawing: &Drawing,
        range: Range<usize>,
        around: &Around,
        places: &mut Places,
    ) {
        for i in range {
            let corners = drawing.vertices[i * 4..].first_chunk().unwrap();
            let Some(corners) = around.place(corners) else {
                continue;
            };
            let quad = &drawing.quads[i];
            let pane = quad.glass.map(|i| {
                let i = i as usize;
                *places.panes[i].get_or_insert_with(|| {
                    let pane = around.pane(&drawing.glasses[i], self.quads.len());
                    self.panes.push(pane);
                    (self.panes.len() - 1) as u16
                })
            });
            let cut = self.cut(drawing, quad.cut, around, places);
            self.vertices.extend(corners);
            self.quads.push(Quad {
                picture: quad.picture,
                masks: around.masks_over(&quad.masks),
                glass: pane,
                cut,
                tint: quad.tint.map(|tint| around.clip.tint.after(&tint)),
                under: None,
            });
        }
    }

    fn cut(
        &mut self,
        drawing: &Drawing,
        index: Option<u16>,
        around: &Around,
        places: &mut Places,
    ) -> Option<u16> {
        let Some(index) = index.map(usize::from) else {
            return around.cut;
        };
        let at = places.cuts[index].get_or_insert_with(|| {
            let cut = &drawing.cuts[index];
            let open = Around {
                transform: around.transform,
                ..Around::new(Rect::new(-1e7, -1e7, 1e7, 1e7))
            };
            let (mut quads, mut vertices) = (Vec::new(), Vec::new());
            for (quad, corners) in cut.quads.iter().zip(cut.vertices.as_chunks::<4>().0) {
                if let Some(corners) = open.place(corners) {
                    let masks = open.masks_over(&quad.masks);
                    quads.push(Quad { masks, ..*quad });
                    vertices.extend(corners);
                }
            }
            let part = Part::sharp(around.rect(cut.area).expand());
            self.cut_out.push((part, quads, vertices));
            (self.cut_out.len() - 1) as u16
        });
        Some(*at)
    }

    /// The quads' draw calls in order, from the last one that hides all before it. One of a single colour
    /// is left for the screen to be cleared to.
    fn batch(&mut self, is_opaque: impl Fn(u64) -> bool, has: impl FnMut(Sort) -> bool) {
        let screen = self.size.0 * self.size.1;
        let hides_everything = |i: usize| {
            let (v, quad) = (&self.vertices[i * 4], &self.quads[i]);
            let solid = match quad.picture {
                Some(id) => v.kind == PICTURE && is_opaque(id),
                None => v.kind == FILL && v.uv[1] == 0.0,
            };
            solid
                && v.color[3] == 255
                && quad.masks.len() == 0
                && quad.cut.is_none()
                && v.radii == [0.0; 4]
                && v.clip[2] == UNCLIPPED
                && area_of(&self.vertices, i) >= screen - 1.0
        };
        let hiding = (0..self.quads.len()).rev().find(|&i| hides_everything(i));
        self.backdrop = hiding
            .filter(|&i| self.quads[i].picture.is_none())
            .map(|i| self.vertices[i * 4].color);
        let first = hiding.unwrap_or(0) + self.backdrop.is_some() as usize;
        self.drop_hidden(first, &is_opaque);
        self.mask_as_one(first, &is_opaque);
        self.pair_up(first, is_opaque, has);
        let shown = first..self.quads.len();
        let covered: f64 = shown.map(|i| area_of(&self.vertices, i)).sum();
        self.overdraw = covered / screen;
        self.batches = join(&self.quads[first..], &self.vertices, first, screen);
    }

    /// Leaves a quad its place but no size, as a batch is a run of quads.
    fn hide(&mut self, quad: usize) {
        let corners = &mut self.vertices[quad * 4..][..4];
        let at = corners[0].pos;
        for corner in corners {
            corner.pos = at;
        }
    }

    /// Takes what a box is filled with from under an opaque picture of the same shape.
    fn drop_hidden(&mut self, first: usize, is_opaque: impl Fn(u64) -> bool) {
        for i in first..self.quads.len().saturating_sub(1) {
            let (below, above) = (&self.quads[i], &self.quads[i + 1]);
            let (corners, over) = self.vertices[i * 4..i * 4 + 8].split_at(4);
            let (fill, picture) = (&corners[0], &over[0]);
            let is_hidden = fill.kind == FILL
                && below.picture.is_none()
                && picture.kind == PICTURE
                && picture.color[3] == 255
                && above.picture.is_some_and(&is_opaque)
                && below.masks == above.masks
                && below.cut == above.cut
                && is_same_shape(outline(corners), outline(over));
            if is_hidden {
                self.hide(i);
            }
        }
    }

    fn is_stacked(&self, quad: usize) -> bool {
        let (below, above) = (&self.quads[quad], &self.quads[quad + 1]);
        let (corners, over) = self.vertices[quad * 4..quad * 4 + 8].split_at(4);
        (corners[0].kind, over[0].kind) == (PICTURE, PICTURE)
            && (below.masks, below.cut) == (above.masks, above.cut)
            && (corners[0].pos, corners[3].pos) == (over[0].pos, over[3].pos)
            && is_same_shape(outline(corners), outline(over))
    }

    /// Tells pictures that lie under others of the same size and masks how much of them those cover. Masked
    /// one by one, a covered picture would show wherever the mask lets something through.
    fn mask_as_one(&mut self, first: usize, is_opaque: impl Fn(u64) -> bool) {
        let mut covered = 0.0;
        for i in (first..self.quads.len().saturating_sub(1)).rev() {
            let (below, above) = (&self.quads[i], &self.quads[i + 1]);
            let over = &self.vertices[i * 4 + 4];
            let is_stacked = self.is_stacked(i)
                && (below.masks.len() > 0 || below.cut.is_some())
                && above.picture.is_some_and(&is_opaque);
            covered = if is_stacked {
                1.0 - (1.0 - covered) * (1.0 - over.color[3] as f32 / 255.0)
            } else {
                0.0
            };
            if covered > 0.0 {
                for corner in &mut self.vertices[i * 4..i * 4 + 4] {
                    corner.blur[1] = -covered;
                }
            }
        }
        for i in first..self.quads.len() {
            let v = &self.vertices[i * 4];
            if v.kind == PICTURE && v.blur[1] == -1.0 {
                self.hide(i);
            }
        }
    }

    /// Has a picture drawn along with the opaque one beneath it, which would fill the same pixels twice.
    fn pair_up(
        &mut self,
        first: usize,
        is_opaque: impl Fn(u64) -> bool,
        mut has: impl FnMut(Sort) -> bool,
    ) {
        let large = self.size.0 * self.size.1 * LARGE;
        for i in (first..self.quads.len().saturating_sub(1)).rev() {
            let (below, above) = (&self.quads[i], &self.quads[i + 1]);
            let [a, _, _, d, over_a, _, _, over_d] = &self.vertices[i * 4..i * 4 + 8] else {
                unreachable!()
            };
            let are_pair = self.is_stacked(i)
                && a.color[3] == 255
                && below.picture.is_some_and(&is_opaque)
                && (a.is_sampled() && over_a.is_sampled())
                && below.tint == above.tint
                && above.under.is_none()
                && area_of(&self.vertices, i) > large;
            let Some(picture) = below.picture.filter(|_| are_pair) else {
                continue;
            };
            let scale = [0, 1].map(|k| (d.uv[k] - a.uv[k]) / (over_d.uv[k] - over_a.uv[k]));
            let added = [0, 1].map(|k| a.uv[k] - over_a.uv[k] * scale[k]);
            let from_upper = [scale[0], scale[1], added[0], added[1]];
            let under = Some(Under {
                picture,
                from_upper,
            });
            let pair = Quad { under, ..*above };
            if Sort::of(&self.vertices[i * 4 + 4..], &pair).is_some_and(&mut has) {
                self.quads[i + 1] = pair;
                self.hide(i);
            }
        }
    }

    /// Adds a quad that is in no batch, to clear the frame with, and says which it is.
    pub fn add_hole(&mut self, hole: &Hole) -> usize {
        let Hole {
            left,
            top,
            width,
            height,
            ..
        } = *hole;
        let [width, height] = [width, height].map(|v| v / 2.0);
        let corner = Vertex {
            color: [255; 4],
            kind: FILL,
            shape: [left + width, top + height, width, height],
            radii: hole.radii,
            clip: [0.0, 0.0, UNCLIPPED, UNCLIPPED],
            ..Default::default()
        };
        let first = self.vertices.len() / 4;
        for (x, y) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let [middle_x, middle_y, ..] = corner.shape;
            self.vertices.push(Vertex {
                pos: [middle_x + (width + 0.5) * x, middle_y + (height + 0.5) * y],
                uv: [0.5, 0.0],
                ..corner
            });
        }
        first
    }
}

fn flat_corners(area: Rect) -> [Vertex; 4] {
    let (clip, clip_radii) = placed(None);
    let corner = |x: f64, y: f64| Vertex {
        pos: [x as f32, y as f32],
        uv: [(x > area.x0) as u8 as f32, (y > area.y0) as u8 as f32],
        color: [255; 4],
        kind: PICTURE,
        shape: centre(area),
        clip,
        clip_radii,
        ..Default::default()
    };
    [
        corner(area.x0, area.y0),
        corner(area.x1, area.y0),
        corner(area.x0, area.y1),
        corner(area.x1, area.y1),
    ]
}

fn box_of_quad(vertices: &[Vertex], quad: usize) -> Rect {
    bounds(&vertices[quad * 4..][..4])
}

pub fn bounds(corners: &[Vertex]) -> Rect {
    let at = |v: &Vertex| Point::new(v.pos[0] as f64, v.pos[1] as f64);
    let across = Rect::from_points(at(&corners[0]), at(&corners[3]));
    across.union_pt(at(&corners[1])).union_pt(at(&corners[2]))
}

fn overlap(a: Rect, b: Rect) -> bool {
    !a.intersect(b).is_zero_area()
}

const MOST_COMPARED: usize = 16;

fn area_of(vertices: &[Vertex], quad: usize) -> f64 {
    let [[x, y], b, c] = [0, 1, 2].map(|i| vertices[quad * 4 + i].pos);
    ((b[0] - x) * (c[1] - y) - (b[1] - y) * (c[0] - x)).abs() as f64
}

/// The box that rounds a quad: its own, or else its clip. Without either, as much of it as is drawn.
fn outline(corners: &[Vertex]) -> ([f32; 4], [f32; 4]) {
    let (v, last) = (&corners[0], &corners[3]);
    if v.radii != [0.0; 4] {
        (v.shape, v.radii)
    } else if v.clip[2] < UNCLIPPED {
        (v.clip, v.clip_radii)
    } else {
        let [left, top, right, bottom] = [v.pos[0], v.pos[1], last.pos[0], last.pos[1]];
        let drawn = Rect::new(left as f64, top as f64, right as f64, bottom as f64);
        (centre(box_of(v.shape).intersect(drawn)), v.radii)
    }
}

fn is_same_shape(a: ([f32; 4], [f32; 4]), b: ([f32; 4], [f32; 4])) -> bool {
    let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.0);
    near(a.0, b.0) && near(a.1, b.1)
}

/// The share of the screen past which a run of quads is worth changing the program for.
const LARGE: f64 = 0.007;

fn join(quads: &[Quad], vertices: &[Vertex], first: usize, screen: f64) -> Vec<Batch> {
    let mut out: Vec<Batch> = Vec::with_capacity(64);
    let corners = |at: usize| &vertices[(first + at) * 4..][..4];
    let sort = |at: usize| Sort::of(corners(at), &quads[at]);
    let mut at = 0;
    while at < quads.len() {
        let mut run = Batch {
            picture: quads[at].picture,
            masks: quads[at].masks,
            sort: sort(at),
            is_opaque: true,
            pane: quads[at].glass,
            cut: quads[at].cut,
            tint: quads[at].tint,
            under: quads[at].under,
            first: (first + at) as u32,
            count: 0,
        };
        let mut area = 0.0;
        while at < quads.len() && run.can_take(&quads[at]) && run.sort == sort(at) {
            run.picture = run.picture.or(quads[at].picture);
            run.tint = run.tint.or(quads[at].tint);
            run.is_opaque &= run.under.is_some() || corners(at)[0].color[3] == 255;
            run.count += 1;
            area += area_of(vertices, first + at);
            at += 1;
        }
        if area <= 0.0 {
            continue;
        }
        run.is_opaque &= run.sort.is_some_and(|sort| sort.is_whole());
        if run.pane.is_none() && area > screen * LARGE {
            out.push(run);
            continue;
        }
        (run.sort, run.is_opaque) = (None, false);
        let last = out.last_mut().filter(|last| {
            last.sort.is_none() && last.is_like(&run) && last.first + last.count == run.first
        });
        match last {
            Some(last) => {
                last.picture = last.picture.or(run.picture);
                last.tint = last.tint.or(run.tint);
                last.count += run.count;
            }
            None => out.push(run),
        }
    }
    out
}

impl Batch {
    fn is_like(&self, other: &Batch) -> bool {
        let is_alike =
            self.masks == other.masks && self.pane == other.pane && self.cut == other.cut;
        is_alike && is_one(self.picture, other.picture) && is_one(self.tint, other.tint)
    }

    fn can_take(&self, quad: &Quad) -> bool {
        let is_alike = self.masks == quad.masks && self.pane == quad.glass && self.cut == quad.cut;
        is_alike
            && self.under == quad.under
            && is_one(self.picture, quad.picture)
            && is_one(self.tint, quad.tint)
    }
}

/// Whether two quads can be drawn with the same texture or tint set.
fn is_one<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
    a.is_none() || b.is_none() || a == b
}
