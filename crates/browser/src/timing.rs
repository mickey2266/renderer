//! When subtitles reach the screen, which is some refreshes after their frame is handed to it: they're drawn that much
//! before they're due, and how close they came is logged.

use crate::Screen;
use std::collections::VecDeque;
use std::time::{Duration, Instant};
use subtitles::Tally;

/// Frames handed over that the screen may yet tell of.
const FRAMES: usize = 16;
/// The last frames with new subtitles, for the least that drawing one takes.
const DRAWS: usize = 8;
/// Kept back of the lead, as subtitles a refresh early stand out more than ones a refresh late.
const SPARE: Duration = Duration::from_millis(2);
/// No screen takes longer to show a frame: one that did was held up.
const LONGEST: Duration = Duration::from_millis(120);
const LOG_EVERY: Duration = Duration::from_secs(30);

struct Frame {
    number: u64,
    /// When its subtitles were due, if they are new in it.
    due: Option<Instant>,
    handed: Instant,
}

pub struct Timing {
    /// The screen's swaps so far.
    number: u64,
    frames: VecDeque<Frame>,
    /// The least a frame took to show after its swap, at this refresh rate. What one takes past it is waiting for its
    /// refresh, which the video's own frame waits for too.
    shows_after: Option<Duration>,
    draws: VecDeque<Duration>,
    /// How long after they were due the subtitles showed, in ms; less than 0 for before.
    late: Vec<f64>,
    logged: Instant,
}

impl Timing {
    pub fn new() -> Self {
        Self {
            number: 0,
            frames: VecDeque::new(),
            shows_after: None,
            draws: VecDeque::new(),
            late: Vec::new(),
            logged: Instant::now(),
        }
    }

    pub fn refresh_rate_changed(&mut self) {
        self.shows_after = None;
    }

    /// How long before subtitles are due to start drawing them; 0 on a screen that doesn't tell when frames show.
    pub fn lead(&self) -> Duration {
        let Some(shows_after) = self.shows_after else {
            return Duration::ZERO;
        };
        // The first few are no measure, as the GPU's programs are made in them.
        let known = self.draws.len() == DRAWS;
        let draw = self.draws.iter().min().filter(|_| known);
        let lead = shows_after + draw.copied().unwrap_or_default();
        lead.saturating_sub(SPARE).min(LONGEST)
    }

    /// Right before the swap of a frame whose drawing `began` then. `due` is when its subtitles were, if they're new.
    pub fn hands_over(&mut self, began: Instant, due: Option<Instant>) {
        let handed = Instant::now();
        self.number += 1;
        if due.is_some() {
            if self.draws.len() == DRAWS {
                self.draws.pop_front();
            }
            self.draws.push_back(handed - began);
        }
        if self.frames.len() == FRAMES {
            self.frames.pop_front();
        }
        self.frames.push_back(Frame {
            number: self.number,
            due,
            handed,
        });
    }

    /// Takes in what the screen tells of the frames that showed since.
    pub fn listen(&mut self, screen: &mut dyn Screen) {
        for (ago, after) in screen.shown() {
            let of = |f: &Frame| f.number + ago == self.number;
            let Some(at) = self.frames.iter().position(of) else {
                continue;
            };
            let frame = self.frames.remove(at).unwrap();
            if !after.is_zero() && after <= LONGEST {
                self.shows_after = Some(self.shows_after.map_or(after, |least| least.min(after)));
            }
            if let Some(due) = frame.due {
                let shown = frame.handed + after;
                let late = shown.saturating_duration_since(due).as_secs_f64()
                    - due.saturating_duration_since(shown).as_secs_f64();
                self.late.push(late * 1e3);
            }
        }
    }

    /// Whether it's time to log, with something to.
    pub fn is_telling(&self) -> bool {
        !self.late.is_empty() && self.logged.elapsed() >= LOG_EVERY
    }

    pub fn log(&mut self, tally: Tally) {
        log::info!("{}", self.line(tally));
        self.late.clear();
        self.logged = Instant::now();
    }

    fn line(&mut self, tally: Tally) -> String {
        self.late.sort_by(f64::total_cmp);
        let at = |share: f64| self.late[((self.late.len() - 1) as f64 * share).round() as usize];
        format!(
            "subtitles: {} pictures showed {:.0} ms after they were due, {:.0} at most and {:.0} at least; rendered {:.0} \
             ms ahead at least, {} ms for the slowest, {} frames left out; drawn {} ms early for the screen",
            self.late.len(),
            at(0.5),
            at(1.0),
            at(0.0),
            tally.least_ahead_ms.unwrap_or_default(),
            tally.slowest.as_millis(),
            tally.skipped,
            self.lead().as_millis(),
        )
    }
}
