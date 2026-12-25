//! How a scroll goes on once the finger lets go: Chromium's VelocityTracker and FlingBooster, then its MobileScroller's
//! curve or UIKit's, BSD-3-Clause, Copyright The Chromium Authors. Speeds are in CSS pixels a second, times in ms.
use crate::Fling;
use std::sync::OnceLock;

pub type Vector = [f64; 2];

/// When a finger was where.
#[derive(Clone, Copy)]
pub struct Move {
    pub time: f64,
    pub at: Vector,
}

const SLOWEST: f64 = 50.0;
const FASTEST: f64 = 8000.0;

const RATE: f64 = 0.998;
const LEFT_OVER: f64 = 0.5;

/// How far back a finger's movement counts, how long it rests before what came earlier doesn't, and before it has
/// stopped.
const HORIZON_MS: f64 = 100.0;
const PAUSE_MS: f64 = 40.0;
const STOPPED_MS: f64 = 80.0;

const FRICTION: f64 = 0.015;
const INFLEXION: f64 = 0.35;
const END_TENSION: f64 = 1.0;
const START_TENSION: f64 = 0.5;
/// Earth's gravity in inches, at 160 pixels to one.
const RESISTANCE: f64 = FRICTION * 9.80665 * 39.37 * 160.0 * 0.84;
const SAMPLES: usize = 100;

/// How soon a finger has to go on for a fling it stopped to count, and how fast it and that fling have to be.
const BOOST_MS: f64 = 50.0;
const SLOWEST_BOOSTED: f64 = 350.0;
const SLOWEST_DRAG: f64 = 150.0;

fn speed_of([x, y]: Vector) -> f64 {
    x.hypot(y)
}

fn is_same_way(a: Vector, b: Vector) -> bool {
    a[0] * b[0] + a[1] * b[1] > 0.0
}

fn deceleration() -> f64 {
    0.78_f64.ln() / 0.9_f64.ln()
}

/// How far along a fling is at each hundredth of its time.
fn progress() -> &'static [f64; SAMPLES + 1] {
    static PROGRESS: OnceLock<[f64; SAMPLES + 1]> = OnceLock::new();
    PROGRESS.get_or_init(|| {
        let bezier = |at: f64, first: f64, second: f64| {
            3.0 * at * (1.0 - at) * ((1.0 - at) * first + at * second) + at.powi(3)
        };
        let time = |at| {
            let last = 1.0 - END_TENSION * (1.0 - INFLEXION);
            bezier(at, START_TENSION * INFLEXION, last)
        };
        let mut all = [1.0; SAMPLES + 1];
        let mut low = 0.0;
        for (i, place) in all.iter_mut().take(SAMPLES).enumerate() {
            let (mut from, mut to, mut at) = (low, 1.0, 0.0);
            for _ in 0..40 {
                at = (from + to) / 2.0;
                if time(at) > i as f64 / SAMPLES as f64 {
                    to = at;
                } else {
                    from = at;
                }
            }
            low = from;
            *place = bezier(at, START_TENSION, 1.0);
        }
        all
    })
}

/// The slope at the last of these of the parabola closest to them all, or the line with only two.
fn slope_at_end(moves: &[Move], axis: usize) -> f64 {
    let Some(last) = moves.last().filter(|_| moves.len() > 1) else {
        return 0.0;
    };
    let count = moves.len() as f64;
    let (mut s, mut v) = ([0.0; 5], [0.0; 3]);
    for one in moves {
        let (time, value) = (one.time - last.time, one.at[axis] - last.at[axis]);
        for (power, sum) in s.iter_mut().enumerate() {
            *sum += time.powi(power as i32);
        }
        for (power, sum) in v.iter_mut().enumerate() {
            *sum += value * time.powi(power as i32);
        }
    }
    let [_, s1, s2, s3, s4] = s;
    let [v0, v1, v2] = v;
    let spread = count * s2 - s1 * s1;
    if spread == 0.0 {
        return 0.0;
    }
    let line = (count * v1 - s1 * v0) / spread;
    let determinant =
        count * (s2 * s4 - s3 * s3) - s1 * (s1 * s4 - s3 * s2) + s2 * (s1 * s3 - s2 * s2);
    if moves.len() == 2 || determinant.abs() < 1e-6 {
        return line;
    }
    (count * (v1 * s4 - v2 * s3) - v0 * (s1 * s4 - s3 * s2) + s2 * (s1 * v2 - s2 * v1))
        / determinant
}

pub fn velocity_of(moves: &[Move], up_at: f64) -> Vector {
    let Some(last) = moves.last().filter(|last| up_at - last.time <= STOPPED_MS) else {
        return [0.0; 2];
    };
    let mut first = moves.len() - 1;
    while first > 0
        && last.time - moves[first - 1].time <= HORIZON_MS
        && moves[first].time - moves[first - 1].time <= PAUSE_MS
    {
        first -= 1;
    }
    [0, 1].map(|axis| 1000.0 * slope_at_end(&moves[first..], axis))
}

#[derive(Clone, Copy, Debug)]
pub struct Curve {
    kind: Fling,
    velocity: Vector,
    distance: f64,
    duration: f64,
}

/// Of a curve, at one time.
#[derive(Debug)]
pub struct Point {
    /// How far it has come.
    pub at: Vector,
    pub speed: f64,
    pub is_over: bool,
}

impl Curve {
    fn new(kind: Fling, velocity: Vector) -> Self {
        let speed = speed_of(velocity);
        let (distance, duration) = match kind {
            Fling::Chromium => {
                let decay = (INFLEXION * speed / RESISTANCE).ln();
                let rate = deceleration() - 1.0;
                (
                    RESISTANCE * (deceleration() / rate * decay).exp(),
                    1000.0 * (decay / rate).exp(),
                )
            }
            // UIScrollView's: the speed falls to 0.998 of itself each ms, until less than half a pixel is left to go.
            Fling::UIKit => {
                let slowest = LEFT_OVER * -RATE.ln() * 1000.0;
                (0.0, ((slowest / speed).ln() / RATE.ln()).max(0.0))
            }
        };
        Self {
            kind,
            velocity,
            distance,
            duration,
        }
    }

    pub fn velocity_at(&self, time: f64) -> Vector {
        let share = self.at(time).speed / speed_of(self.velocity);
        self.velocity.map(|v| v * share)
    }

    /// `time` after it began.
    pub fn at(&self, time: f64) -> Point {
        let (time, first) = (time.clamp(0.0, self.duration), speed_of(self.velocity));
        let is_over = time == self.duration;
        let (covered, speed) = match self.kind {
            Fling::Chromium => {
                let part = time / self.duration;
                let index = ((part * SAMPLES as f64) as usize).min(SAMPLES - 1);
                let [from, to] = [index, index + 1].map(|i| progress()[i]);
                let slope = (to - from) * SAMPLES as f64;
                let past = part - index as f64 / SAMPLES as f64;
                (
                    self.distance * (from + past * slope),
                    slope * self.distance * 1000.0 / self.duration,
                )
            }
            Fling::UIKit => {
                let left = RATE.powf(time);
                (first / 1000.0 * (left - 1.0) / RATE.ln(), first * left)
            }
        };
        Point {
            at: self.velocity.map(|v| v / first * covered),
            speed: if is_over { 0.0 } else { speed },
            is_over,
        }
    }
}

/// Adds up flings that follow closely on each other: what a finger stopped goes on if it flings the same way at once.
#[derive(Default)]
pub struct Boost {
    /// The velocity of the one that was stopped, and how fast it was by then.
    stopped: Option<(Vector, f64)>,
    until: f64,
    last: f64,
}

impl Boost {
    pub fn stop(&mut self, curve: &Curve, speed: f64, now: f64) {
        self.stopped = Some((curve.velocity, speed));
        (self.until, self.last) = (now + BOOST_MS, 0.0);
    }

    /// The finger goes on by this much, which is nothing as it starts to scroll.
    pub fn drag(&mut self, by: Vector, now: f64) {
        let Some((velocity, _)) = self.stopped.filter(|_| by != [0.0; 2]) else {
            return;
        };
        let elapsed = if self.last > 0.0 {
            now - self.last
        } else {
            0.0
        };
        let is_slow = elapsed >= 1.0 && speed_of(by) * 1000.0 / elapsed < SLOWEST_DRAG;
        if now > self.until || is_slow || !is_same_way(velocity, by) {
            self.stopped = None;
        }
        (self.last, self.until) = (now, now + BOOST_MS);
    }

    /// The fling a finger leaves, if it was fast enough for one.
    pub fn start(&mut self, kind: Fling, velocity: Vector, now: f64) -> Option<Curve> {
        let stopped = self.stopped.take();
        let speed = speed_of(velocity);
        if speed < SLOWEST {
            return None;
        }
        let limit = (FASTEST / speed).min(1.0);
        let own = velocity.map(|v| v * limit);
        let boost = stopped.filter(|&(velocity, was)| {
            now <= self.until && speed.min(was) >= SLOWEST_BOOSTED && is_same_way(velocity, own)
        });
        let [x, y] = boost.map_or([0.0; 2], |(velocity, _)| velocity);
        Some(Curve::new(kind, [own[0] + x, own[1] + y]))
    }
}
