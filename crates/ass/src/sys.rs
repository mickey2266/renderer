//! The parts of `ass.h` used, from AIOStreams/libass.
#![allow(non_snake_case)]

use std::ffi::{c_char, c_double, c_int, c_longlong, c_void};

pub enum Library {}
pub enum Renderer {}
pub enum Track {}

#[repr(C)]
pub struct Image {
    pub w: c_int,
    pub h: c_int,
    pub stride: c_int,
    pub bitmap: *const u8,
    pub color: u32,
    pub dst_x: c_int,
    pub dst_y: c_int,
    pub next: *const Image,
    pub kind: c_int,
    pub cache_id: u32,
}

#[repr(C)]
pub struct Style {
    pub Name: *const c_char,
    pub FontName: *const c_char,
    pub FontSize: c_double,
    pub PrimaryColour: u32,
    pub SecondaryColour: u32,
    pub OutlineColour: u32,
    pub BackColour: u32,
    pub Bold: c_int,
    pub Italic: c_int,
    pub Underline: c_int,
    pub StrikeOut: c_int,
    pub ScaleX: c_double,
    pub ScaleY: c_double,
    pub Spacing: c_double,
    pub Angle: c_double,
    pub BorderStyle: c_int,
    pub Outline: c_double,
    pub Shadow: c_double,
    pub Alignment: c_int,
    pub MarginL: c_int,
    pub MarginR: c_int,
    pub MarginV: c_int,
    pub Encoding: c_int,
    pub treat_fontname_as_pattern: c_int,
    pub Blur: c_double,
    pub Justify: c_int,
}

/// The system's fonts where libass was built to find them.
pub const FONTPROVIDER_AUTODETECT: c_int = 1;
pub const OVERRIDE_BIT_SELECTIVE_FONT_SCALE: c_int = 1 << 1;
pub const OVERRIDE_BIT_FONT_SIZE_FIELDS: c_int = 1 << 2;
pub const OVERRIDE_BIT_FONT_NAME: c_int = 1 << 3;
pub const OVERRIDE_BIT_COLORS: c_int = 1 << 4;
pub const OVERRIDE_BIT_ATTRIBUTES: c_int = 1 << 5;
pub const OVERRIDE_BIT_BORDER: c_int = 1 << 6;
pub const OVERRIDE_BIT_BLUR: c_int = 1 << 11;

/// The `va_list` goes unread, so its form doesn't matter.
pub type Message = unsafe extern "C" fn(c_int, *const c_char, *mut c_void, *mut c_void);

pub type FontFallback = unsafe extern "C" fn(
    data: *mut c_void,
    family: *const c_char,
    codepoint: u32,
    path: *mut c_char,
    size: usize,
    index: *mut c_int,
) -> c_int;

unsafe extern "C" {
    pub fn ass_library_init() -> *mut Library;
    pub fn ass_library_done(library: *mut Library);
    pub fn ass_set_message_cb(library: *mut Library, message: Message, data: *mut c_void);
    pub fn ass_set_extract_fonts(library: *mut Library, extract: c_int);
    pub fn ass_add_font(
        library: *mut Library,
        name: *const c_char,
        data: *const c_char,
        size: c_int,
    );
    pub fn ass_renderer_init(library: *mut Library) -> *mut Renderer;
    pub fn ass_renderer_done(renderer: *mut Renderer);
    pub fn ass_set_frame_size(renderer: *mut Renderer, w: c_int, h: c_int);
    pub fn ass_set_storage_size(renderer: *mut Renderer, w: c_int, h: c_int);
    pub fn ass_set_margins(
        renderer: *mut Renderer,
        top: c_int,
        bottom: c_int,
        left: c_int,
        right: c_int,
    );
    pub fn ass_set_use_margins(renderer: *mut Renderer, use_margins: c_int);
    pub fn ass_set_font_scale(renderer: *mut Renderer, scale: c_double);
    pub fn ass_set_line_position(renderer: *mut Renderer, position: c_double);
    pub fn ass_set_fonts(
        renderer: *mut Renderer,
        default_font: *const c_char,
        default_family: *const c_char,
        provider: c_int,
        config: *const c_char,
        update: c_int,
    );
    pub fn ass_set_font_fallback(
        renderer: *mut Renderer,
        fallback: Option<FontFallback>,
        data: *mut c_void,
    );
    pub fn ass_set_selective_style_override_enabled(renderer: *mut Renderer, bits: c_int);
    pub fn ass_set_selective_style_override(renderer: *mut Renderer, style: *const Style);
    pub fn ass_set_threads(renderer: *mut Renderer, threads: c_int) -> c_int;
    pub fn ass_set_cache_limits(renderer: *mut Renderer, glyphs: c_int, bitmap_mb: c_int);
    pub fn ass_render_frame(
        renderer: *mut Renderer,
        track: *mut Track,
        now: c_longlong,
        changed: *mut c_int,
    ) -> *const Image;
    pub fn ass_new_track(library: *mut Library) -> *mut Track;
    pub fn ass_free_track(track: *mut Track);
    pub fn ass_process_codec_private(track: *mut Track, data: *const c_char, size: c_int);
    pub fn ass_process_chunk(
        track: *mut Track,
        data: *const c_char,
        size: c_int,
        start: c_longlong,
        duration: c_longlong,
    );
    pub fn ass_read_memory(
        library: *mut Library,
        data: *mut c_char,
        size: usize,
        codepage: *const c_char,
    ) -> *mut Track;
    pub fn ass_prune_events(track: *mut Track, before: c_longlong);
}
