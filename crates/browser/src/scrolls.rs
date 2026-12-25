//! What a finger scrolls. Its movements come here right from the app, and the display reads from here where things
//! are for every frame, so a page that is busy holds neither up. The page says what a finger scrolls, and then
//! catches up with how far that has gone whenever it makes a frame.
use crate::fling::{Boost, Curve, Move, Vector, velocity_of};
use crate::{Fling, Handle, Message, PointerInput, PointerKind};
use document::{Phase, ScrollPlace};
use kurbo::Vec2;
use paint::Scroll;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// How many of a finger's movements its speed is taken from at most.
const MOVES: usize = 20;
/// How far a finger that stopped a fling moves before it goes on with it, in CSS pixels.
const SLOP: f64 = 8.0;

/// How far something has been scrolled since a finger first did, in CSS pixels. What scripts and layouts scroll it by
/// isn't in it.
#[derive(Clone, Copy, Default)]
struct Travel {
    now: Vector,
    /// As far as the page has caught up.
    known: Vector,
}

/// Where a recording has a scroller.
#[derive(Clone, Copy)]
pub struct Painted {
    place: ScrollPlace,
    /// How far it had travelled then.
    travel: Vector,
}

impl Painted {
    /// How far it can have travelled without leaving its content.
    fn limit(&self, travel: Vector) -> Vector {
        let ScrollPlace { at, min, max, .. } = self.place;
        [0, 1].map(|i| {
            let from = self.travel[i] - at[i];
            travel[i].clamp(from + min[i], (from + max[i]).max(from + min[i]))
        })
    }
}

struct Touch {
    moves: VecDeque<Move>,
    /// How many ms late frames show its moves.
    lag: f64,
    is_shown: bool,
    up_at: Option<f64>,
    /// What it stopped from flinging, along the axes that did.
    stopped: Option<(u32, [bool; 2])>,
    /// What it scrolls or has scrolled.
    scroller: Option<u32>,
    /// Whether the page has no more use for it.
    is_done: bool,
}

impl Touch {
    fn last(&self) -> Move {
        self.moves[self.moves.len() - 1]
    }
}

enum Drive {
    /// With where it was when it last scrolled anything.
    Finger(Vector),
    /// From where it began, and when, once it has been drawn.
    Fling(Curve, Vector, Option<f64>),
}

struct Moving {
    touch: u32,
    scroller: u32,
    pans: [bool; 2],
    drive: Drive,
}

struct State {
    fling: Fling,
    began: Instant,
    scale: f64,
    touches: HashMap<u32, Touch>,
    travels: HashMap<u32, Travel>,
    painted: HashMap<u32, Painted>,
    moving: Option<Moving>,
    boost: Boost,
    /// How far each had travelled in the last frame drawn.
    drawn: HashMap<u32, Vector>,
    /// Whether the page is yet to catch up with what it was last told of.
    is_told: bool,
    wake_display: Option<Box<dyn Fn() + Send>>,
    /// Whether the display is yet to look since it was woken.
    is_woken: bool,
}

#[derive(Clone)]
pub struct Scrolls(Arc<Mutex<State>>);

fn plus(a: Vector, b: Vector) -> Vector {
    [a[0] + b[0], a[1] + b[1]]
}

fn minus(a: Vector, b: Vector) -> Vector {
    [a[0] - b[0], a[1] - b[1]]
}

fn along(pans: [bool; 2], by: Vector) -> Vector {
    [0, 1].map(|i| if pans[i] { by[i] } else { 0.0 })
}

impl Scrolls {
    pub fn new(fling: Fling, scale: f32) -> Self {
        Self(Arc::new(Mutex::new(State {
            fling,
            began: Instant::now(),
            scale: scale as f64,
            touches: HashMap::new(),
            travels: HashMap::new(),
            painted: HashMap::new(),
            moving: None,
            boost: Boost::default(),
            drawn: HashMap::new(),
            is_told: false,
            wake_display: None,
            is_woken: false,
        })))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap()
    }

    /// `wake` has the display look whether anything has moved.
    pub fn on_move(&self, wake: impl Fn() + Send + 'static) {
        self.state().wake_display = Some(Box::new(wake));
    }

    /// For another page, whose elements go by the same numbers.
    pub fn start_over(&self) {
        let mut state = self.state();
        state.touches.clear();
        state.travels.clear();
        state.painted.clear();
        state.drawn.clear();
        state.moving = None;
        state.is_told = false;
    }

    // From the app

    /// Called before the page is told of it.
    pub fn pointer(&self, input: &PointerInput) {
        let mut state = self.state();
        let now = state.time_of(input.at);
        let at = [input.x, input.y].map(|v| v as f64 / state.scale);
        match input.phase {
            Phase::Down => state.press(input, now, at),
            Phase::Move => state.drag(input.id, now, at),
            Phase::Up => state.lift(input.id, now),
            Phase::Cancel | Phase::Leave => state.cancel(input.id),
        }
        state.wake();
    }

    // From the page

    pub fn has_stopped_fling(&self, touch: u32) -> bool {
        let state = self.state();
        state
            .touches
            .get(&touch)
            .is_some_and(|touch| touch.stopped.is_some())
    }

    /// Has a finger scroll something from when it was at `from`, which the finger may have left long since.
    pub fn grab(&self, touch: u32, place: ScrollPlace, pans: [bool; 2], from: Vector) {
        let mut state = self.state();
        let scroller = place.number;
        let Some(finger) = state.touches.get(&touch) else {
            return;
        };
        if finger.scroller == Some(scroller) {
            return;
        }
        let travel = state.travels.entry(scroller).or_default().known;
        let painted = Painted { place, travel };
        state.painted.entry(scroller).or_insert(painted);
        state.take_hold(touch, scroller, pans, from);
        state.wake();
    }

    /// The page keeps a finger from scrolling.
    pub fn let_go(&self, touch: u32) {
        let mut state = self.state();
        if state.moving.as_ref().is_some_and(|m| m.touch == touch) {
            state.moving = None;
        }
        if let Some(touch) = state.touches.get_mut(&touch) {
            touch.stopped = None;
        }
    }

    /// The page is done with a finger that has left.
    pub fn forget(&self, touch: u32) {
        let mut state = self.state();
        if let Some(known) = state.touches.get_mut(&touch) {
            known.is_done = true;
            if known.up_at.is_some() {
                state.touches.remove(&touch);
            }
        }
    }

    /// Stops what flings.
    pub fn stop(&self) {
        let mut state = self.state();
        state
            .moving
            .take_if(|m| matches!(m.drive, Drive::Fling(..)));
    }

    /// Stops a fling of what a script has scrolled elsewhere, which how far it still went isn't to be added to.
    pub fn place(&self, scroller: u32) {
        let mut state = self.state();
        let is_stopped =
            |m: &mut Moving| matches!(m.drive, Drive::Fling(..)) && m.scroller == scroller;
        let scale = state.scale;
        if state.moving.take_if(is_stopped).is_some()
            && let Some(travel) = state.travels.get_mut(&scroller)
        {
            travel.known = whole(travel.now, scale);
        }
    }

    /// How far each has gone since this was last asked, for the page to go there too.
    pub fn catch_up(&self) -> Vec<(u32, Vector)> {
        let mut state = self.state();
        state.is_told = false;
        let scale = state.scale;
        let moved = state.travels.iter_mut().filter_map(|(number, travel)| {
            let shown = whole(travel.now, scale);
            let by = minus(shown, travel.known);
            travel.known = shown;
            (by != [0.0; 2]).then_some((*number, by))
        });
        moved.collect()
    }

    /// What is being scrolled, and how fast.
    pub fn moving(&self) -> Option<(u32, Vector)> {
        let mut state = self.state();
        let now = state.time_of(Instant::now());
        let State {
            moving, touches, ..
        } = &mut *state;
        let moving = moving.as_ref()?;
        let velocity = match &moving.drive {
            Drive::Finger(_) => {
                let touch = touches.get_mut(&moving.touch)?;
                velocity_of(touch.moves.make_contiguous(), now).map(|v| -v)
            }
            Drive::Fling(curve, _, began) => {
                curve.velocity_at(began.map_or(0.0, |began| now - began))
            }
        };
        Some((moving.scroller, along(moving.pans, velocity)))
    }

    /// All that have been scrolled, whose places a recording has to come with.
    pub fn numbers(&self) -> Vec<u32> {
        self.state().travels.keys().copied().collect()
    }

    /// Of a recording the page has just made, having caught up before.
    pub fn painted(&self, places: Vec<ScrollPlace>) -> Vec<Painted> {
        let state = self.state();
        let painted = places.into_iter().map(|place| {
            let travel = state.travels.get(&place.number);
            Painted {
                place,
                travel: travel.map_or([0.0; 2], |travel| travel.known),
            }
        });
        painted.collect()
    }

    // From the display

    /// Has this recording's places stand from now on. One made before something was first scrolled lacks it.
    pub fn show(&self, painted: Vec<Painted>, scale: f32) {
        let mut state = self.state();
        state.scale = scale as f64;
        for one in painted {
            let number = one.place.number;
            state.painted.insert(number, one);
            if let Some(travel) = state.travels.get_mut(&number) {
                travel.now = one.limit(travel.now);
            }
        }
    }

    /// Whether the next frame would show anything elsewhere.
    pub fn is_due(&self) -> bool {
        let mut state = self.state();
        state.is_woken = false;
        let mut travels = state.travels.iter();
        travels.any(|(number, travel)| {
            let drawn = state.drawn.get(number).copied().unwrap_or_default();
            whole(travel.now, state.scale) != drawn
        })
    }

    /// Where everything is in a frame shown at `now`, by the ids the recording has, and whether that goes on changing
    /// by itself. Has the page told once it is behind.
    pub fn frame(&self, now: f64, began: Instant, page: &Handle) -> (paint::Scrolls, bool) {
        let mut state = self.state();
        let now = now + began.saturating_duration_since(state.began).as_secs_f64() * 1e3;
        state.fling_on(now);
        let is_flinging = matches!(
            state.moving,
            Some(Moving {
                drive: Drive::Fling(..),
                ..
            })
        );
        if let Some(Moving {
            touch,
            drive: Drive::Finger(_),
            ..
        }) = state.moving
            && let Some(touch) = state.touches.get_mut(&touch).filter(|t| !t.is_shown)
        {
            touch.is_shown = true;
            touch.lag = now - touch.last().time;
        }
        let scale = state.scale;
        let State { travels, drawn, .. } = &mut *state;
        let mut is_behind = false;
        for (number, travel) in travels {
            let shown = whole(travel.now, scale);
            is_behind |= shown != travel.known;
            drawn.insert(*number, shown);
        }
        if is_behind && !state.is_told {
            state.is_told = true;
            page.tell(Message::Scrolled);
        }
        let places = state.painted.iter().map(|(number, one)| {
            let [x, y] = one.place.at.map(|v| v * scale);
            let painted = Vec2::new(x, y);
            let shown = state.drawn.get(number).copied().unwrap_or_default();
            let by = minus(one.limit(shown), one.travel).map(|v| (v * scale).round());
            let shown = painted + Vec2::new(by[0], by[1]);
            (one.place.id, Scroll { painted, shown })
        });
        (places.collect(), is_flinging)
    }
}

/// The page is painted anew where this has it, and text and edges look the same only whole pixels apart.
fn whole(travel: Vector, scale: f64) -> Vector {
    travel.map(|v| (v * scale).round() / scale)
}

impl State {
    fn time_of(&self, at: Instant) -> f64 {
        at.saturating_duration_since(self.began).as_secs_f64() * 1e3
    }

    /// Once until it looks, as a finger moves more often than there are frames.
    fn wake(&mut self) {
        if let Some(wake) = self.wake_display.as_ref().filter(|_| !self.is_woken) {
            wake();
            self.is_woken = true;
        }
    }

    fn press(&mut self, input: &PointerInput, now: f64, at: Vector) {
        let is_finger = matches!(input.kind, PointerKind::Touch);
        let mut stopped = None;
        let is_flinging = |m: &mut Moving| matches!(m.drive, Drive::Fling(..));
        if let Some(moving) = self.moving.take_if(is_flinging)
            && let Drive::Fling(curve, _, began) = moving.drive
        {
            stopped = Some((moving.scroller, moving.pans));
            if is_finger {
                let speed = curve.at(began.map_or(0.0, |began| now - began)).speed;
                self.boost.stop(&curve, speed, now);
            }
        }
        if !is_finger {
            return;
        }
        let touch = Touch {
            moves: VecDeque::from([Move { time: now, at }]),
            lag: 0.0,
            is_shown: true,
            up_at: None,
            stopped,
            scroller: None,
            is_done: false,
        };
        self.touches.insert(input.id, touch);
    }

    fn drag(&mut self, id: u32, now: f64, at: Vector) {
        let Some(touch) = self.touches.get_mut(&id) else {
            return;
        };
        if touch.moves.len() == MOVES {
            touch.moves.pop_front();
        }
        touch.moves.push_back(Move { time: now, at });
        touch.is_shown = false;
        if touch.scroller.is_some() {
            return self.follow(id, at, now);
        }
        // It goes on with what it stopped without waiting for the page, if that goes the way it does.
        let from = touch.moves[0].at;
        let by = minus(from, at);
        let axis = (by[1].abs() >= by[0].abs()) as usize;
        if let Some((scroller, pans)) = touch.stopped
            && by[0].hypot(by[1]) > SLOP
            && pans[axis]
            && self.moving.is_none()
            && self.has_room(scroller, axis, by[axis])
        {
            self.take_hold(id, scroller, pans, at);
        }
    }

    fn has_room(&self, scroller: u32, axis: usize, by: f64) -> bool {
        let (Some(painted), Some(travel)) =
            (self.painted.get(&scroller), self.travels.get(&scroller))
        else {
            return false;
        };
        let mut to = travel.now;
        to[axis] += by;
        painted.limit(to)[axis] != travel.now[axis]
    }

    /// From when the finger was at `from`.
    fn take_hold(&mut self, id: u32, scroller: u32, pans: [bool; 2], from: Vector) {
        let Some(touch) = self.touches.get_mut(&id) else {
            return;
        };
        touch.scroller = Some(scroller);
        let (last, up_at) = (touch.last(), touch.up_at);
        self.moving = Some(Moving {
            touch: id,
            scroller,
            pans,
            drive: Drive::Finger(from),
        });
        self.follow(id, last.at, last.time);
        if let Some(up_at) = up_at {
            self.let_fly(id, up_at, true);
        }
    }

    fn follow(&mut self, id: u32, at: Vector, now: f64) {
        let Some(moving) = self.moving.as_mut().filter(|m| m.touch == id) else {
            return;
        };
        let Drive::Finger(last) = &mut moving.drive else {
            return;
        };
        let by = along(moving.pans, minus(*last, at));
        *last = at;
        self.boost.drag(by, now);
        let travel = self.travels.entry(moving.scroller).or_default();
        let to = plus(travel.now, by);
        let painted = self.painted.get(&moving.scroller);
        travel.now = painted.map_or(to, |painted| painted.limit(to));
    }

    fn lift(&mut self, id: u32, now: f64) {
        self.let_fly(id, now, false);
        if let Some(touch) = self.touches.get_mut(&id) {
            touch.up_at = Some(now);
            if touch.is_done {
                self.touches.remove(&id);
            }
        }
    }

    /// `is_past` for one whose finger had left before it could scroll, which begins with the next frame.
    fn let_fly(&mut self, id: u32, up_at: f64, is_past: bool) {
        let Some(mut moving) = self.moving.take_if(|m| m.touch == id) else {
            return;
        };
        let Some(touch) = self.touches.get_mut(&id) else {
            return;
        };
        let velocity = velocity_of(touch.moves.make_contiguous(), up_at);
        let velocity = along(moving.pans, velocity.map(|v| -v));
        let last = touch.last().time;
        if let Some(curve) = self.boost.start(self.fling, velocity, last) {
            let from = self.travels.get(&moving.scroller);
            let from = from.map_or([0.0; 2], |travel| travel.now);
            let began = (!is_past).then_some(last + touch.lag);
            moving.drive = Drive::Fling(curve, from, began);
            self.moving = Some(moving);
        }
    }

    fn cancel(&mut self, id: u32) {
        self.moving.take_if(|m| m.touch == id);
        self.touches.remove(&id);
    }

    fn fling_on(&mut self, now: f64) {
        let Some(Moving {
            scroller,
            pans,
            drive: Drive::Fling(curve, from, began),
            ..
        }) = &mut self.moving
        else {
            return;
        };
        let point = curve.at(now - *began.get_or_insert(now));
        let to = plus(*from, along(*pans, point.at));
        let at = self
            .painted
            .get(scroller)
            .map_or(to, |painted| painted.limit(to));
        self.travels.entry(*scroller).or_default().now = at;
        let is_held = (0..2).all(|i| point.at[i] == 0.0 || (at[i] - to[i]).abs() > 1.0);
        if point.is_over || is_held && point.at != [0.0; 2] {
            self.moving = None;
        }
    }
}
