use crate::atlas::Atlas;
use crate::drawing::{Drawing, PictureUse};
use crate::painted::PaintedPaths;
use crate::painter::Hole;
use crate::ramps::{Ramps, Row};
use crate::scene::Scene;
use kurbo::{Affine, Rect, Vec2};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

/// What carries over from one recording to the next.
#[derive(Default)]
pub struct Memory {
    pub atlas: Atlas,
    pub ramps: Ramps,
    pub painted: PaintedPaths,
    pub views: HashMap<u64, Arc<Drawing>>,
    kept: HashMap<u64, Kept>,
    recording: u64,
    /// How often everything was forgotten, after which the same places hold something else.
    generation: u64,
}

/// A drawing, unclipped, as it was when its content was last drawn.
struct Kept {
    version: u64,
    transform: Affine,
    drawing: Arc<Drawing>,
    used: u64,
}

impl Memory {
    /// For how many recordings a drawing is kept after it was last shown.
    const LIFE: u64 = 1024;

    fn next(&mut self) {
        self.recording += 1;
        // A shortfall is this recording's alone, or every later one starts over.
        (self.atlas.full, self.ramps.full) = (false, false);
        if self.recording.is_multiple_of(256) {
            let now = self.recording;
            self.kept.retain(|_, k| k.used + Self::LIFE > now);
        }
    }

    fn forget(&mut self) {
        self.atlas.clear();
        self.ramps = Ramps::default();
        self.painted = PaintedPaths::default();
        self.views.clear();
        self.kept.clear();
        self.generation += 1;
    }

    pub fn is_full(&self) -> bool {
        self.atlas.full || self.ramps.full
    }

    pub fn keep(&mut self, id: u64, version: u64, transform: Affine, drawing: Arc<Drawing>) {
        let used = self.recording;
        let kept = Kept {
            version,
            transform,
            drawing,
            used,
        };
        self.kept.insert(id, kept);
    }

    /// The drawing kept for `id` if it only has to be moved to look as it would if drawn again, and how far.
    pub fn find(
        &mut self,
        id: u64,
        version: u64,
        transform: Affine,
    ) -> Option<(Arc<Drawing>, Vec2)> {
        let kept = self.kept.get_mut(&id).filter(|k| k.version == version)?;
        if transform.as_coeffs()[..4] != kept.transform.as_coeffs()[..4] {
            return None;
        }
        kept.used = self.recording;
        let moved = transform.translation() - kept.transform.translation();
        Some((kept.drawing.clone(), moved.round()))
    }
}

/// What changed in the textures that the recordings' quads point into.
pub struct Patch {
    pub generation: u64,
    pub atlas_side: usize,
    /// The first row, and all from there to the last that changed.
    pub atlas: Option<(usize, Vec<u8>)>,
    pub ramps: Option<(usize, Vec<Row>)>,
}

/// A page as it was painted once, with what moves in it yet to be put where it is at the time it is shown.
pub struct Recording {
    pub(crate) drawing: Drawing,
    /// When it was painted, in ms. What starts to move then starts when it is first shown.
    pub(crate) time: f64,
    pub(crate) size: (u32, u32),
    pub(crate) hole: Option<Hole>,
    pub(crate) patch: Patch,
    pub(crate) pictures: HashMap<u64, PictureUse>,
    pub(crate) skipped_layers: u32,
    pub(crate) paint_ms: f64,
}

impl Recording {
    pub fn time(&self) -> f64 {
        self.time
    }
}

/// Turns what paints into recordings, all of which a painter has to be given in order.
#[derive(Default)]
pub struct Recorder {
    memory: Memory,
}

impl Recorder {
    /// Forgets what it kept, as another page may have the same ids.
    pub fn start_over(&mut self) {
        self.memory.forget();
    }

    /// Keeps what `paint` paints for `PaintScene::draw_view`. False if there is no room for it.
    pub fn keep_view(
        &mut self,
        view: u64,
        size: (u32, u32),
        paint: impl FnOnce(&mut Scene<'_>),
    ) -> bool {
        let mut scene = Scene::new(&mut self.memory, size);
        paint(&mut scene);
        let (drawing, _) = scene.finish();
        let has_room = !self.memory.is_full();
        if has_room {
            self.memory.views.insert(view, Arc::new(drawing));
        }
        has_room
    }

    pub fn drop_views(&mut self) {
        self.memory.views.clear();
    }

    /// `paint` may be asked to paint twice.
    pub fn record(
        &mut self,
        size: (u32, u32),
        time: f64,
        hole: Option<Hole>,
        mut paint: impl FnMut(&mut Scene<'_>),
    ) -> Recording {
        let started = Instant::now();
        self.memory.next();
        if self.memory.atlas.fit(size) {
            self.memory.forget();
        }
        let mut draw = |memory: &mut Memory| {
            let mut scene = Scene::new(memory, size);
            paint(&mut scene);
            scene.finish()
        };
        let mut drawn = draw(&mut self.memory);
        if self.memory.is_full() {
            self.memory.forget();
            drawn = draw(&mut self.memory);
        }
        while self.memory.atlas.full && self.memory.atlas.grow() {
            self.memory.forget();
            drawn = draw(&mut self.memory);
        }
        let (drawing, skipped_layers) = drawn;
        let mut pictures: HashMap<u64, PictureUse> = HashMap::new();
        drawing.each_picture(&mut |id, picture| {
            let known = pictures.entry(id).or_insert_with(|| picture.clone());
            known.drawn.0 = known.drawn.0.max(picture.drawn.0);
            known.drawn.1 = known.drawn.1.max(picture.drawn.1);
        });
        let window = Rect::new(0.0, 0.0, size.0 as f64, size.1 as f64);
        drawing.each_in_view(window, &mut |id| {
            if let Some(picture) = pictures.get_mut(&id) {
                picture.is_in_view = true;
            }
        });
        Recording {
            drawing,
            time,
            size,
            hole,
            patch: Patch {
                generation: self.memory.generation,
                atlas_side: self.memory.atlas.side(),
                atlas: self.memory.atlas.take_changes(),
                ramps: self.memory.ramps.take_changes(),
            },
            pictures,
            skipped_layers,
            paint_ms: started.elapsed().as_secs_f64() * 1e3,
        }
    }
}
