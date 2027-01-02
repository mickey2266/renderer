//! A subtitle track rendered ahead on a thread of its own, at the video's frame times, for the display to take the
//! moment it shows.

use crate::masks::{MaskStore, Picture};
use skrifa::MetadataProvider;
use skrifa::string::StringId;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

const AHEAD_MS: f64 = 2000.0;
const MOMENTS: usize = 48;
/// Of the pictures queued for a frame of `QUEUED_PIXELS`, and in proportion for a larger one, whose masks are larger.
const QUEUED_BYTES: usize = 16 << 20;
const QUEUED_PIXELS: usize = 1920 * 1080;
/// Of the masks nothing shows that are kept for when they show again.
const KEPT_BYTES: usize = 8 << 20;
const FRAME_MS: f64 = 1001.0 / 24.0;
/// A clock this far from where the last one would be now was a seek.
const JUMP_MS: f64 = 100.0;

type Wake = Box<dyn Fn() + Send>;

pub enum Order {
    /// A track from its header, whose events come as `Events`.
    Open(Vec<u8>),
    /// A whole script.
    Read(Vec<u8>),
    /// Lines as Matroska carries them, with their start and duration in ms.
    Events(Vec<(Vec<u8>, i64, i64)>),
    Fonts(Vec<(String, Vec<u8>)>),
    /// In pixels of the screen.
    FrameSize(i32, i32),
    VideoSize(i32, i32),
    /// Pixels of the picture past each side of the frame.
    Sides(i32),
    FontScale(f64),
    LinePosition(f64),
    Style(ass::Override, ass::Style, Option<Face>),
    /// Lines show this many ms later.
    Delay(f64),
    FrameRate(f64),
    Threads(i32),
    /// The display took moments.
    Taken,
}

pub enum Face {
    /// At its index in a file.
    File(PathBuf, u32),
    /// By the number the page gave it.
    Page(u32, Arc<[u8]>),
}

/// The video's place as the player last told it, moving on at `rate`.
#[derive(Clone, Copy)]
struct Clock {
    position_ms: f64,
    at: Instant,
    rate: f64,
}

impl Clock {
    fn at(&self, when: Instant) -> f64 {
        let since = when.saturating_duration_since(self.at).as_secs_f64() * 1e3;
        self.position_ms + since * self.rate
    }

    /// When the video reaches or reached `ms`, if it moves.
    fn when(&self, ms: f64) -> Option<Instant> {
        if self.rate <= 0.0 {
            return None;
        }
        let from = (ms - self.position_ms) / self.rate / 1e3;
        let by = Duration::from_secs_f64(from.abs());
        if from < 0.0 {
            self.at.checked_sub(by)
        } else {
            self.at.checked_add(by)
        }
    }
}

struct Moment {
    /// On the video's clock.
    ms: f64,
    picture: Arc<Picture>,
    /// Rendered before a font came, so it's shown only until it's rendered again.
    is_stale: bool,
    /// Due before it could be rendered, as the first after a seek is, or one rendered again as it shows.
    is_catching_up: bool,
}

/// How the rendering kept up since it was last asked.
#[derive(Default, Clone, Copy, Debug)]
pub struct Tally {
    /// The video's frames left out, as they were over before they could be rendered.
    pub skipped: usize,
    /// The longest a picture took to render.
    pub slowest: Duration,
    /// The least that was rendered ahead as a picture showed.
    pub least_ahead_ms: Option<f64>,
}

/// A picture to show, and when it was due, if the video moves and it could be ready by then.
pub struct Taken {
    pub picture: Arc<Picture>,
    pub due: Option<Instant>,
}

#[derive(Default)]
struct Queue {
    moments: VecDeque<Moment>,
    clock: Option<Clock>,
    /// Changed by whatever makes queued moments wrong, so a render begun before it isn't queued.
    generation: u64,
    /// The display knows no moment to wake for, so the next one queued wakes it.
    is_waited: bool,
    /// How long the display takes to show a picture.
    least: Duration,
    tally: Tally,
}

impl Queue {
    fn drop_from(&mut self, ms: f64) {
        while self.moments.back().is_some_and(|m| m.ms >= ms) {
            self.moments.pop_back();
        }
        self.generation += 1;
        self.is_waited = true;
    }

    /// The moments look different now, but near enough to show until each is rendered again.
    fn make_stale(&mut self) {
        for moment in &mut self.moments {
            moment.is_stale = true;
        }
        self.generation += 1;
        self.is_waited = true;
    }

    /// A stale moment to render again, from the one that shows at `ms` on.
    fn stale(&self, ms: f64) -> Option<f64> {
        let over = self.moments.iter().skip(1).take_while(|m| m.ms <= ms);
        let from = self.moments.iter().skip(over.count());
        from.filter(|m| m.is_stale).map(|m| m.ms).next()
    }

    /// What the pictures hold, one that shows for many moments counted once, and so a mask that many show.
    fn bytes(&self) -> usize {
        let Some(first) = self.moments.front() else {
            return 0;
        };
        let after = self.moments.iter().zip(self.moments.iter().skip(1));
        let fresh = after.filter(|(a, b)| !Arc::ptr_eq(&a.picture, &b.picture));
        first.picture.bytes + fresh.map(|(_, b)| b.picture.fresh_bytes).sum::<usize>()
    }
}

/// Shown at its place on the screen; the page feeds it and the player's clock moves it.
pub struct Layer {
    to: Option<Sender<Order>>,
    queue: Arc<Mutex<Queue>>,
    retired: Arc<Mutex<Vec<u64>>>,
    thread: Option<JoinHandle<()>>,
    shown: Option<Arc<Picture>>,
    wake: Arc<Mutex<Wake>>,
}

impl Layer {
    /// `wake` asks the display to look again, as a moment is ready that it may be waiting for.
    pub fn new(
        default_font: Option<String>,
        fallback: Option<Box<ass::Fallback>>,
        cache_mb: i32,
        wake: impl Fn() + Send + 'static,
    ) -> Option<Self> {
        let (to, from) = channel();
        let queue: Arc<Mutex<Queue>> = Default::default();
        let masks = MaskStore::new(KEPT_BYTES);
        let retired = masks.retired();
        let wake: Arc<Mutex<Wake>> = Arc::new(Mutex::new(Box::new(wake)));
        let mut ass = ass::Ass::new(default_font.as_deref(), fallback)?;
        ass.set_cache_mb(cache_mb);
        let worker = Worker {
            ass,
            masks,
            queue: queue.clone(),
            frame_ms: FRAME_MS,
            delay_ms: 0.0,
            most_bytes: QUEUED_BYTES,
            took: Duration::ZERO,
            last: None,
            families: HashMap::new(),
            wake: wake.clone(),
        };
        let thread = std::thread::Builder::new()
            .name("subtitles".into())
            .spawn(move || worker.run(&from))
            .ok()?;
        Some(Self {
            to: Some(to),
            queue,
            retired,
            thread: Some(thread),
            shown: None,
            wake,
        })
    }

    pub fn order(&self, order: Order) {
        if let Some(to) = &self.to {
            let _ = to.send(order);
        }
    }

    /// Where the video is now, and its rate: 0 while paused.
    pub fn set_clock(&self, position_ms: f64, rate: f64) {
        let now = Instant::now();
        let clock = Clock {
            position_ms,
            at: now,
            rate,
        };
        let mut queue = self.queue.lock().unwrap();
        // What is ready stays as the video starts, pauses or changes speed: the pictures are the same. Not where it
        // stopped before one that was already taken for the screen.
        let jumped = queue
            .clock
            .is_none_or(|old| (old.at(now) - position_ms).abs() > JUMP_MS)
            || rate == 0.0
                && queue
                    .moments
                    .front()
                    .is_some_and(|m| m.ms > position_ms + 1.0);
        queue.clock = Some(clock);
        if jumped {
            queue.drop_from(f64::NEG_INFINITY);
        }
        drop(queue);
        self.order(Order::Taken);
        // The next picture is due at another time now.
        (self.wake.lock().unwrap())();
    }

    /// The ids of masks let go of, whose places on the GPU can go.
    pub fn retired(&self) -> &Arc<Mutex<Vec<u64>>> {
        &self.retired
    }

    /// The picture to draw at `now`, if another than the last, and when to draw the next. What is drawn now shows
    /// `least` later at the soonest; the one due next is taken up to `lead` before, for the display to hold until then.
    pub fn take(
        &mut self,
        now: Instant,
        least: Duration,
        lead: Duration,
    ) -> (Option<Taken>, Option<Instant>) {
        let lead = lead.max(least);
        let mut queue = self.queue.lock().unwrap();
        queue.least = least;
        let Some(clock) = queue.clock else {
            return (None, None);
        };
        let mut ms = clock.at(now + least);
        let mut taken = false;
        while queue.moments.get(1).is_some_and(|next| next.ms <= ms) {
            queue.moments.pop_front();
            taken = true;
        }
        // One that is over its time shows right away rather than the next in its time: the first after a seek, and one
        // that stays, for which there'd be no telling the two apart. One that moves goes on to the next.
        let is_waited_for = queue.moments.front().is_some_and(|m| {
            let shown = self.shown.as_ref();
            let next = queue.moments.get(1);
            m.ms <= ms
                && shown.is_none_or(|shown| !Arc::ptr_eq(&m.picture, shown))
                && (m.is_catching_up || next.is_some_and(|n| Arc::ptr_eq(&m.picture, &n.picture)))
        });
        let early = clock.at(now + if is_waited_for { least } else { lead });
        // One at a time, or those between would never show.
        if let Some(next) = queue.moments.get(1).map(|next| next.ms)
            && clock.rate > 0.0
            && next <= early
        {
            queue.moments.pop_front();
            (taken, ms) = (true, next);
        } else if clock.rate > 0.0
            && let Some(first) = queue.moments.front()
            && first.ms <= early
        {
            ms = ms.max(first.ms);
        }
        let shown = queue.moments.front().filter(|m| m.ms <= ms);
        let is_another = |m: &&Moment| {
            let shown = self.shown.as_ref();
            shown.is_none_or(|shown| !Arc::ptr_eq(&m.picture, shown))
        };
        let another = shown.filter(is_another).map(|m| Taken {
            picture: m.picture.clone(),
            due: clock.when(m.ms).filter(|_| !m.is_catching_up),
        });
        let next = queue
            .moments
            .get(1)
            .or(queue.moments.front().filter(|m| m.ms > ms))
            .and_then(|next| clock.when(next.ms))
            .map(|due| due.checked_sub(lead).unwrap_or(due));
        // While the video stands, a clock that moves it wakes the display.
        queue.is_waited |= next.is_none() && (clock.rate > 0.0 || queue.moments.is_empty());
        if let Some(another) = &another {
            self.shown = Some(another.picture.clone());
            if another.due.is_some() {
                let ahead = queue.moments.back().map_or(0.0, |last| last.ms - ms);
                let least = &mut queue.tally.least_ahead_ms;
                *least = Some(least.map_or(ahead, |least| least.min(ahead)));
            }
        }
        drop(queue);
        if taken {
            self.order(Order::Taken);
        }
        (another, next)
    }

    /// Starts the next one over.
    pub fn tally(&self) -> Tally {
        std::mem::take(&mut self.queue.lock().unwrap().tally)
    }
}

impl Drop for Layer {
    fn drop(&mut self) {
        self.to = None;
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

struct Worker {
    ass: ass::Ass,
    masks: MaskStore,
    queue: Arc<Mutex<Queue>>,
    frame_ms: f64,
    delay_ms: f64,
    /// The most the queue may hold.
    most_bytes: usize,
    /// How long the last picture that differed took.
    took: Duration,
    /// What it rendered last, which an unchanged moment shares.
    last: Option<Arc<Picture>>,
    families: HashMap<(Option<PathBuf>, u32), String>,
    wake: Arc<Mutex<Wake>>,
}

impl Worker {
    fn run(mut self, from: &Receiver<Order>) {
        let mut wait = Duration::MAX;
        loop {
            match from.recv_timeout(wait) {
                Ok(order) => self.take(order),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(order) = from.try_recv() {
                self.take(order);
            }
            wait = self.render_ahead();
        }
    }

    fn take(&mut self, order: Order) {
        match order {
            Order::Open(header) => self.ass.open(&header),
            Order::Read(script) => self.ass.read(&script),
            Order::Events(events) => {
                let mut from = f64::INFINITY;
                for (line, start, duration) in &events {
                    self.ass.add_event(line, *start, *duration);
                    from = from.min(*start as f64 + self.delay_ms);
                }
                if from.is_finite() {
                    self.last = None;
                    self.queue.lock().unwrap().drop_from(from);
                }
                return;
            }
            // Most lines don't use it, and one that does is right soon enough: what's ready stays until it's rendered
            // again, as nothing would be ready for the lines due meanwhile.
            Order::Fonts(fonts) => {
                self.ass
                    .add_fonts(fonts.iter().map(|(n, d)| (n.as_str(), &d[..])));
                self.last = None;
                self.queue.lock().unwrap().make_stale();
                return;
            }
            Order::FrameSize(w, h) => {
                let pixels = w.max(0) as usize * h.max(0) as usize;
                self.most_bytes = QUEUED_BYTES * pixels.max(QUEUED_PIXELS) / QUEUED_PIXELS;
                self.ass.set_frame_size(w, h);
            }
            Order::VideoSize(w, h) => self.ass.set_storage_size(w, h),
            Order::Sides(sides) => self.ass.set_sides(sides),
            Order::FontScale(scale) => self.ass.set_font_scale(scale),
            Order::LinePosition(percent) => self.ass.set_line_position(percent),
            Order::Style(how, mut style, face) => {
                style.font = face.and_then(|face| self.family(face)).unwrap_or_default();
                self.ass.set_style(how, style);
            }
            Order::Delay(ms) => self.delay_ms = ms,
            Order::FrameRate(fps) => self.frame_ms = 1000.0 / fps,
            Order::Threads(threads) => self.ass.set_threads(threads),
            Order::Taken => return,
        }
        // Any other order changes how every queued moment looks.
        self.last = None;
        self.queue.lock().unwrap().drop_from(f64::NEG_INFINITY);
    }

    /// The name libass finds the face by, which is the one in the font, not the system's for it.
    fn family(&mut self, face: Face) -> Option<String> {
        let key = match &face {
            Face::File(path, index) => (Some(path.clone()), *index),
            Face::Page(number, _) => (None, *number),
        };
        if let Some(family) = self.families.get(&key) {
            return Some(family.clone());
        }
        let file;
        let (data, index) = match &face {
            Face::File(path, index) => {
                file = std::fs::read(path).ok()?;
                (&file[..], *index)
            }
            Face::Page(_, data) => (&data[..], 0),
        };
        let font = skrifa::FontRef::from_index(data, index).ok()?;
        let family = font
            .localized_strings(StringId::FAMILY_NAME)
            .english_or_first()?
            .to_string();
        self.ass.add_fonts([(family.as_str(), data)]);
        self.families.insert(key, family.clone());
        Some(family)
    }

    /// Renders the next moment if there's room for it; returns how long to wait before looking again.
    fn render_ahead(&mut self) -> Duration {
        let (ms, is_first, is_again, generation) = {
            let mut queue = self.queue.lock().unwrap();
            let Some(clock) = queue.clock else {
                return Duration::MAX;
            };
            // What the display takes now shows this much later.
            let showing = Instant::now() + queue.least;
            let now = clock.at(showing);
            let again = queue.stale(now);
            let full = queue.moments.len() >= MOMENTS
                || queue.bytes() >= self.most_bytes
                || queue.moments.back().is_some_and(|m| m.ms > now + AHEAD_MS);
            if full && again.is_none() {
                return Duration::MAX;
            }
            // On the video's frame grid, as its frames show: the one showing, or the one after the last queued.
            let last = queue.moments.back().map(|last| last.ms);
            let ms = match last {
                _ if again.is_some() => again.unwrap(),
                None if clock.rate == 0.0 => clock.position_ms,
                None => self.frame_at(now),
                Some(last) => {
                    // A video that stood was drawn where it stood, which is hardly ever where a frame starts.
                    let next = ((last / self.frame_ms + 1e-3).floor() + 1.0) * self.frame_ms;
                    if next + self.frame_ms <= now {
                        // Over already: on to the one that shows once this is rendered, or every later one would be
                        // as late or later.
                        let ready = self.frame_at(clock.at(showing + self.took)).max(next);
                        queue.tally.skipped += ((ready - next) / self.frame_ms).round() as usize;
                        ready
                    } else {
                        next
                    }
                }
            };
            (ms, last.is_none(), again.is_some(), queue.generation)
        };
        let began = Instant::now();
        let (picture, is_new) = self.render(ms - self.delay_ms);
        let took = began.elapsed();
        if is_new {
            self.took = took;
        }
        let mut queue = self.queue.lock().unwrap();
        if queue.generation != generation {
            return Duration::ZERO;
        }
        queue.tally.slowest = queue.tally.slowest.max(took);
        let mut wakes = false;
        if is_again {
            let now = queue.clock.map(|c| c.at(Instant::now() + queue.least));
            // Gone if it's over.
            if let Some(moment) = queue.moments.iter_mut().find(|m| m.ms == ms) {
                moment.picture = picture;
                moment.is_stale = false;
                wakes = now.is_some_and(|now| ms <= now);
                moment.is_catching_up |= wakes;
            }
        } else {
            queue.moments.push_back(Moment {
                ms,
                picture,
                is_stale: false,
                is_catching_up: is_first,
            });
        }
        wakes |= std::mem::take(&mut queue.is_waited);
        drop(queue);
        if wakes {
            (self.wake.lock().unwrap())();
        }
        Duration::ZERO
    }

    /// The start of the video's frame that shows at `ms`.
    fn frame_at(&self, ms: f64) -> f64 {
        (ms / self.frame_ms).floor() * self.frame_ms
    }

    /// The picture at `ms`, and whether it's another than the last.
    fn render(&mut self, ms: f64) -> (Arc<Picture>, bool) {
        let (images, changed) = self.ass.render(ms.round() as i64);
        if let Some(last) = self.last.as_ref().filter(|_| !changed) {
            return (last.clone(), false);
        }
        let picture = Arc::new(self.masks.picture(&images));
        self.last = Some(picture.clone());
        (picture, true)
    }
}
