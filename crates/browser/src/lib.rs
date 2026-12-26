//! Runs a web app's page: its scripts, requests, storage and frames. What shows it implements [`Screen`]
//! and [`App`], and drives it through the [`Handle`] that [`start`] gives.
mod calls;
#[cfg(any(target_os = "linux", target_vendor = "apple"))]
mod crashes;
mod display;
mod fields;
mod fling;
mod folder;
#[cfg(feature = "inspect")]
mod inspect;
pub mod logs;
mod net;
mod page;
mod pictures;
mod repeats;
mod saved;
mod scrolls;
mod sockets;
#[cfg(feature = "libass")]
mod subtitles;
mod threads;
#[cfg(feature = "libass")]
mod timing;
mod trace;

use document::Pace;
pub use document::{Phase, Pointer, Preferences, Shape};
pub use fields::{Area, Edit, Field, Other};
pub use folder::Folder;
pub use paint::Hole;
use script::Script;
use scrolls::Scrolls;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct Window {
    pub native: *mut c_void,
    /// In Hz.
    pub refresh_rate: f32,
}
unsafe impl Send for Window {}

/// An OpenGL ES 2 or 3 context that can move between windows. Used on one thread alone, the display's.
pub trait Screen: Send {
    /// Makes the context current for a window. Its first call creates it.
    fn attach(&mut self, window: Window) -> Result<(), String>;
    fn detach(&mut self);
    /// Shows the frame, waiting for the display when it is ahead of it.
    fn swap(&mut self);
    /// The frames that showed since it was last asked: how many swaps before the last one theirs was, and how long after
    /// it each showed. None on a screen that can't tell.
    fn shown(&mut self) -> Vec<(u64, Duration)> {
        Vec::new()
    }
    fn gl(&self) -> glow::Context;
}

/// The app's files, by their path from its index.html. Read on the page's thread.
pub trait Files: Send + Sync {
    fn read(&self, path: &str) -> Option<Vec<u8>>;
}

/// Hears from the page, on its thread.
pub trait App: Send {
    /// A message the page posted to its port.
    fn on_message(&self, text: &str);
    /// A link to anywhere but the page.
    fn on_link(&self, url: &str);
    /// The focused text field, after anything about it changes, and none once no field has focus.
    fn on_field(&self, field: Option<&Field>);
    fn on_keyboard(&self, shows: bool);
    /// The menu for the focused field's selection, beside this area, or none. Its choices come back as [`Edit`]s.
    fn on_edit_menu(&self, beside: Option<Area>) {
        let _ = beside;
    }
    /// The page can't be shown, now or any more.
    fn on_failed(&self, reason: &str);
    /// Asks for files, which come to [`Handle::picked`]. `accept` lists the types and endings an `<input>`'s
    /// `accept` names, if any. False where the app has no way to pick files.
    fn on_pick_files(&self, multiple: bool, accept: &str) -> bool {
        let _ = (multiple, accept);
        false
    }
    /// Puts text on the system's clipboard. False where there is none.
    fn on_copy(&self, text: &str) -> bool {
        let _ = text;
        false
    }
    /// Asks for the clipboard's text, which comes to [`Handle::pasted`]. False where there is none.
    fn on_paste(&self) -> bool {
        false
    }
    /// localStorage as JSON, each time the page has saved it.
    fn on_storage(&self, json: &str) {
        let _ = json;
    }
}

/// Only where the page saving in `data` has none of its own.
pub fn restore_storage(data: &Path, json: &str) {
    let path = data.join(page::STORAGE);
    if !path.exists() {
        let _ = calls::save(&path, json);
    }
}

pub struct Picked {
    pub name: String,
    /// Its MIME type, or empty.
    pub kind: String,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy)]
pub enum Fling {
    Chromium,
    UIKit,
}

pub struct Setup {
    pub files: Arc<dyn Files>,
    pub app: Box<dyn App>,
    pub screen: Box<dyn Screen>,
    pub shape: Shape,
    pub pointer: Pointer,
    pub preferences: Preferences,
    pub fling: Fling,
    pub long_press_ms: u32,
    /// The address the page believes it was loaded from.
    pub address: String,
    /// Runs before any script of the page's own.
    pub start_script: String,
    /// The name of the port on `window` through which the page and the app talk.
    pub port: String,
    pub user_agent: String,
    pub language: String,
    /// Where pictures and compiled scripts are kept, which can be emptied, and what the page saves.
    pub cache: PathBuf,
    /// Checked as the app starts.
    pub picture_cache_bytes: u64,
    /// What libass keeps of what it drew, for each subtitle track, or 0 for its own default.
    pub subtitle_cache_mb: i32,
    pub data: PathBuf,
    pub is_see_through: bool,
    /// For the JavaScript engine.
    pub flags: String,
}

pub struct Key {
    /// As `KeyboardEvent.key` names it.
    pub name: String,
    pub code: u32,
    pub is_down: bool,
    pub repeats: u32,
    /// Held with it, as bits: 1 Shift, 2 Control, 4 Alt and 8 Meta.
    pub modifiers: u32,
}

/// In device pixels.
pub struct PointerInput {
    /// Stays the same from its press to its release.
    pub id: u32,
    pub kind: PointerKind,
    pub phase: Phase,
    pub x: f32,
    pub y: f32,
    /// As `PointerEvent.buttons` has them.
    pub buttons: u32,
    pub at: Instant,
}

#[derive(Clone, Copy)]
pub enum PointerKind {
    Mouse,
    Touch,
    Pen,
}

impl PointerKind {
    /// By its place among them, a mouse past their end.
    pub fn nth(place: i32) -> Self {
        match place {
            1 => Self::Touch,
            2 => Self::Pen,
            _ => Self::Mouse,
        }
    }
}

/// In device pixels.
pub struct Wheel {
    pub x: f32,
    pub y: f32,
    pub dx: f32,
    pub dy: f32,
}

type Answer = Box<dyn FnOnce(Script) + Send>;

enum Message {
    Attach(Window),
    /// Answered once the window is no longer drawn on.
    Detach(Sender<()>),
    /// The display is ready for another recording, with when it first showed the last.
    Shown(Pace),
    Resize(Shape),
    KeyboardClosed,
    Key(Key),
    /// With whether it stopped a fling.
    Pointer(PointerInput, bool),
    Wheel(Wheel),
    Scrolled,
    Post(String),
    Cut(Option<Hole>),
    SeeThrough(bool),
    RefreshRate(f32),
    Prefer(Preferences),
    Hidden(bool),
    ScrollToTop,
    Edit(Edit),
    Pasted(Option<String>),
    Fill(Vec<(u32, String)>),
    Picked(Vec<Picked>),
    TrimMemory,
    /// What another thread has for the page with this number.
    Answer(u32, Answer),
    Stop,
}

/// Reaches the page from any thread.
#[derive(Clone)]
pub struct Handle {
    to: Sender<Message>,
    /// The page's number, as one that was loaded before may still be sent answers.
    page: u32,
    ended: Arc<Mutex<Receiver<()>>>,
    scrolls: Arc<Scrolls>,
}

impl Handle {
    fn tell(&self, message: Message) {
        let _ = self.to.send(message);
    }

    fn answer(&self, answer: impl FnOnce(Script) + Send + 'static) {
        self.tell(Message::Answer(self.page, Box::new(answer)));
    }

    pub fn attach(&self, window: Window) {
        self.tell(Message::Attach(window));
    }

    /// Returns once the page has let go of its window.
    pub fn detach(&self) {
        let (done, is_done) = channel();
        self.tell(Message::Detach(done));
        let _ = is_done.recv();
    }

    pub fn resize(&self, shape: Shape) {
        self.tell(Message::Resize(shape));
    }

    /// For a keyboard the shape doesn't cover: the system put it away by itself.
    pub fn keyboard_closed(&self) {
        self.tell(Message::KeyboardClosed);
    }

    pub fn key(&self, key: Key) {
        self.tell(Message::Key(key));
    }

    pub fn pointer(&self, input: PointerInput) {
        let stopped = self.scrolls.input(&input);
        self.tell(Message::Pointer(input, stopped));
    }

    pub fn wheel(&self, wheel: Wheel) {
        self.scrolls.stop();
        self.tell(Message::Wheel(wheel));
    }

    /// Posts a message to the page's port.
    pub fn post(&self, text: String) {
        self.tell(Message::Post(text));
    }

    /// Cuts a hole in what the page draws, or fills it in again.
    pub fn cut(&self, hole: Option<Hole>) {
        self.tell(Message::Cut(hole));
    }

    /// Whether what the page leaves unpainted shows what is beneath.
    pub fn see_through(&self, is_see_through: bool) {
        self.tell(Message::SeeThrough(is_see_through));
    }

    /// In Hz.
    pub fn set_refresh_rate(&self, refresh_rate: f32) {
        self.tell(Message::RefreshRate(refresh_rate));
    }

    pub fn prefer(&self, preferences: Preferences) {
        self.tell(Message::Prefer(preferences));
    }

    /// Out of sight, as in an app in the background. A window detached for a moment is not.
    pub fn set_hidden(&self, is_hidden: bool) {
        self.tell(Message::Hidden(is_hidden));
    }

    pub fn scroll_to_top(&self) {
        self.tell(Message::ScrollToTop);
    }

    pub fn edit(&self, edit: Edit) {
        self.tell(Message::Edit(edit));
    }

    /// The clipboard's text that [`App::on_paste`] asked for, if it had any.
    pub fn pasted(&self, text: Option<String>) {
        self.tell(Message::Pasted(text));
    }

    /// Gives fields of the focused one's form the values autofill picked, by their [`Field::id`]s.
    pub fn fill(&self, values: Vec<(u32, String)>) {
        self.tell(Message::Fill(values));
    }

    /// None when the person picked none.
    pub fn picked(&self, files: Vec<Picked>) {
        self.tell(Message::Picked(files));
    }

    /// Lets go of what can be made again.
    pub fn trim_memory(&self) {
        self.tell(Message::TrimMemory);
    }

    pub fn stop(&self) {
        self.tell(Message::Stop);
    }

    /// Before the process ends, whose exit handlers would pull the JavaScript engine from under the page.
    /// Whether the page and its display thread ended within the wait.
    pub fn stop_and_wait(&self) -> bool {
        self.stop();
        matches!(
            self.ended.lock().unwrap().recv_timeout(STOP_LIMIT),
            Err(RecvTimeoutError::Disconnected)
        )
    }
}

const STOP_LIMIT: Duration = Duration::from_secs(2);

/// Starts the page on a thread of its own. One to a process.
pub fn start(setup: Setup) -> Handle {
    let (to, from) = channel();
    let (end, ended) = channel();
    let handle = Handle {
        to,
        page: 0,
        ended: Arc::new(Mutex::new(ended)),
        scrolls: Arc::new(Scrolls::new(setup.fling)),
    };
    let own = handle.clone();
    std::thread::Builder::new()
        .name("page".into())
        .stack_size(8 << 20)
        .spawn(move || {
            // Hangs up as the thread ends.
            let _end = end;
            page::run(setup, from, own)
        })
        .unwrap();
    handle
}
