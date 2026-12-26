#![cfg(any(target_os = "ios", target_os = "tvos"))]
//! What the app calls, as `apple/renderer.h` declares it.
use browser::logs::{self, LastRun};
use browser::{
    App, Area, Edit, Field, Fling, Folder, Handle, Hole, Key, Phase, Picked, Pointer, PointerInput,
    PointerKind, Preferences, Setup, Shape, Wheel, Window,
};
use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[repr(C)]
enum News {
    Message,
    Link,
    Failed,
    Field,
    NoField,
    Keyboard,
    EditMenu,
    Copy,
    Paste,
    PickFiles,
    Storage,
}

pub type Tell = extern "C" fn(data: *mut c_void, kind: c_int, text: *const c_char, flag: c_int);

#[derive(Clone, Copy)]
struct Host {
    tell: Tell,
    data: *mut c_void,
}

unsafe impl Send for Host {}
unsafe impl Sync for Host {}

impl Host {
    fn tell(&self, news: News, text: &str, flag: bool) {
        let text = CString::new(text).unwrap_or_default();
        (self.tell)(self.data, news as c_int, text.as_ptr(), flag as c_int);
    }
}

impl App for Host {
    fn on_message(&self, text: &str) {
        self.tell(News::Message, text, false);
    }

    fn on_link(&self, url: &str) {
        self.tell(News::Link, url, false);
    }

    fn on_field(&self, field: Option<&Field>) {
        match field {
            Some(field) => self.tell(News::Field, &field.to_json(), false),
            None => self.tell(News::NoField, "", false),
        }
    }

    fn on_keyboard(&self, shows: bool) {
        self.tell(News::Keyboard, "", shows);
    }

    fn on_edit_menu(&self, beside: Option<Area>) {
        let area = beside.map(|a| format!("{} {} {} {}", a.left, a.top, a.width, a.height));
        self.tell(News::EditMenu, area.as_deref().unwrap_or_default(), false);
    }

    fn on_failed(&self, reason: &str) {
        self.tell(News::Failed, reason, false);
    }

    fn on_pick_files(&self, multiple: bool, accept: &str) -> bool {
        if cfg!(target_os = "tvos") {
            return false;
        }
        self.tell(News::PickFiles, accept, multiple);
        true
    }

    fn on_copy(&self, text: &str) -> bool {
        if cfg!(target_os = "tvos") {
            return false;
        }
        self.tell(News::Copy, text, false);
        true
    }

    fn on_paste(&self) -> bool {
        if cfg!(target_os = "tvos") {
            return false;
        }
        self.tell(News::Paste, "", false);
        true
    }

    fn on_storage(&self, json: &str) {
        if cfg!(target_os = "tvos") {
            self.tell(News::Storage, json, false);
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ShownFrame {
    ago: u64,
    after: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Screen {
    data: *mut c_void,
    attach: extern "C" fn(*mut c_void) -> *const c_char,
    detach: extern "C" fn(*mut c_void),
    swap: extern "C" fn(*mut c_void),
    shown: extern "C" fn(*mut c_void, *mut ShownFrame, c_int) -> c_int,
    function: extern "C" fn(*mut c_void, *const c_char) -> *const c_void,
}

unsafe impl Send for Screen {}

impl browser::Screen for Screen {
    fn attach(&mut self, _window: Window) -> Result<(), String> {
        let problem = (self.attach)(self.data);
        if problem.is_null() {
            Ok(())
        } else {
            Err(text(problem))
        }
    }

    fn detach(&mut self) {
        (self.detach)(self.data);
    }

    fn swap(&mut self) {
        (self.swap)(self.data);
    }

    fn shown(&mut self) -> Vec<(u64, Duration)> {
        let mut frames = [ShownFrame::default(); 16];
        let count = (self.shown)(self.data, frames.as_mut_ptr(), frames.len() as c_int);
        let frames = frames.iter().take(count.max(0) as usize);
        frames
            .map(|f| (f.ago, Duration::from_secs_f64(f.after.clamp(0.0, 10.0))))
            .collect()
    }

    fn gl(&self) -> glow::Context {
        unsafe {
            glow::Context::from_loader_function(|name| {
                let name = CString::new(name).unwrap();
                (self.function)(self.data, name.as_ptr())
            })
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct PageShape {
    width: u32,
    height: u32,
    scale: f32,
    insets: [f32; 4],
    keyboard: f32,
}

impl From<PageShape> for Shape {
    fn from(own: PageShape) -> Self {
        Self {
            size: (own.width, own.height),
            scale: own.scale,
            insets: own.insets,
            keyboard: own.keyboard,
        }
    }
}

#[repr(C)]
pub struct Start {
    folder: *const c_char,
    address: *const c_char,
    start_script: *const c_char,
    port: *const c_char,
    user_agent: *const c_char,
    language: *const c_char,
    cache: *const c_char,
    data: *const c_char,
    kept_storage: *const c_char,
    shape: PageShape,
    pointer: c_int,
    is_inspectable: bool,
    is_see_through: bool,
    reduced_motion: bool,
    more_contrast: bool,
    screen: Screen,
}

pub struct Running {
    page: Handle,
}

fn text(from: *const c_char) -> String {
    if from.is_null() {
        return String::new();
    }
    unsafe { CStr::from_ptr(from) }
        .to_string_lossy()
        .into_owned()
}

pub type Sink = extern "C" fn(level: c_int, line: *const c_char);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_log_to(folder: *const c_char, sink: Sink) -> *const c_char {
    static CRASH: OnceLock<Option<CString>> = OnceLock::new();
    let crash = CRASH.get_or_init(|| {
        let folder = (!folder.is_null()).then(|| PathBuf::from(text(folder)));
        let last = folder.as_deref().map(LastRun::take);
        let file = folder.map(|folder| folder.join(logs::FILE));
        let sink = move |level: log::Level, line: &str| {
            let line = CString::new(line).unwrap_or_default();
            sink(level as usize as c_int, line.as_ptr());
        };
        logs::start(file.as_deref(), Box::new(sink));
        let report = last.filter(|last| last.cause().is_some())?.report();
        CString::new(report.to_string()).ok()
    });
    crash.as_ref().map_or(null(), |crash| crash.as_ptr())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_start(
    start: &Start,
    tell: Tell,
    data: *mut c_void,
) -> *mut Running {
    let host = Host { tell, data };
    let saved = PathBuf::from(text(start.data));
    if !start.kept_storage.is_null() {
        browser::restore_storage(&saved, &text(start.kept_storage));
    }
    let page = browser::start(Setup {
        files: Arc::new(Folder(PathBuf::from(text(start.folder)))),
        app: Box::new(host),
        screen: Box::new(start.screen),
        shape: start.shape.into(),
        pointer: match start.pointer {
            1 => Pointer::Coarse,
            2 => Pointer::Fine,
            _ => Pointer::None,
        },
        preferences: Preferences {
            reduced_motion: start.reduced_motion,
            more_contrast: start.more_contrast,
        },
        fling: Fling::UIKit,
        long_press_ms: 500,
        address: text(start.address),
        start_script: text(start.start_script),
        port: text(start.port),
        user_agent: text(start.user_agent),
        language: text(start.language),
        cache: PathBuf::from(text(start.cache)),
        picture_cache_bytes: 128 << 20,
        subtitle_cache_mb: 0,
        data: saved,
        is_see_through: start.is_see_through,
        flags: if start.is_inspectable {
            "--inspectable"
        } else {
            ""
        }
        .into(),
    });
    Box::into_raw(Box::new(Running { page }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_attach(running: &Running, refresh_rate: f32) {
    running.page.attach(Window {
        native: null_mut(),
        refresh_rate,
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_refresh_rate(running: &Running, refresh_rate: f32) {
    running.page.set_refresh_rate(refresh_rate);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_detach(running: &Running) {
    running.page.detach();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_resize(running: &Running, shape: PageShape) {
    running.page.resize(shape.into());
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "C" fn renderer_pointer(
    running: &Running,
    id: u32,
    kind: c_int,
    phase: c_int,
    x: f32,
    y: f32,
    buttons: u32,
    age: f32,
) {
    running.page.pointer(PointerInput {
        id,
        kind: PointerKind::nth(kind),
        phase: Phase::nth(phase),
        x,
        y,
        buttons,
        at: Instant::now() - Duration::from_secs_f32(age.max(0.0)),
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_wheel(running: &Running, x: f32, y: f32, dx: f32, dy: f32) {
    running.page.wheel(Wheel { x, y, dx, dy });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_key(
    running: &Running,
    name: *const c_char,
    code: u32,
    is_down: bool,
    repeats: u32,
    modifiers: u32,
) {
    running.page.key(Key {
        name: text(name),
        code,
        is_down,
        repeats,
        modifiers,
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_post(running: &Running, message: *const c_char) {
    running.page.post(text(message));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_edit(
    running: &Running,
    kind: c_int,
    a: u32,
    b: u32,
    value: *const c_char,
) {
    let edit = match kind {
        0 => Edit::Insert(text(value)),
        1 => Edit::Compose(text(value), a),
        2 => Edit::EndCompose,
        3 => Edit::DeleteAround(a, b),
        4 => Edit::Select(a, b),
        5 => Edit::Replace(a, b, text(value)),
        6 => Edit::SetText(text(value)),
        7 => Edit::Copy,
        8 => Edit::Cut,
        9 => Edit::Paste(text(value)),
        10 => Edit::SelectAll,
        11 => Edit::Action,
        _ => return,
    };
    running.page.edit(edit);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_pasted(running: &Running, value: *const c_char) {
    running.page.pasted((!value.is_null()).then(|| text(value)));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_picked(
    running: &Running,
    count: u32,
    names: *const *const c_char,
    types: *const *const c_char,
    bytes: *const *const u8,
    lengths: *const u64,
) {
    let count = count as usize;
    let files = (0..count)
        .map(|i| unsafe {
            let (data, length) = (*bytes.add(i), *lengths.add(i) as usize);
            Picked {
                name: text(*names.add(i)),
                kind: text(*types.add(i)),
                bytes: std::slice::from_raw_parts(data, length).to_vec(),
            }
        })
        .collect();
    running.page.picked(files);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_see_through(running: &Running, is_see_through: bool) {
    running.page.see_through(is_see_through);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_cut(
    running: &Running,
    left: f32,
    top: f32,
    width: f32,
    height: f32,
    top_radius: f32,
    bottom_radius: f32,
) {
    let hole = Hole {
        left,
        top,
        width,
        height,
        radii: [top_radius, top_radius, bottom_radius, bottom_radius],
    };
    running.page.cut((width > 0.0).then_some(hole));
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_prefer(
    running: &Running,
    reduced_motion: bool,
    more_contrast: bool,
) {
    running.page.prefer(Preferences {
        reduced_motion,
        more_contrast,
    });
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_scroll_to_top(running: &Running) {
    running.page.scroll_to_top();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_keyboard_closed(running: &Running) {
    running.page.keyboard_closed();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_hidden(running: &Running, is_hidden: bool) {
    running.page.set_hidden(is_hidden);
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_trim_memory(running: &Running) {
    running.page.trim_memory();
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn renderer_stop(running: *mut Running) {
    let running = unsafe { Box::from_raw(running) };
    running.page.stop_and_wait();
}
