use crate::drawing::{PictureUse, Scrolls, Vertex, bounds};
use crate::frame::{Batch, Clock, Frame, Pane};
use crate::gl::{Texels, bytes_of, fill, is_es2, texture};
use crate::offscreen::{Blurring, Offscreen, Part, View};
#[cfg(feature = "subtitles")]
use crate::pictures::hosted_id;
use crate::pictures::{Blur, Pictures, flat_id, id_of, key_of, premultiplied};
use crate::programs::Programs;
use crate::recorder::{Patch, Recording};
use crate::stand_ins::{StandIn, StandIns};
use crate::tint::Tint;
use crate::{atlas, ramps};
use glow::HasContext;
use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Instant;

/// What pictures may take on the GPU before some are let go.
const PICTURE_BUDGET: usize = 64 << 20;
/// What one frame uploads of pictures, more than which takes a TV's GPU longer than a frame lasts.
const UPLOAD_BUDGET: usize = 4 << 20;

struct GlassParts {
    from: Option<glow::UniformLocation>,
    last: Option<glow::UniformLocation>,
    bend: Option<glow::UniformLocation>,
    colors: Option<glow::UniformLocation>,
    added: Option<glow::UniformLocation>,
}

impl GlassParts {
    unsafe fn new(gl: &glow::Context, program: glow::Program) -> Self {
        let find = |name| unsafe { gl.get_uniform_location(program, name) };
        Self {
            from: find("uFrom"),
            last: find("uLast"),
            bend: find("uBend"),
            colors: find("uColors"),
            added: find("uAdded"),
        }
    }
}

struct Held {
    texture: glow::Texture,
    width: u32,
    blur: Blur,
    is_opaque: bool,
    bytes: usize,
    used: u64,
    /// Drawn here, as subtitles are: never decoded again or let go of.
    is_surface: bool,
    copy_of: u64,
}

#[derive(Default)]
pub struct Fetched {
    pub is_any_new: bool,
    /// Whether some are still being decoded, or would have taken too long.
    pub is_waiting: bool,
}

#[derive(Default, Clone, Debug)]
pub struct FrameStats {
    /// What recording the page took on its own thread.
    pub paint_ms: f64,
    pub place_ms: f64,
    pub submit_ms: f64,
    pub upload_ms: f64,
    pub clear_ms: f64,
    pub quads: usize,
    pub draws: usize,
    pub overdraw: f64,
    pub pictures: usize,
    pub picture_mb: f64,
    pub skipped_layers: u32,
    /// Masks, and what is behind glasses, that had to be drawn again.
    pub redrawn: usize,
    pub is_moving: bool,
}

/// Part of the page that is left clear, in device pixels.
#[derive(Clone)]
pub struct Hole {
    pub left: f32,
    pub top: f32,
    pub width: f32,
    pub height: f32,
    /// Its corners' radii, clockwise from the top left.
    pub radii: [f32; 4],
}

/// The GPU may still be reading the last frames' buffers.
const BUFFERS: usize = 3;
/// The quads that 16-bit indices reach from where a vertex array starts.
const WINDOW: usize = 1 << 14;
/// How many numbers each field of `Vertex` has, with `kind` and `blur` read as one.
const FIELDS: [i32; 8] = [2, 2, 4, 3, 4, 4, 4, 4];

#[derive(Debug)]
struct QuadArray {
    array: glow::VertexArray,
    buffer: glow::Buffer,
    /// The quad its attributes start at.
    start: usize,
}

pub struct Painter {
    gl: glow::Context,
    programs: Programs,
    glass_parts: GlassParts,
    arrays: [QuadArray; BUFFERS],
    indices: glow::Buffer,
    indexed_quads: usize,
    /// For OpenGL ES 2, which lacks 32-bit indices.
    is_short: bool,
    atlas: glow::Texture,
    atlas_side: usize,
    ramps: glow::Texture,
    /// Drawn in place of a picture that isn't there yet.
    blank: glow::Texture,
    pictures: HashMap<u64, Held>,
    stand_ins: StandIns,
    blurring: Blurring,
    behind: Offscreen,
    cuts: Offscreen,
    flats: Offscreen,
    recording: Option<Recording>,
    /// How long after it was painted the recording was first shown, in ms.
    late: f64,
    /// Kept for its memory alone.
    frame: Frame,
    frames: u64,
    /// Of the patches the atlas texture was made for.
    generation: u64,
    /// What the screen is cleared to.
    backdrop: [f32; 4],
    is_see_through: bool,
    #[cfg(feature = "subtitles")]
    subtitles: crate::subtitles::Subtitles,
    #[cfg(feature = "subtitles")]
    surfaces: HashMap<u64, crate::subtitles::Surface>,
}

impl Painter {
    /// `is_see_through` leaves what isn't painted clear, for what is beneath. `cache` keeps compiled programs.
    pub fn new(
        gl: glow::Context,
        is_see_through: bool,
        cache: Option<PathBuf>,
    ) -> Result<Self, String> {
        let driver =
            [glow::VERSION, glow::RENDERER].map(|name| unsafe { gl.get_parameter_string(name) });
        log::info!("{} on {}", driver[0], driver[1]);
        let is_short = is_es2(&gl);
        let extensions = gl.supported_extensions();
        if is_short && !extensions.contains("GL_OES_vertex_array_object") {
            return Err("OpenGL ES 2 without vertex array objects".into());
        }
        // OpenGL ES 2 gives no binaries of programs, which the cache keeps.
        let cache = cache.filter(|_| !is_short);
        unsafe {
            let folder = cache.clone();
            let programs = Programs::new(&gl, cache)?;
            let indices = gl.create_buffer()?;
            let mut arrays = Vec::with_capacity(BUFFERS);
            for _ in 0..BUFFERS {
                arrays.push(QuadArray::new(&gl, indices)?);
            }
            let size = atlas::FIRST_SIDE as u32;
            let atlas = texture(&gl, Texels::Coverage, size, size)?;
            let ramps = texture(&gl, Texels::Rgba, ramps::WIDTH as u32, ramps::ROWS as u32)?;
            let blank = texture(&gl, Texels::Rgba, 1, 1)?;
            fill(&gl, 0, 1, 1, Texels::Rgba, &[0; 4]);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            Ok(Self {
                glass_parts: GlassParts::new(&gl, programs.glass.program),
                programs,
                arrays: arrays.try_into().unwrap(),
                indices,
                indexed_quads: 0,
                is_short,
                atlas,
                atlas_side: atlas::FIRST_SIDE,
                ramps,
                blank,
                pictures: HashMap::new(),
                stand_ins: StandIns::default(),
                blurring: Blurring::new(&gl, folder.as_deref())?,
                behind: Offscreen::default(),
                cuts: Offscreen::default(),
                flats: Offscreen::default(),
                recording: None,
                late: 0.0,
                frame: Frame::default(),
                frames: 0,
                generation: 0,
                backdrop: [0.0; 4],
                is_see_through,
                #[cfg(feature = "subtitles")]
                subtitles: crate::subtitles::Subtitles::new(folder.clone()),
                #[cfg(feature = "subtitles")]
                surfaces: HashMap::new(),
                gl,
            })
        }
    }

    pub fn set_see_through(&mut self, is_see_through: bool) {
        self.is_see_through = is_see_through;
    }

    /// Takes a recording to draw from now on. None may be left out, as each has only what changed since
    /// the last in the textures they share. `now` is when it is first drawn.
    pub fn take(&mut self, recording: Recording, now: f64) {
        unsafe { self.upload_patch(&recording.patch) };
        self.late = now - recording.time;
        self.recording = Some(recording);
    }

    /// Gets the recording's pictures that are decoded by now, or as many as one frame has time for. To be
    /// called before every frame, as it has what isn't shown any more let go of.
    pub fn fetch(&mut self, pictures: &dyn Pictures) -> Fetched {
        self.frames += 1;
        let Some(recording) = self.recording.take() else {
            return Fetched::default();
        };
        let fetched = unsafe { self.upload_pictures(&recording.pictures, pictures) };
        self.recording = Some(recording);
        self.let_go(PICTURE_BUDGET);
        fetched
    }

    /// Does something that would hold up a frame, for the next ones to be drawn faster. Says whether there
    /// was anything to do.
    pub fn work_ahead(&mut self) -> bool {
        unsafe { self.programs.make_wanted(&self.gl) }
    }

    /// Draws the recording as it looks at `now`, on the clock of its motions, with what scrolls where `scrolls`
    /// has it. Nothing without one.
    pub fn draw(&mut self, now: f64, scrolls: &Scrolls) -> Option<FrameStats> {
        let recording = self.recording.take()?;
        let (width, height) = recording.size;
        let mut frame = std::mem::take(&mut self.frame);
        let mut stats = FrameStats {
            paint_ms: recording.paint_ms,
            skipped_layers: recording.skipped_layers,
            ..Default::default()
        };

        let stood_in = unsafe { self.draw_stand_ins(&recording.pictures) };
        let started = Instant::now();
        let clock = Clock {
            now,
            painted: recording.time,
            late: self.late,
            scrolls,
        };
        let (pictures, programs) = (&self.pictures, &mut self.programs);
        let is_opaque = |id| pictures.get(&id).is_some_and(|p| p.is_opaque);
        let has = |sort| programs.ask_for(sort);
        frame.fill(&recording.drawing, recording.size, clock, is_opaque, has);
        let hole = recording.hole.as_ref().map(|hole| frame.add_hole(hole));
        stats.place_ms = started.elapsed().as_secs_f64() * 1e3;
        stats.is_moving = frame.is_moving;
        stats.overdraw = frame.overdraw;
        stats.draws = frame.batches.len();
        stats.quads = frame.vertices.len() / 4;

        let started = Instant::now();
        unsafe {
            stats.redrawn = self.draw_flats(&mut frame);
            let uploading = Instant::now();
            self.upload_quads(&frame.vertices);
            stats.upload_ms = uploading.elapsed().as_secs_f64() * 1e3;
            let empty = [0, 0, 0, if self.is_see_through { 0 } else { 255 }];
            self.backdrop = frame.backdrop.unwrap_or(empty).map(|v| v as f32 / 255.0);
            stats.redrawn += self.draw_cuts(&frame) + self.draw_behind(&frame);
            let clearing = Instant::now();
            self.clear_screen(width, height);
            stats.clear_ms = clearing.elapsed().as_secs_f64() * 1e3;
            self.draw_batches(screen(width, height), &frame.batches, &frame);
            if let Some(quad) = hole {
                self.clear_quad(screen(width, height), quad);
            }
        }
        for i in 0..frame.flat_count {
            self.pictures.remove(&flat_id(i));
        }
        for id in stood_in {
            self.pictures.remove(&id);
        }
        self.stand_ins.let_go(&self.gl, self.frames);
        self.behind.let_go(&self.gl, self.frames);
        self.cuts.let_go(&self.gl, self.frames);
        self.flats.let_go(&self.gl, self.frames);
        stats.submit_ms = started.elapsed().as_secs_f64() * 1e3;
        stats.pictures = self.pictures.len();
        stats.picture_mb = self.held() as f64 / 1e6;
        self.frame = frame;
        self.recording = Some(recording);
        Some(stats)
    }

    /// The screen as last drawn, as RGBA from its bottom row up.
    pub fn read_screen(&self) -> Option<(u32, u32, Vec<u8>)> {
        let (width, height) = self.recording.as_ref()?.size;
        let mut pixels = vec![0; width as usize * height as usize * 4];
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.read_pixels(
                0,
                0,
                width as i32,
                height as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelPackData::Slice(Some(&mut pixels)),
            );
        }
        Some((width, height, pixels))
    }

    fn held(&self) -> usize {
        self.pictures.values().map(|p| p.bytes).sum()
    }

    unsafe fn upload_patch(&mut self, patch: &Patch) {
        let gl = &self.gl;
        unsafe {
            if self.generation != patch.generation {
                self.generation = patch.generation;
                // The GPU may still be drawing a frame with what the old one held.
                let size = patch.atlas_side as u32;
                if let Ok(atlas) = texture(gl, Texels::Coverage, size, size) {
                    gl.delete_texture(std::mem::replace(&mut self.atlas, atlas));
                    self.atlas_side = patch.atlas_side;
                }
            }
            if let Some((from, rows)) = &patch.atlas
                && patch.atlas_side == self.atlas_side
            {
                let side = self.atlas_side;
                let (width, height) = (side as u32, (rows.len() / side) as u32);
                gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
                fill(gl, *from, width, height, Texels::Coverage, rows);
            }
            if let Some((from, rows)) = &patch.ramps {
                let (width, height) = (ramps::WIDTH as u32, rows.len() as u32);
                let rows = rows.as_flattened().as_flattened();
                gl.bind_texture(glow::TEXTURE_2D, Some(self.ramps));
                fill(gl, *from, width, height, Texels::Rgba, rows);
            }
        }
    }
    unsafe fn upload_pictures(
        &mut self,
        wanted: &HashMap<u64, PictureUse>,
        pictures: &dyn Pictures,
    ) -> Fetched {
        let mut uploaded = 0;
        let mut is_waiting = false;
        let (shown, ahead): (Vec<_>, Vec<_>) = wanted.iter().partition(|(_, p)| p.is_in_view);
        for (&id, picture) in shown.into_iter().chain(ahead) {
            if self.is_ready(id, picture) {
                continue;
            }
            // What was asked for last is decoded first, so those painted ahead wait to ask.
            if is_waiting && !picture.is_in_view {
                continue;
            }
            if picture.blur.is_blurred()
                && let Some(copied) = self.copy_for(picture).map(|(_, copy)| copy.blur.sigma)
            {
                let of = id_of(&picture.data);
                let sharp = PictureUse {
                    blur: Blur::NONE,
                    ..picture.clone()
                };
                if copied > picture.blur.sigma && !self.is_ready(of, &sharp) {
                    is_waiting |= unsafe { self.upload(of, &sharp, pictures, &mut uploaded) };
                }
                // A blur first seen now may be one of many on the way to another.
                if self.stand_ins.last_for(of) != Some(id) {
                    is_waiting = true;
                    continue;
                }
            }
            is_waiting |= unsafe { self.upload(id, picture, pictures, &mut uploaded) };
        }
        Fetched {
            is_any_new: uploaded > 0,
            is_waiting,
        }
    }

    fn is_ready(&mut self, id: u64, picture: &PictureUse) -> bool {
        let Some(held) = self.pictures.get_mut(&id) else {
            return false;
        };
        held.used = self.frames;
        // One drawn a good deal larger than it was decoded for is decoded again.
        let needed = picture.drawn.0.min(picture.width);
        let is_large_enough = held.blur.is_blurred() || held.width * 5 / 4 >= needed;
        held.is_surface || held.blur == picture.blur && is_large_enough
    }

    unsafe fn upload(
        &mut self,
        id: u64,
        picture: &PictureUse,
        pictures: &dyn Pictures,
        uploaded: &mut usize,
    ) -> bool {
        let needed = picture.drawn.0.min(picture.width);
        let pixels = needed as usize * picture.drawn.1.min(picture.height) as usize;
        if *uploaded > 0 && *uploaded + pixels * 4 > UPLOAD_BUDGET {
            return true;
        }
        let decoded;
        let own;
        let (width, height, rgba, is_opaque) = match key_of(picture.data.data()) {
            Some(key) => {
                let Some(pixels) = pictures.take(key, picture.drawn, picture.blur) else {
                    return true;
                };
                decoded = pixels;
                (
                    decoded.width,
                    decoded.height,
                    &decoded.rgba[..],
                    decoded.opaque,
                )
            }
            None => {
                own = premultiplied(picture.data.data());
                (picture.width, picture.height, &own[..], false)
            }
        };
        unsafe {
            let Ok(texture) = texture(&self.gl, Texels::Rgba, width, height) else {
                return false;
            };
            fill(&self.gl, 0, width, height, Texels::Rgba, rgba);
            *uploaded += rgba.len();
            let held = Held {
                texture,
                width,
                blur: picture.blur,
                is_opaque,
                bytes: rgba.len(),
                used: self.frames,
                is_surface: false,
                copy_of: id_of(&picture.data),
            };
            if let Some(old) = self.pictures.insert(id, held) {
                self.gl.delete_texture(old.texture);
            }
        }
        false
    }

    /// Blur can be added and not taken away, so the copy nearest below its blur, else the least blurred.
    fn copy_for(&self, picture: &PictureUse) -> Option<(u64, &Held)> {
        if picture.blur.room != [0.0; 2] {
            return None;
        }
        let (of, sigma) = (id_of(&picture.data), picture.blur.sigma);
        let rank = |held: &Held| (held.blur.sigma > sigma, (sigma - held.blur.sigma).abs());
        let copies = self.pictures.iter().filter(|(_, held)| {
            held.copy_of == of && !held.is_surface && held.blur.room == [0.0; 2]
        });
        copies
            .min_by(|(_, a), (_, b)| {
                let (a, b) = (rank(a), rank(b));
                a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))
            })
            .map(|(&id, held)| (id, held))
    }

    unsafe fn draw_stand_ins(&mut self, wanted: &HashMap<u64, PictureUse>) -> Vec<u64> {
        let mut drawn = Vec::new();
        for (&id, picture) in wanted {
            if self.pictures.contains_key(&id) {
                continue;
            }
            let Some((from, copy)) = self.copy_for(picture) else {
                continue;
            };
            let (texture, is_opaque) = (copy.texture, copy.is_opaque);
            let (sigma, copied) = (picture.blur.sigma, copy.blur.sigma);
            // In powers of two, so its size changes only now and then as its blur does.
            let less = (sigma.max(copied) / 2.0).max(1.0).log2().floor().exp2();
            let size =
                [picture.drawn.0, picture.drawn.1].map(|v| ((v as f32 / less) as u32).max(1));
            let stand_in = StandIn {
                id,
                from,
                sigma: (sigma * sigma - copied * copied).max(0.0).sqrt() / less,
                size,
            };
            let of = id_of(&picture.data);
            let (gl, blurring, frames) = (&self.gl, &self.blurring, self.frames);
            let made = unsafe {
                self.stand_ins
                    .draw(gl, blurring, of, stand_in, texture, frames)
            };
            let Some(made) = made else {
                continue;
            };
            if let Some(copy) = self.pictures.get_mut(&from) {
                copy.used = frames;
            }
            let held = Held {
                texture: made,
                width: size[0],
                blur: picture.blur,
                is_opaque,
                bytes: 0,
                used: frames,
                is_surface: true,
                copy_of: of,
            };
            self.pictures.insert(id, held);
            drawn.push(id);
        }
        drawn
    }

    /// Lets go of every picture the last frames didn't draw.
    pub fn trim(&mut self) {
        self.let_go(0);
    }

    /// Past the budget, an old backdrop goes before twenty cards that take as much.
    fn let_go(&mut self, budget: usize) {
        let mut held = self.held();
        while held > budget {
            let weight = |p: &Held| (self.frames - p.used) * p.bytes as u64;
            let heaviest = self
                .pictures
                .iter()
                .filter(|(_, p)| !p.is_surface)
                .max_by_key(|(_, p)| weight(p));
            let Some((&id, _)) = heaviest.filter(|(_, p)| p.used + 2 < self.frames) else {
                return;
            };
            let gone = self.pictures.remove(&id).unwrap();
            held -= gone.bytes;
            unsafe { self.gl.delete_texture(gone.texture) };
        }
    }

    unsafe fn upload_quads(&mut self, vertices: &[Vertex]) {
        let gl = &self.gl;
        let quads = vertices.len() / 4;
        let reached = if self.is_short {
            quads.min(WINDOW)
        } else {
            quads
        };
        unsafe {
            if reached > self.indexed_quads {
                self.indexed_quads = reached.next_power_of_two().max(2048);
                let corners = |q: u32| [0, 1, 2, 2, 1, 3].map(|i| q * 4 + i);
                let list: Vec<u32> = (0..self.indexed_quads as u32).flat_map(corners).collect();
                let short: Vec<u16>;
                let bytes = if self.is_short {
                    short = list.iter().map(|&i| i as u16).collect();
                    bytes_of(&short)
                } else {
                    bytes_of(&list)
                };
                gl.bind_vertex_array(Some(self.arrays[0].array));
                gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(self.indices));
                gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, bytes, glow::STATIC_DRAW);
            }
            let array = &mut self.arrays[self.frames as usize % BUFFERS];
            gl.bind_vertex_array(Some(array.array));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(array.buffer));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes_of(vertices), glow::STREAM_DRAW);
            if array.start != 0 {
                array.point(gl, 0);
            }
            gl.active_texture(glow::TEXTURE1);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.atlas));
            gl.active_texture(glow::TEXTURE2);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.ramps));
            gl.active_texture(glow::TEXTURE0);
        }
    }

    /// Has a texture of each stand for one of the frame's pictures.
    unsafe fn draw_flats(&mut self, frame: &mut Frame) -> usize {
        let mut redrawn = 0;
        for flat in &mut frame.flats {
            let redrawn_inside = unsafe { self.draw_flats(&mut flat.frame) };
            redrawn += redrawn_inside;
            let (i, part, inner) = (flat.index, &flat.part, &flat.frame);
            self.backdrop = inner.backdrop.unwrap_or_default().map(|v| v as f32 / 255.0);
            let [r, g, b, a] = self.backdrop;
            unsafe {
                self.upload_quads(&inner.vertices);
                redrawn += self.draw_cuts(inner) + self.draw_behind(inner);
                let key = self.key_of(part, &inner.batches, &inner.vertices);
                if (self.flats.is_stale(i, key, self.frames) || redrawn_inside > 0)
                    && let Some(view) = self.flats.begin(&self.gl, i, part)
                {
                    self.gl.clear_color(r, g, b, a);
                    self.draw_part(view, &inner.batches, inner);
                    redrawn += 1;
                }
            }
            let Some(place) = self.flats.place(i, part) else {
                continue;
            };
            let held = Held {
                texture: place.texture,
                width: part.area.width() as u32,
                blur: Blur::NONE,
                is_opaque: false,
                bytes: 0,
                used: self.frames,
                is_surface: true,
                copy_of: flat_id(i),
            };
            self.pictures.insert(flat_id(i), held);
            // The texture can be larger.
            let [_, _, across, down] = place.from;
            let filled = [
                part.area.width() as f32 * across,
                part.area.height() as f32 * down,
            ];
            for corner in &mut frame.vertices[flat.quad * 4..][..4] {
                corner.uv = [corner.uv[0] * filled[0], corner.uv[1] * filled[1]];
            }
        }
        redrawn
    }

    unsafe fn draw_cuts(&mut self, frame: &Frame) -> usize {
        let mut redrawn = 0;
        for (i, (part, batches)) in frame.cuts.iter().enumerate() {
            let key = self.key_of(part, batches, &frame.vertices);
            if !self.cuts.is_stale(i, key, self.frames) {
                continue;
            }
            redrawn += 1;
            unsafe {
                let Some(view) = self.cuts.begin(&self.gl, i, part) else {
                    continue;
                };
                self.gl.clear_color(0.0, 0.0, 0.0, 0.0);
                self.draw_part(view, batches, frame);
            }
        }
        redrawn
    }

    unsafe fn draw_part(&mut self, view: View, batches: &[Batch], frame: &Frame) {
        unsafe {
            self.gl
                .viewport(0, 0, view.width as i32, view.height as i32);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
            self.draw_batches(view.transform, batches, frame);
        }
    }

    unsafe fn clear_screen(&self, width: u32, height: u32) {
        unsafe {
            self.gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            self.gl.viewport(0, 0, width as i32, height as i32);
            self.gl.clear(glow::COLOR_BUFFER_BIT);
        }
    }

    /// Draws what is behind each glass to a texture of its own before the screen is drawn at all, as
    /// many GPUs are slow to read back what they are drawing. Says how many had changed.
    unsafe fn draw_behind(&mut self, frame: &Frame) -> usize {
        let mut redrawn = 0;
        let [r, g, b, a] = self.backdrop;
        unsafe { self.gl.clear_color(r, g, b, a) };
        for (i, pane) in frame.panes.iter().enumerate() {
            let batches = &frame.batches;
            let is_shown = batches.iter().any(|b| b.pane == Some(i as u16));
            let count = batches.partition_point(|b| (b.first as usize) < pane.first);
            let (below, part) = (&batches[..count], &pane.behind);
            if !is_shown {
                continue;
            }
            let key = self.key_of(part, below, &frame.vertices);
            if !self.behind.is_stale(i, key, self.frames) {
                continue;
            }
            redrawn += 1;
            unsafe {
                let Some(view) = self.behind.begin(&self.gl, i, part) else {
                    continue;
                };
                self.draw_part(view, below, frame);
                self.behind.blur(&self.gl, &self.blurring, i, part);
            }
        }
        redrawn
    }

    fn key_of(&self, part: &Part, batches: &[Batch], vertices: &[Vertex]) -> u64 {
        let mut key = Key(1);
        let area = part.area;
        let edges = [area.x0, area.y0, area.x1, area.y1].map(|v| v as f32);
        key.add(bytes_of(&[edges]));
        key.add(bytes_of(&[part.blur]));
        key.add(&self.generation.to_le_bytes());
        key.add(bytes_of(&self.backdrop));
        for batch in batches {
            let texture = |id| Some(self.pictures.get(&id)?.texture.0.get());
            let under = batch.under.map(|u| (texture(u.picture), u.from_upper));
            let texture = batch.picture.and_then(texture);
            let behind = batch.pane.map(|i| self.behind.key(i as usize));
            let cut = batch.cut.map(|i| self.cuts.key(i as usize));
            let mut is_new = true;
            for quad in batch.first..batch.first + batch.count {
                let corners = &vertices[quad as usize * 4..][..4];
                if bounds(corners).intersect(area).is_zero_area() {
                    continue;
                }
                if std::mem::take(&mut is_new) {
                    // A stand-in keeps its texture as what it stands in for changes.
                    key.add(&batch.picture.unwrap_or(0).to_le_bytes());
                    key.add(&texture.unwrap_or(0).to_le_bytes());
                    key.add(&behind.unwrap_or(0).to_le_bytes());
                    key.add(&cut.unwrap_or(0).to_le_bytes());
                    key.add(bytes_of(&batch.masks.values()));
                    key.add(bytes_of(batch.tint.unwrap_or(Tint::NONE).rows()));
                    if let Some((texture, from_upper)) = under {
                        key.add(&texture.unwrap_or(0).to_le_bytes());
                        key.add(bytes_of(&from_upper));
                    }
                }
                key.add(bytes_of(corners));
            }
        }
        key.0
    }

    unsafe fn draw_batches(&mut self, view: [f32; 4], batches: &[Batch], frame: &Frame) {
        let gl = &self.gl;
        let array = &mut self.arrays[self.frames as usize % BUFFERS];
        unsafe { gl.bind_vertex_array(Some(array.array)) };
        let (mut drawing, mut masks, mut cut, mut tint) = (None, None, None, None);
        for batch in batches {
            let program = self.programs.of(batch);
            unsafe {
                if drawing != Some(program.program) {
                    (drawing, masks, cut, tint) = (Some(program.program), None, None, None);
                    gl.use_program(Some(program.program));
                    gl.uniform_4_f32_slice(program.view.as_ref(), &view);
                }
                let mut is_opaque = batch.is_opaque;
                if let Some(id) = batch.picture {
                    let held = self.pictures.get(&id);
                    is_opaque &= batch.under.is_some() || held.is_some_and(|p| p.is_opaque);
                    let texture = held.map_or(self.blank, |p| p.texture);
                    gl.bind_texture(glow::TEXTURE_2D, Some(texture));
                }
                if let Some(under) = &batch.under {
                    let held = self.pictures.get(&under.picture);
                    gl.active_texture(glow::TEXTURE5);
                    gl.bind_texture(glow::TEXTURE_2D, held.map(|p| p.texture));
                    gl.active_texture(glow::TEXTURE0);
                    gl.uniform_4_f32_slice(program.from_upper.as_ref(), &under.from_upper);
                }
                if let Some(i) = batch.pane {
                    let i = i as usize;
                    let bends = batch.picture.is_some();
                    let pane = &frame.panes[i];
                    if !show_glass(gl, &self.glass_parts, &self.behind, i, pane, bends) {
                        continue;
                    }
                }
                if cut != Some(batch.cut) {
                    cut = Some(batch.cut);
                    let cut = batch.cut.map(|i| i as usize);
                    let place = cut.and_then(|i| self.cuts.place(i, &frame.cuts[i].0));
                    gl.uniform_1_i32(program.is_cut.as_ref(), place.is_some() as i32);
                    if let Some(place) = place {
                        gl.active_texture(glow::TEXTURE4);
                        gl.bind_texture(glow::TEXTURE_2D, Some(place.texture));
                        gl.active_texture(glow::TEXTURE0);
                        gl.uniform_4_f32_slice(program.cut_from.as_ref(), &place.from);
                        gl.uniform_2_f32_slice(program.cut_last.as_ref(), &place.last);
                    }
                }
                if masks != Some(batch.masks) {
                    masks = Some(batch.masks);
                    let count = batch.masks.len();
                    gl.uniform_1_i32(program.masks.as_ref(), count as i32);
                    if count > 0 {
                        let values = batch.masks.values();
                        gl.uniform_4_f32_slice(program.mask.as_ref(), values.as_flattened());
                    }
                }
                if tint != Some(batch.tint) {
                    tint = Some(batch.tint);
                    let shown = batch.tint.filter(|tint| *tint != Tint::NONE);
                    gl.uniform_1_i32(program.is_tinted.as_ref(), shown.is_some() as i32);
                    if let Some(tint) = shown {
                        let rows = tint.rows().as_flattened();
                        gl.uniform_4_f32_slice(program.tint.as_ref(), rows);
                    }
                }
                // Blending has the GPU read and draw what is beneath, for nothing here.
                if is_opaque {
                    gl.disable(glow::BLEND);
                }
                let (first, count) = (batch.first as usize, batch.count as usize);
                array.draw(gl, self.is_short, first, count);
                if is_opaque {
                    gl.enable(glow::BLEND);
                }
            }
        }
    }

    unsafe fn clear_quad(&mut self, view: [f32; 4], quad: usize) {
        let (gl, program) = (&self.gl, &self.programs.any);
        let array = &mut self.arrays[self.frames as usize % BUFFERS];
        unsafe {
            gl.use_program(Some(program.program));
            gl.uniform_4_f32_slice(program.view.as_ref(), &view);
            gl.uniform_1_i32(program.masks.as_ref(), 0);
            gl.uniform_1_i32(program.is_cut.as_ref(), 0);
            gl.blend_func(glow::ZERO, glow::ONE_MINUS_SRC_ALPHA);
            array.draw(gl, self.is_short, quad, 1);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
        }
    }
}

#[cfg(feature = "subtitles")]
impl Painter {
    /// Subtitles shown as the picture the host keys `key`, `size` large, until they are closed.
    pub fn open_subtitles(&mut self, key: u64, size: (u32, u32)) {
        let id = hosted_id(key);
        if self.surfaces.get(&id).is_some_and(|s| s.size == size) {
            return;
        }
        self.close_subtitles(key);
        let Ok(surface) = (unsafe { crate::subtitles::Surface::new(&self.gl, size) }) else {
            return;
        };
        let held = Held {
            texture: surface.texture,
            width: size.0,
            blur: Blur::NONE,
            is_opaque: false,
            bytes: size.0 as usize * size.1 as usize * 4,
            used: self.frames,
            is_surface: true,
            copy_of: id,
        };
        self.pictures.insert(id, held);
        self.surfaces.insert(id, surface);
    }

    /// In place of what they showed. `retired` names masks gone for good.
    pub fn show_subtitles(&mut self, key: u64, picture: &subtitles::Picture, retired: &[u64]) {
        if let Some(surface) = self.surfaces.get(&hosted_id(key)) {
            unsafe { self.subtitles.draw(&self.gl, surface, picture, retired) };
        }
    }

    pub fn close_subtitles(&mut self, key: u64) {
        let id = hosted_id(key);
        if let Some(surface) = self.surfaces.remove(&id) {
            self.pictures.remove(&id);
            unsafe { surface.delete(&self.gl) };
        }
    }

    pub fn draw_subtitles_on_gpu(&mut self, on_gpu: bool) {
        unsafe { self.subtitles.set_on_gpu(&self.gl, on_gpu) };
    }
}

/// Where the vertex shader puts pixels for the whole screen, whose rows OpenGL counts from the bottom.
fn screen(width: u32, height: u32) -> [f32; 4] {
    [2.0 / width as f32, -2.0 / height as f32, -1.0, 1.0]
}

unsafe fn show_glass(
    gl: &glow::Context,
    parts: &GlassParts,
    behind: &Offscreen,
    index: usize,
    pane: &Pane,
    bends: bool,
) -> bool {
    let Some(place) = behind.place(index, &pane.behind) else {
        return false;
    };
    let colors: [[f32; 4]; 4] =
        std::array::from_fn(|column| std::array::from_fn(|row| pane.colors[row][column]));
    let added: [f32; 4] = std::array::from_fn(|row| pane.colors[row][4]);
    let bend = if bends { pane.bend } else { 0.0 };
    unsafe {
        gl.active_texture(glow::TEXTURE3);
        gl.bind_texture(glow::TEXTURE_2D, Some(place.texture));
        gl.active_texture(glow::TEXTURE0);
        gl.uniform_4_f32_slice(parts.from.as_ref(), &place.from);
        gl.uniform_2_f32_slice(parts.last.as_ref(), &place.last);
        gl.uniform_1_f32(parts.bend.as_ref(), bend);
        gl.uniform_matrix_4_f32_slice(parts.colors.as_ref(), false, colors.as_flattened());
        gl.uniform_4_f32_slice(parts.added.as_ref(), &added);
    }
    true
}

struct Key(u64);

impl Key {
    fn add(&mut self, bytes: &[u8]) {
        let (words, rest) = bytes.as_chunks::<8>();
        let mut last = [0; 8];
        last[..rest.len()].copy_from_slice(rest);
        for word in words.iter().chain([&last]) {
            let mixed = self.0.rotate_left(5) ^ u64::from_le_bytes(*word);
            self.0 = mixed.wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
}

impl QuadArray {
    unsafe fn new(gl: &glow::Context, indices: glow::Buffer) -> Result<Self, String> {
        unsafe {
            let mut made = Self {
                array: gl.create_vertex_array()?,
                buffer: gl.create_buffer()?,
                start: 0,
            };
            gl.bind_vertex_array(Some(made.array));
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(indices));
            for i in 0..FIELDS.len() {
                gl.enable_vertex_attrib_array(i as u32);
            }
            made.point(gl, 0);
            Ok(made)
        }
    }

    /// Starts the bound array's attributes at a quad.
    unsafe fn point(&mut self, gl: &glow::Context, start: usize) {
        self.start = start;
        let mut offset = (start * 4 * size_of::<Vertex>()) as i32;
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.buffer));
            for (i, size) in FIELDS.into_iter().enumerate() {
                let is_color = i == 2;
                let kind = if is_color {
                    glow::UNSIGNED_BYTE
                } else {
                    glow::FLOAT
                };
                let stride = size_of::<Vertex>() as i32;
                gl.vertex_attrib_pointer_f32(i as u32, size, kind, is_color, stride, offset);
                offset += if is_color { 4 } else { size * 4 };
            }
        }
    }

    /// From the bound array.
    unsafe fn draw(&mut self, gl: &glow::Context, is_short: bool, first: usize, count: usize) {
        unsafe {
            if !is_short {
                let (from, count) = (first as i32 * 24, count as i32 * 6);
                gl.draw_elements(glow::TRIANGLES, count, glow::UNSIGNED_INT, from);
                return;
            }
            let (mut first, mut left) = (first, count);
            while left > 0 {
                let count = left.min(WINDOW);
                if first < self.start || first + count > self.start + WINDOW {
                    self.point(gl, first);
                }
                let from = (first - self.start) as i32 * 12;
                gl.draw_elements(
                    glow::TRIANGLES,
                    count as i32 * 6,
                    glow::UNSIGNED_SHORT,
                    from,
                );
                (first, left) = (first + count, left - count);
            }
        }
    }
}
