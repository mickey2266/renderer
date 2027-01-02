//! libass from AIOStreams/libass, as the libs repo builds it.

mod sys;

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::ptr::{self, NonNull};

/// The file of a font with a character and the face's index in it, given the family asked for.
pub type Fallback = dyn Fn(&str, char) -> Option<(PathBuf, u32)> + Send + Sync;

/// Laid out by libass, one mask over the frame each.
pub struct Image<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: usize,
    pub bitmap: &'a [u8],
    /// RGBA, the alpha counting transparency.
    pub color: u32,
    pub x: i32,
    pub y: i32,
    /// The same for the same bitmap rendered again, or 0.
    pub cache_id: u32,
}

/// How a script's own styles give way to the user's.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Override {
    None,
    /// Only scaled to the user's size.
    Scale,
    /// The user's font, size, colours, bold and border in place of the script's, whose styles lose their italics too.
    /// Tags in the lines still apply.
    Force,
}

/// The user's look, applied as `Override` says; colours as libass takes them.
#[derive(Clone, PartialEq, Debug)]
pub struct Style {
    /// A family of a font libass has; empty for its default.
    pub font: String,
    pub color: u32,
    pub outline_color: u32,
    pub back_color: u32,
    pub outline: f64,
    pub shadow: f64,
    pub border_style: i32,
    pub bold: bool,
}

#[derive(Clone, PartialEq, Default)]
struct Settings {
    frame: (i32, i32),
    storage: (i32, i32),
    sides: i32,
    font_scale: f64,
    line_position: f64,
    style: Option<(Override, Style)>,
    threads: i32,
    cache_mb: i32,
}

/// A library, its renderer and one track, all used on one thread.
pub struct Ass {
    library: NonNull<sys::Library>,
    renderer: NonNull<sys::Renderer>,
    track: Option<NonNull<sys::Track>>,
    default_font: Option<CString>,
    // Boxed again for a thin pointer that libass can hold.
    fallback: Option<Box<Box<Fallback>>>,
    settings: Settings,
}

// libass keeps no thread's state; the owner uses it from one at a time.
unsafe impl Send for Ass {}

unsafe extern "C" fn quiet(_: c_int, _: *const c_char, _: *mut c_void, _: *mut c_void) {}

unsafe extern "C" fn find_fallback(
    data: *mut c_void,
    family: *const c_char,
    codepoint: u32,
    path: *mut c_char,
    size: usize,
    index: *mut c_int,
) -> c_int {
    let fallback = unsafe { &*data.cast::<Box<Fallback>>() };
    let family = unsafe { CStr::from_ptr(family) }
        .to_str()
        .unwrap_or_default();
    let Some((file, face)) = char::from_u32(codepoint).and_then(|ch| fallback(family, ch)) else {
        return 0;
    };
    let Ok(file) = CString::new(file.into_os_string().into_encoded_bytes()) else {
        return 0;
    };
    let file = file.as_bytes_with_nul();
    if file.len() > size {
        return 0;
    }
    unsafe {
        ptr::copy_nonoverlapping(file.as_ptr(), path.cast::<u8>(), file.len());
        *index = face as c_int;
    }
    1
}

impl Ass {
    /// `default_font` is drawn where neither a script's fonts nor `fallback`'s have a character.
    pub fn new(default_font: Option<&str>, fallback: Option<Box<Fallback>>) -> Option<Self> {
        unsafe {
            let library = NonNull::new(sys::ass_library_init())?;
            sys::ass_set_message_cb(library.as_ptr(), quiet, ptr::null_mut());
            sys::ass_set_extract_fonts(library.as_ptr(), 1);
            let Some(renderer) = NonNull::new(sys::ass_renderer_init(library.as_ptr())) else {
                sys::ass_library_done(library.as_ptr());
                return None;
            };
            let mut ass = Self {
                library,
                renderer,
                track: None,
                default_font: default_font.and_then(|font| CString::new(font).ok()),
                fallback: fallback.map(Box::new),
                settings: Settings {
                    font_scale: 1.0,
                    ..Default::default()
                },
            };
            ass.start();
            Some(ass)
        }
    }

    /// Fonts and every setting for a new renderer.
    fn start(&mut self) {
        let font = self
            .default_font
            .as_ref()
            .map_or(ptr::null(), |f| f.as_ptr());
        if let Some(fallback) = &self.fallback {
            let data = ptr::from_ref::<Box<Fallback>>(fallback).cast_mut().cast();
            unsafe {
                sys::ass_set_font_fallback(self.renderer.as_ptr(), Some(find_fallback), data)
            };
        }
        unsafe {
            sys::ass_set_fonts(
                self.renderer.as_ptr(),
                font,
                c"sans-serif".as_ptr(),
                sys::FONTPROVIDER_AUTODETECT,
                ptr::null(),
                1,
            )
        };
        self.apply(&Settings::default());
    }

    /// libass keeps the font it picked for each name, so a font added later needs a new renderer.
    pub fn add_fonts<'a>(&mut self, fonts: impl IntoIterator<Item = (&'a str, &'a [u8])>) {
        let mut added = false;
        for (name, data) in fonts {
            let Ok(name) = CString::new(name) else {
                continue;
            };
            unsafe {
                sys::ass_add_font(
                    self.library.as_ptr(),
                    name.as_ptr(),
                    data.as_ptr().cast(),
                    data.len() as c_int,
                )
            };
            added = true;
        }
        if !added {
            return;
        }
        unsafe {
            let Some(renderer) = NonNull::new(sys::ass_renderer_init(self.library.as_ptr())) else {
                return;
            };
            sys::ass_renderer_done(std::mem::replace(&mut self.renderer, renderer).as_ptr());
        }
        self.start();
    }

    /// A track from its header, whose events come one at a time as `add_event`s.
    pub fn open(&mut self, header: &[u8]) {
        self.close();
        let Some(track) = NonNull::new(unsafe { sys::ass_new_track(self.library.as_ptr()) }) else {
            return;
        };
        // Some muxers end the header with a NUL.
        let header = header.strip_suffix(&[0]).unwrap_or(header);
        unsafe {
            sys::ass_process_codec_private(
                track.as_ptr(),
                header.as_ptr().cast(),
                header.len() as c_int,
            )
        };
        self.track = Some(track);
    }

    /// A whole script, events and all.
    pub fn read(&mut self, script: &[u8]) {
        self.close();
        let mut copy = script.to_vec();
        let track = unsafe {
            sys::ass_read_memory(
                self.library.as_ptr(),
                copy.as_mut_ptr().cast(),
                copy.len(),
                ptr::null(),
            )
        };
        self.track = NonNull::new(track);
    }

    /// One event as Matroska carries it: `ReadOrder, Layer, Style, Name, ..., Text`.
    pub fn add_event(&mut self, line: &[u8], start_ms: i64, duration_ms: i64) {
        let Some(track) = self.track else {
            return;
        };
        unsafe {
            sys::ass_process_chunk(
                track.as_ptr(),
                line.as_ptr().cast(),
                line.len() as c_int,
                start_ms,
                duration_ms,
            )
        };
    }

    /// Lets go of events that ended before `ms`.
    pub fn prune(&mut self, ms: i64) {
        if let Some(track) = self.track {
            unsafe { sys::ass_prune_events(track.as_ptr(), ms) };
        }
    }

    pub fn close(&mut self) {
        if let Some(track) = self.track.take() {
            unsafe { sys::ass_free_track(track.as_ptr()) };
        }
    }

    pub fn set_frame_size(&mut self, width: i32, height: i32) {
        self.set(Settings {
            frame: (width, height),
            ..self.settings.clone()
        });
    }

    /// The video's size, which a script's sizes are relative to.
    pub fn set_storage_size(&mut self, width: i32, height: i32) {
        self.set(Settings {
            storage: (width, height),
            ..self.settings.clone()
        });
    }

    /// How many pixels of the picture lie past each side of the frame, where it is cropped to that. Unplaced lines are
    /// then sized and wrapped to what shows, and placed ones stay with the picture.
    pub fn set_sides(&mut self, sides: i32) {
        self.set(Settings {
            sides,
            ..self.settings.clone()
        });
    }

    pub fn set_font_scale(&mut self, scale: f64) {
        self.set(Settings {
            font_scale: scale,
            ..self.settings.clone()
        });
    }

    /// Percent of the frame from the bottom where unplaced lines sit.
    pub fn set_line_position(&mut self, percent: f64) {
        self.set(Settings {
            line_position: percent,
            ..self.settings.clone()
        });
    }

    pub fn set_style(&mut self, how: Override, style: Style) {
        self.set(Settings {
            style: Some((how, style)),
            ..self.settings.clone()
        });
    }

    /// Threads besides the caller's that render events.
    pub fn set_threads(&mut self, threads: i32) {
        self.set(Settings {
            threads,
            ..self.settings.clone()
        });
    }

    pub fn set_cache_mb(&mut self, mb: i32) {
        self.set(Settings {
            cache_mb: mb,
            ..self.settings.clone()
        });
    }

    fn set(&mut self, settings: Settings) {
        if settings != self.settings {
            let old = std::mem::replace(&mut self.settings, settings);
            self.apply(&old);
        }
    }

    /// What differs from `old`, on the renderer.
    fn apply(&self, old: &Settings) {
        let (renderer, new) = (self.renderer.as_ptr(), &self.settings);
        unsafe {
            if new.frame != old.frame {
                sys::ass_set_frame_size(renderer, new.frame.0, new.frame.1);
            }
            if new.storage != old.storage {
                sys::ass_set_storage_size(renderer, new.storage.0, new.storage.1);
            }
            if new.sides != old.sides {
                sys::ass_set_margins(renderer, 0, 0, -new.sides, -new.sides);
                sys::ass_set_use_margins(renderer, (new.sides != 0) as c_int);
            }
            if new.font_scale != old.font_scale {
                sys::ass_set_font_scale(renderer, new.font_scale);
            }
            if new.line_position != old.line_position {
                sys::ass_set_line_position(renderer, new.line_position);
            }
            if new.threads != old.threads {
                sys::ass_set_threads(renderer, new.threads);
            }
            if new.cache_mb != old.cache_mb {
                sys::ass_set_cache_limits(renderer, 0, new.cache_mb);
            }
            if new.style != old.style
                && let Some((how, style)) = &new.style
            {
                override_style(renderer, *how, style);
            }
        }
    }

    /// The images at `ms`, and whether they differ from the last render's.
    pub fn render(&mut self, ms: i64) -> (Vec<Image<'_>>, bool) {
        let Some(track) = self.track else {
            return (Vec::new(), true);
        };
        let mut changed = 1;
        let mut image = unsafe {
            sys::ass_render_frame(self.renderer.as_ptr(), track.as_ptr(), ms, &mut changed)
        };
        let mut images = Vec::new();
        while let Some(i) = unsafe { image.as_ref() } {
            if i.w > 0 && i.h > 0 {
                // libass promises `stride * (h - 1) + w` bytes.
                let len = i.stride as usize * (i.h as usize - 1) + i.w as usize;
                images.push(Image {
                    width: i.w as u32,
                    height: i.h as u32,
                    stride: i.stride as usize,
                    bitmap: unsafe { std::slice::from_raw_parts(i.bitmap, len) },
                    color: i.color,
                    x: i.dst_x,
                    y: i.dst_y,
                    cache_id: i.cache_id,
                });
            }
            image = i.next;
        }
        (images, changed != 0)
    }
}

/// mpv's defaults in its 720-line units, scaled to the 288 lines text converted to ASS is set at.
unsafe fn override_style(renderer: *mut sys::Renderer, how: Override, style: &Style) {
    let mut bits = match how {
        Override::None => 0,
        _ => sys::OVERRIDE_BIT_SELECTIVE_FONT_SCALE,
    };
    if how == Override::Force {
        bits |= sys::OVERRIDE_BIT_FONT_NAME
            | sys::OVERRIDE_BIT_FONT_SIZE_FIELDS
            | sys::OVERRIDE_BIT_COLORS
            | sys::OVERRIDE_BIT_ATTRIBUTES
            | sys::OVERRIDE_BIT_BORDER
            | sys::OVERRIDE_BIT_BLUR;
    }
    let scale = 288.0 / 720.0;
    let font = CString::new(style.font.as_str())
        .ok()
        .filter(|font| !font.is_empty())
        .unwrap_or_else(|| c"sans-serif".into());
    let style = sys::Style {
        Name: c"".as_ptr(),
        FontName: font.as_ptr(),
        FontSize: 38.0 * scale,
        PrimaryColour: style.color,
        SecondaryColour: style.color,
        OutlineColour: style.outline_color,
        BackColour: style.back_color,
        Bold: style.bold as c_int,
        Italic: 0,
        Underline: 0,
        StrikeOut: 0,
        ScaleX: 1.0,
        ScaleY: 1.0,
        Spacing: 0.0,
        Angle: 0.0,
        BorderStyle: style.border_style,
        Outline: style.outline * scale,
        Shadow: style.shadow * scale,
        Alignment: 2,
        MarginL: (19.0 * scale) as c_int,
        MarginR: (19.0 * scale) as c_int,
        MarginV: (34.0 * scale) as c_int,
        Encoding: 0,
        treat_fontname_as_pattern: 0,
        Blur: 0.0,
        Justify: 0,
    };
    unsafe {
        sys::ass_set_selective_style_override_enabled(renderer, bits);
        sys::ass_set_selective_style_override(renderer, &style);
    }
}

impl Drop for Ass {
    fn drop(&mut self) {
        self.close();
        unsafe {
            sys::ass_renderer_done(self.renderer.as_ptr());
            sys::ass_library_done(self.library.as_ptr());
        }
    }
}
