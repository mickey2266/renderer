use crate::display::{Display, Shot};
use crate::fields::{self, Fields};
use crate::net::{Client, Order, Pool};
use crate::pictures::Pictures;
use crate::saved::{self, Job};
use crate::sockets::{News, Sockets};
use crate::threads::NORMAL;
use crate::trace::section;
use crate::{
    App, Files, Handle, Key, Message, PointerInput, PointerKind, Setup, Wheel, Window, calls,
};
use document::{Document, Next, Phase, Picture, Pointer, Preferences, Resources, Shape};
use image::RgbaImage;
use paint::{FrameStats, Hole, Recorder};
use script::{Arg, Script};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

const HOST: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../dom/dist/host.js"
));

pub(crate) const STORAGE: &str = "storage.json";

/// Tasks run this long before a frame that is waiting gets its turn.
const TURN: Duration = Duration::from_millis(8);
/// Compiled scripts are saved once the page has settled down.
const KEEP_AFTER: Duration = Duration::from_secs(15);

/// `host.numbers[15]`, where the page asks for a frame by a 1.
const WANTS_FRAME: usize = 15;

/// What the page's calls work on.
pub struct Page {
    pub script: Script,
    pub document: Document,
    pub recorder: Recorder,
    pub files: Arc<dyn Files>,
    pub app: Rc<dyn App>,
    pub client: Client,
    pub requests: Pool,
    pub pictures: Pictures,
    pub sockets: Sockets,
    pub saved: Sender<Job>,
    /// Decoded pictures the page reads, by its numbers for them.
    pub bitmaps: HashMap<u32, RgbaImage>,
    /// Scripts waiting to be run, by the page's numbers for them.
    pub scripts: VecDeque<(u32, String)>,
    pub handle: Handle,
    pub storage: PathBuf,
    pub began: Instant,
    pub stats: FrameStats,
    pub is_reloading: bool,
    pub fields: Fields,
    #[cfg(feature = "libass")]
    pub subtitles: crate::subtitles::Layers,
    #[cfg(feature = "libass")]
    pub wake_display: Arc<dyn Fn() + Send + Sync>,
    #[cfg(feature = "inspect")]
    pub reply: String,
}

thread_local! {
    static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
}

impl Page {
    /// Keeps the root and elements in it, outer ones first. False if there is no room.
    pub fn keep_views(&mut self, parts: &[u32]) -> bool {
        let Self {
            document, recorder, ..
        } = self;
        recorder.drop_views();
        document.take_apart(parts);
        let size = document.size();
        let is_kept = parts.iter().all(|part| {
            recorder.keep_view(*part as u64, size, |scene| {
                document.paint_part(*part, scene)
            })
        });
        document.end_views();
        is_kept
    }
}

pub fn with<T>(f: impl FnOnce(&mut Page) -> T) -> T {
    PAGE.with_borrow_mut(|page| f(page.as_mut().unwrap()))
}

struct PageResources {
    files: Arc<dyn Files>,
    pictures: Pictures,
    handle: Handle,
}

impl Resources for PageResources {
    fn picture(&self, name: &str) -> Option<Picture> {
        self.pictures.picture(name)
    }

    fn read(&self, name: &str) -> Option<Vec<u8>> {
        self.pictures.read(name).or_else(|| self.files.read(name))
    }

    fn download(&self, url: String, done: Box<dyn FnOnce(Option<Picture>) + Send>) {
        let (pictures, handle) = (self.pictures.clone(), self.handle.clone());
        self.pictures.fetch(url, move |loaded| {
            let picture = loaded.and_then(|loaded| pictures.picture(&loaded.name));
            handle.answer(move |script| {
                done(picture);
                script.call(c"hostWake", &[]);
            });
        });
    }
}

struct View {
    display: Display,
    shape: Shape,
    preferences: Preferences,
    hole: Option<Hole>,
    is_attached: bool,
    /// Whether the display has taken the last recording.
    is_free: bool,
}

impl View {
    fn attach(&mut self, window: Window) -> Result<(), String> {
        self.display.attach(window)?;
        self.is_attached = true;
        Ok(())
    }

    fn detach(&mut self) {
        self.is_attached = false;
        self.display.detach();
    }

    fn draw(&mut self, now: f64) -> Next {
        let (next, shot) = with(|page| {
            let next = section(c"layout", || page.document.prepare());
            let recording = section(c"record", || {
                let hole = self.hole.clone();
                let document = &mut page.document;
                page.recorder
                    .record(self.shape.size, now, hole, |scene| document.paint(scene))
            });
            page.stats = self.display.stats();
            let scrolls = &page.handle.scrolls;
            let shot = Shot {
                recording,
                began: page.began,
                painted: scrolls.painted(page.document.scroll_places(scrolls.numbers())),
                scale: self.shape.scale,
            };
            (next, shot)
        });
        self.is_free = false;
        self.display.show(shot);
        next
    }
}
/// Runs the page, and again each time it reloads, until it is stopped.
pub fn run(setup: Setup, from: Receiver<Message>, handle: Handle) {
    for folder in [&setup.cache, &setup.data] {
        let _ = std::fs::create_dir_all(folder);
    }
    let app: Rc<dyn App> = setup.app.into();
    let client = Client::new(&setup.user_agent);
    let pictures = Pictures::new(
        &setup.cache,
        setup.picture_cache_bytes,
        setup.shape.size,
        client.clone(),
    );
    #[cfg(feature = "libass")]
    let subtitles = crate::subtitles::Layers::new(setup.subtitle_cache_mb);
    let mut view = View {
        display: Display::new(
            setup.screen,
            pictures.clone(),
            setup.is_see_through,
            setup.cache.join("programs"),
            handle.clone(),
            #[cfg(feature = "libass")]
            subtitles.clone(),
        ),
        shape: setup.shape,
        preferences: setup.preferences,
        hole: None,
        is_attached: false,
        is_free: true,
    };
    let mut recorder = Recorder::default();
    for number in 1.. {
        let Some(script) = Script::new(&setup.flags) else {
            fail(&*app, "the JavaScript engine doesn't start");
            break;
        };
        script.define(calls::ALL.iter().map(|call| call.0), calls::handle);
        let handle = Handle {
            page: number,
            ..handle.clone()
        };
        let news = handle.clone();
        handle.scrolls.start_over();
        let began = Instant::now();
        let resources = Arc::new(PageResources {
            files: setup.files.clone(),
            pictures: pictures.clone(),
            handle: handle.clone(),
        });
        PAGE.set(Some(Page {
            script,
            document: Document::new(
                view.shape,
                setup.pointer,
                view.preferences,
                resources,
                began,
            ),
            recorder,
            files: setup.files.clone(),
            app: app.clone(),
            client: client.clone(),
            requests: Pool::new("requests", 6, NORMAL, Order::Oldest),
            pictures: pictures.clone(),
            sockets: Sockets::new(move |id, what| tell_of_socket(&news, id, what)),
            saved: saved::start(setup.data.join("saved.db")),
            bitmaps: HashMap::new(),
            scripts: VecDeque::new(),
            storage: setup.data.join(STORAGE),
            began,
            stats: FrameStats::default(),
            is_reloading: false,
            fields: Fields::default(),
            #[cfg(feature = "libass")]
            subtitles: subtitles.clone(),
            #[cfg(feature = "libass")]
            wake_display: Arc::new(view.display.waker()),
            #[cfg(feature = "inspect")]
            reply: String::new(),
            handle: handle.clone(),
        }));
        #[cfg(feature = "inspect")]
        crate::inspect::listen(handle);

        let page = Running {
            number,
            script,
            began,
            cache: setup.cache.clone(),
            scale: Cell::new(view.shape.scale),
        };
        let [width, height, scale] = numbers_of(view.shape);
        let pointer = match setup.pointer {
            Pointer::None => 0.0,
            Pointer::Coarse => 1.0,
            Pointer::Fine => 2.0,
        };
        let long_press = setup.long_press_ms as f64;
        script.set_numbers(&[width, height, scale, pointer, long_press]);
        log::info!(
            "loading page {number}, {}, on {}",
            setup.address,
            script::version()
        );
        page.run_script("host.js", HOST);
        page.prefer(view.preferences);
        page.script.call(
            c"hostStart",
            &[
                Arg::Text(&setup.address),
                Arg::Text(&setup.port),
                Arg::Text(&setup.start_script),
                Arg::Text(&setup.user_agent),
                Arg::Text(&setup.language),
            ],
        );
        let end = page.run_until_over(&mut view, &from);
        script.call(c"hostStop", &[]);
        #[cfg(feature = "libass")]
        subtitles.close_all();
        recorder = PAGE.take().unwrap().recorder;
        recorder.start_over();
        script.free();
        if end == End::Stop {
            break;
        }
    }
    view.detach();
    log::info!("stopped");
}

/// The width and height in CSS pixels, and how many device pixels one is.
fn numbers_of(shape: Shape) -> [f64; 3] {
    let (width, height) = shape.page_size();
    let scale = shape.scale as f64;
    [width as f64 / scale, height as f64 / scale, scale]
}

#[derive(PartialEq)]
enum End {
    Stop,
    Reload,
}
struct Running {
    number: u32,
    script: Script,
    began: Instant,
    cache: PathBuf,
    scale: Cell<f32>,
}

impl Running {
    fn run_script(&self, path: &str, code: &[u8]) -> bool {
        let compiled = format!("{}.{}.compiled", path.replace('/', "-"), code.len());
        self.script
            .run(path, code, &self.cache.join(Path::new(&compiled)))
    }

    /// Every piece of the page's own code runs in a call of its own, as its promises run between them.
    fn run_until_over(&self, view: &mut View, from: &Receiver<Message>) -> End {
        let mut wait = Some(0.0);
        let mut is_kept = false;
        loop {
            if with(|page| page.is_reloading) {
                return End::Reload;
            }
            let first = match wait {
                Some(ms) if ms <= 0.0 => from.try_recv().ok(),
                Some(ms) => match from.recv_timeout(Duration::from_secs_f64(ms / 1e3)) {
                    Err(RecvTimeoutError::Disconnected) => return End::Stop,
                    message => message.ok(),
                },
                None => match from.recv() {
                    Ok(message) => Some(message),
                    Err(_) => return End::Stop,
                },
            };
            let mut next = first;
            while let Some(message) = next {
                if !self.take(view, message) {
                    return End::Stop;
                }
                next = from.try_recv().ok();
            }
            self.run_waiting_scripts();
            wait = section(c"tasks", || self.run_tasks());
            let can_draw = view.is_attached && view.is_free;
            if can_draw && self.script.numbers()[WANTS_FRAME] == 1.0 {
                self.frame(view);
                wait = Some(0.0);
                self.script.idle();
            } else if wait != Some(0.0) {
                self.script.idle();
            }
            if !is_kept && self.began.elapsed() > KEEP_AFTER {
                is_kept = true;
                self.script.keep();
            }
        }
    }

    /// False once the page is to stop.
    fn take(&self, view: &mut View, message: Message) -> bool {
        with(|page| page.document.let_time_pass());
        match message {
            Message::Attach(window) => {
                if let Err(reason) = view.attach(window) {
                    with(|page| fail(&*page.app, &reason));
                    return false;
                }
                let (width, height) = view.shape.size;
                log::info!("attached at {width}x{height}");
                self.script.call(c"hostWake", &[]);
            }
            Message::Detach(done) => {
                view.detach();
                log::info!("detached");
                let _ = done.send(());
            }
            Message::Shown(pace) => {
                view.is_free = true;
                if let Some(late) = with(|page| page.document.show(pace)) {
                    self.script.call(c"hostBeganLate", &[Arg::Number(late)]);
                }
            }
            Message::Scrolled => drop(self.script.call(c"hostWake", &[])),
            Message::Resize(shape) => {
                let closed = view.shape.keyboard > 0.0 && shape.keyboard == 0.0;
                view.shape = shape;
                self.scale.set(shape.scale);
                with(|page| page.document.resize(shape));
                let args = numbers_of(shape).map(Arg::Number);
                self.script.call(c"hostResize", &args);
                if closed {
                    self.script.call(c"hostKeyboardClosed", &[]);
                }
            }
            Message::KeyboardClosed => drop(self.script.call(c"hostKeyboardClosed", &[])),
            Message::Key(key) => section(c"key", || self.key(key)),
            Message::Pointer(input) => section(c"pointer", || self.pointer(input)),
            Message::Wheel(wheel) => section(c"pointer", || self.wheel(wheel)),
            Message::Post(text) => drop(self.script.call(c"hostMessage", &[Arg::Text(&text)])),
            Message::Cut(hole) => {
                view.hole = hole;
                self.script.call(c"hostWake", &[]);
            }
            Message::SeeThrough(is_see_through) => view.display.see_through(is_see_through),
            Message::RefreshRate(refresh_rate) => view.display.set_refresh_rate(refresh_rate),
            Message::Hidden(is_hidden) => {
                let hidden = [Arg::Number(is_hidden as u8 as f64)];
                self.script.call(c"hostVisibility", &hidden);
            }
            Message::ScrollToTop => drop(self.script.call(c"hostScrollToTop", &[])),
            Message::Prefer(preferences) => {
                view.preferences = preferences;
                with(|page| page.document.prefer(preferences));
                self.prefer(preferences);
            }
            Message::Edit(edit) => edit.send(&self.script),
            Message::Pasted(text) => {
                let args: Vec<Arg> = text.iter().map(|text| Arg::Text(text)).collect();
                self.script.call(c"hostPasted", &args);
            }
            Message::Fill(values) => {
                let args = values
                    .iter()
                    .flat_map(|(id, text)| [Arg::Number(*id as f64), Arg::Text(text)]);
                self.script.call(c"hostFill", &args.collect::<Vec<_>>());
            }
            Message::Picked(files) => {
                let args = files.iter().flat_map(|file| {
                    [
                        Arg::Text(&file.name),
                        Arg::Text(&file.kind),
                        Arg::Bytes(&file.bytes),
                    ]
                });
                self.script.call(c"hostPicked", &args.collect::<Vec<_>>());
            }
            Message::TrimMemory => {
                log::info!("memory is low");
                self.script.collect_garbage();
                with(|page| page.pictures.trim());
                view.display.trim();
            }
            Message::Answer(page, answer) if page == self.number => {
                section(c"answer", || answer(self.script))
            }
            Message::Answer(..) => {}
            Message::Stop => return false,
        }
        true
    }

    fn prefer(&self, preferences: Preferences) {
        let flags = [preferences.reduced_motion, preferences.more_contrast];
        let args = flags.map(|flag| Arg::Number(flag as u8 as f64));
        self.script.call(c"hostPrefer", &args);
    }

    fn key(&self, key: Key) {
        let args = [
            Arg::Text(&key.name),
            Arg::Number(key.code as f64),
            Arg::Number(key.is_down as u8 as f64),
            Arg::Number(key.repeats as f64),
            Arg::Number(key.modifiers as f64),
        ];
        // The page's own listeners first, then what the key does unless they prevented it.
        if self.script.call(c"hostKey", &args) == Some(1.0) {
            self.script.call(c"hostKeyDefault", &args);
        }
    }

    fn pointer(&self, input: PointerInput) {
        // A finger presses what the screen shows, which may have scrolled on.
        if input.phase == Phase::Down {
            self.catch_up();
        }
        let scale = self.scale.get();
        let (x, y) = (input.x / scale, input.y / scale);
        let target = with(|page| match input.kind {
            PointerKind::Touch => page.document.at_point(x, y),
            _ => page.document.point(input.phase, x, y),
        });
        let kind = match input.kind {
            PointerKind::Mouse => "mouse",
            PointerKind::Touch => "touch",
            PointerKind::Pen => "pen",
        };
        let phase = match input.phase {
            Phase::Down => "down",
            Phase::Move => "move",
            Phase::Up => "up",
            Phase::Cancel => "cancel",
            Phase::Leave => "leave",
        };
        let args = [
            Arg::Number(input.id as f64),
            Arg::Text(kind),
            Arg::Text(phase),
            Arg::Number(x as f64),
            Arg::Number(y as f64),
            Arg::Number(input.buttons as f64),
            Arg::Number(target.unwrap_or(0) as f64),
        ];
        self.script.call(c"hostPointer", &args);
    }

    fn wheel(&self, wheel: Wheel) {
        let scale = self.scale.get();
        let [x, y, dx, dy] = [wheel.x, wheel.y, wheel.dx, wheel.dy].map(|v| v / scale);
        let target = with(|page| page.document.at_point(x, y));
        let args = [x, y, dx, dy, target.unwrap_or(0) as f32].map(|v| Arg::Number(v as f64));
        self.script.call(c"hostWheel", &args);
    }

    fn run_waiting_scripts(&self) {
        while let Some((id, path)) = with(|page| page.scripts.pop_front()) {
            let code = with(|page| page.files.read(&path));
            self.script
                .call(c"hostScriptStart", &[Arg::Number(id as f64)]);
            let ran = code.is_some_and(|code| self.run_script(&path, &code));
            let args = [Arg::Number(id as f64), Arg::Number(ran as u8 as f64)];
            self.script.call(c"hostScriptEnd", &args);
        }
    }

    /// How long until the next task is due, or nothing without one.
    fn run_tasks(&self) -> Option<f64> {
        let until = Instant::now() + TURN;
        loop {
            with(|page| page.document.let_time_pass());
            let next =
                section(c"task", || self.script.call(c"hostTask", &[])).filter(|ms| *ms >= 0.0);
            let has_scripts = with(|page| !page.scripts.is_empty());
            if next != Some(0.0) && !has_scripts {
                return next;
            }
            if has_scripts || Instant::now() > until {
                return Some(0.0);
            }
        }
    }

    fn frame(&self, view: &mut View) {
        let clock = with(|page| page.document.clock());
        let now = with(|page| page.document.begin_frame());
        self.catch_up();
        // A listener may ask for a callback in this frame.
        self.script.call(c"hostScrolled", &[]);
        // Before painting, or an animation that has ended is shown at rest until its listeners remove it.
        with(|page| page.document.run_animations());
        self.tell_moved();
        let callbacks = self
            .script
            .call(c"hostFrameStart", &[Arg::Number(now)])
            .unwrap_or(0.0);
        for _ in 0..callbacks as u32 {
            self.script.call(c"hostFrameCallback", &[]);
        }
        self.script.call(c"hostFramePaint", &[]);
        let next = view.draw(now);
        self.tell_moved();
        for r in with(|page| page.document.take_resized()) {
            let numbers = [
                r.client_size.0,
                r.client_size.1,
                r.border_size.0,
                r.border_size.1,
            ];
            let [a, b, c, d] = numbers.map(|v| Arg::Number(v as f64));
            self.script
                .call(c"hostResized", &[Arg::Number(r.node as f64), a, b, c, d]);
        }
        let next = if next.is_now { Some(now) } else { next.at };
        let args = [next.unwrap_or(-1.0), clock].map(Arg::Number);
        self.script.call(c"hostFrameEnd", &args);
        with(fields::tell);
    }

    /// Scrolls the page to where the display has it.
    fn catch_up(&self) {
        let scrolled = with(|page| {
            let scrolls = &page.handle.scrolls;
            page.document.set_scrolling(scrolls.moving());
            let moved = scrolls.catch_up().into_iter();
            let moved = moved.filter(|(number, by)| page.document.scroll_by(*number, *by));
            moved.map(|(number, _)| number).collect::<Vec<_>>()
        });
        for number in scrolled {
            let args = [
                Arg::Number(number as f64),
                Arg::Text("scroll"),
                Arg::Text(""),
            ];
            self.script.call(c"hostMoved", &args);
        }
    }

    fn tell_moved(&self) {
        for e in with(|page| page.document.take_moved()) {
            let args = [
                Arg::Number(e.node as f64),
                Arg::Text(e.event),
                Arg::Text(&e.name),
            ];
            self.script.call(c"hostMoved", &args);
        }
    }
}

fn fail(app: &dyn App, reason: &str) {
    log::error!("{reason}");
    app.on_failed(reason);
}

fn tell_of_socket(handle: &Handle, id: u32, news: News) {
    handle.answer(move |script| {
        let id = Arg::Number(id as f64);
        match news {
            News::Open => script.call(c"hostSocket", &[id, Arg::Text("open")]),
            News::Text(text) => {
                script.call(c"hostSocket", &[id, Arg::Text("message"), Arg::Text(&text)])
            }
            News::Closed => script.call(c"hostSocket", &[id, Arg::Text("close")]),
        };
    });
}
