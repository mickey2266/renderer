//! Where elements move and fade to, worked out ahead so that the page needn't be painted for every step.
use blitz_dom::{BaseDocument, Motion, Node, ScrollRange, Timeline};
use blitz_traits::node_id::NodeId;
use blitz_traits::shell::Pointer;
use kurbo::{Affine, Vec2};
use std::collections::HashMap;
use std::ops::RangeInclusive;
use style::animation::{
    Animation, AnimationSetKey, AnimationState, ElementAnimationSet, KeyframesIterationState,
};
use style::properties::animated_properties::AnimationValue;
use style::properties::generated::longhands::animation_direction::single_value::computed_value::T as Direction;
use style::properties::generated::style_structs::Box as BoxStyle;
use style::properties::{LonghandId, PropertyDeclarationId};
use style::values::specified::box_::{DisplayInside, DisplayOutside};

/// In milliseconds.
const STEP: f64 = 1000.0 / 60.0;
/// In device pixels of a scroll.
const SCROLL_STEP: f64 = 8.0;
/// Longer ones get longer steps.
const MOST_STEPS: f64 = 120.0;
/// Of a step, by which a length can be off from rounding. One step more than a script's animation has values for would
/// play one of them twice, and what moves would stop for a frame.
const SLACK: f64 = 1e-3;
/// As a cosine. What lies between two steps is drawn smaller the more they turn.
const FARTHEST_TURN: f64 = 0.96;

/// The values an animation of a script's gives one property, at even steps of time.
pub struct Track {
    /// Of the animation, which may have several.
    pub id: u32,
    pub property: String,
    css: Vec<String>,
    values: Vec<AnimationValue>,
    pub span: Span,
    /// Whether the script said when it starts, rather than it starting as it is first shown.
    pub is_timed: bool,
}

/// In milliseconds.
#[derive(Clone, Copy)]
pub struct Span {
    pub start: f64,
    pub end: f64,
    pub repeats: bool,
}

impl Track {
    /// Nothing unless all it does is move, turn, scale or fade. `values` has each on a line.
    pub fn new(
        doc: &BaseDocument,
        id: u32,
        property: &str,
        values: &str,
        span: Span,
        is_timed: bool,
    ) -> Option<Self> {
        let css: Vec<String> = values.lines().map(String::from).collect();
        let values = css.iter().map(|value| doc.motion_value(property, value));
        Some(Self {
            id,
            property: property.into(),
            values: values.collect::<Option<_>>()?,
            css,
            span,
            is_timed,
        })
    }

    fn index(&self, now: f64) -> usize {
        let last = self.css.len() - 1;
        let Span {
            start,
            end,
            repeats,
        } = self.span;
        let mut at = ((now - start) / (end - start)).max(0.0);
        if repeats {
            at %= 1.0;
        }
        ((at * last as f64).round() as usize).min(last)
    }

    pub fn css_at(&self, now: f64) -> &str {
        &self.css[self.index(now)]
    }
}

fn is_move(property: PropertyDeclarationId<'_>) -> bool {
    use LonghandId::{Opacity, Rotate, Scale, Transform, Translate};
    let PropertyDeclarationId::Longhand(id) = property else {
        return false;
    };
    matches!(id, Opacity | Rotate | Scale | Transform | Translate)
}

pub fn is_running(state: &AnimationState) -> bool {
    matches!(state, AnimationState::Pending | AnimationState::Running)
}

fn span_of(animation: &Animation) -> Span {
    let Animation {
        started_at,
        duration,
        ..
    } = *animation;
    let is_there_and_back = matches!(
        animation.direction,
        Direction::Alternate | Direction::AlternateReverse
    );
    let (rounds, repeats) = match animation.iteration_state {
        KeyframesIterationState::Finite(done, all) => (all - done, false),
        KeyframesIterationState::Infinite(_) => (1.0 + is_there_and_back as u8 as f64, true),
    };
    let delay = match animation.state {
        AnimationState::Pending => animation.delay.max(0.0),
        _ => 0.0,
    };
    Span {
        start: (started_at - delay) * 1e3,
        end: (started_at + rounds * duration) * 1e3,
        repeats,
    }
}

struct Mover<'a> {
    node: &'a Node,
    /// What style sheets have it do.
    set: ElementAnimationSet,
    tracks: &'a [Track],
}

impl Mover<'_> {
    fn values_at(&mut self, now: f64) -> Vec<AnimationValue> {
        let seconds = now / 1e3;
        for animation in &mut self.set.animations {
            if animation.started_at <= seconds {
                animation.state = AnimationState::Running;
            }
            while animation.iterate_if_necessary(seconds) {}
        }
        let animated = self.set.get_value_map_for_active_animations(seconds);
        let transitions = self.set.transitions.iter();
        let tracks = self.tracks.iter();
        animated
            .into_iter()
            .flat_map(|map| map.into_iter().map(|(_, value)| value))
            .chain(tracks.map(|track| track.values[track.index(now)].clone()))
            .chain(transitions.map(|t| t.calculate_value(seconds)))
            .collect()
    }

    fn motion(mut self, scale: f32) -> Option<Motion> {
        let mut look = Look::of(self.node)?;
        let transitions = self.set.transitions.iter().map(|t| Span {
            start: (t.start_time - t.delay.max(0.0)) * 1e3,
            end: (t.start_time + t.property_animation.duration) * 1e3,
            repeats: false,
        });
        let animations = self.set.animations.iter().map(span_of);
        let spans = transitions
            .chain(animations)
            .chain(self.tracks.iter().map(|track| track.span));
        let all = spans.reduce(|a, b| Span {
            start: a.start.min(b.start),
            end: a.end.max(b.end),
            repeats: a.repeats || b.repeats,
        })?;
        let parts = self.set.transitions.len() + self.set.animations.len() + self.tracks.len();
        let length = all.end - all.start;
        if all.repeats && parts > 1 || length <= 0.0 {
            return None;
        }
        let steps = (length / STEP - SLACK).ceil().clamp(1.0, MOST_STEPS);
        let frames = (0..=steps as usize).map(|i| {
            // What an animation ends with is gone once it has ended.
            let now = (all.start + i as f64 * length / steps).min(all.end - 0.01);
            look.frame(self.values_at(now), self.node, scale)
        });
        playable(
            Motion {
                start: all.start,
                step: length / steps,
                frames: frames.collect(),
                repeats: all.repeats,
                timeline: Timeline::Time,
            },
            self.node,
        )
    }
}

fn scroll_motion(
    doc: &BaseDocument,
    node: &Node,
    key: &AnimationSetKey,
    all: &ElementAnimationSet,
    scale: f32,
) -> Option<Motion> {
    let mut set = ElementAnimationSet::default();
    set.animations.clone_from(&all.animations);
    let ranges: Vec<ScrollRange> = set
        .animations
        .iter()
        .map(|animation| doc.scroll_range(node.id, key, animation))
        .collect::<Option<_>>()?;
    let first = *ranges.first()?;
    if !ranges
        .iter()
        .all(|r| (r.scroller, r.is_vertical) == (first.scroller, first.is_vertical))
    {
        return None;
    }
    let from = ranges.iter().map(|r| r.from).fold(f64::INFINITY, f64::min);
    let to = ranges
        .iter()
        .map(|r| r.to)
        .fold(f64::NEG_INFINITY, f64::max);
    let length = (to - from) * scale as f64;
    if length <= 0.0 {
        return None;
    }
    let mut look = Look::of(node)?;
    let steps = (length / SCROLL_STEP).ceil().min(MOST_STEPS);
    let frames = (0..=steps as usize).map(|i| {
        let offset = from + (to - from) * i as f64 / steps;
        for (animation, range) in set.animations.iter_mut().zip(&ranges) {
            range.seek(animation, offset);
        }
        let values = set.get_value_map_for_active_animations(0.0);
        look.frame(
            values.into_iter().flatten().map(|(_, value)| value),
            node,
            scale,
        )
    });
    let timeline = Timeline::Scroll {
        scroller: first.scroller,
        is_vertical: first.is_vertical,
    };
    playable(
        Motion {
            start: from * scale as f64,
            step: length / steps,
            frames: frames.collect(),
            repeats: false,
            timeline,
        },
        node,
    )
}

struct Look {
    box_style: BoxStyle,
    opacity: f32,
}

impl Look {
    fn of(node: &Node) -> Option<Self> {
        let styles = node.primary_styles()?;
        let display = styles.get_box().display;
        // An inline box is painted with the text around it.
        if display.outside() == DisplayOutside::Inline && display.inside() == DisplayInside::Flow {
            return None;
        }
        Some(Self {
            box_style: styles.get_box().clone(),
            opacity: styles.get_effects().opacity,
        })
    }

    fn frame(
        &mut self,
        values: impl IntoIterator<Item = AnimationValue>,
        node: &Node,
        scale: f32,
    ) -> (Affine, f32) {
        for value in values {
            match value {
                AnimationValue::Transform(v) => self.box_style.transform = v,
                AnimationValue::Translate(v) => self.box_style.translate = v,
                AnimationValue::Rotate(v) => self.box_style.rotate = v,
                AnimationValue::Scale(v) => self.box_style.scale = v,
                AnimationValue::Opacity(v) => self.opacity = v,
                _ => {}
            }
        }
        let transform = node.transform_with(&self.box_style, scale);
        (transform.unwrap_or_default(), self.opacity)
    }
}

fn playable(motion: Motion, node: &Node) -> Option<Motion> {
    let is_turned = !motion.frames.iter().all(|(t, _)| is_upright(t));
    (turns_slowly(&motion) && !(is_turned && has_glass(node))).then_some(motion)
}

fn is_upright(transform: &Affine) -> bool {
    let [across, b, c, down, ..] = transform.as_coeffs();
    across >= 0.0 && down >= 0.0 && b.abs().max(c.abs()) < 1e-4
}

/// What turns is drawn by itself, where its glass would have nothing behind it.
fn has_glass(node: &Node) -> bool {
    let styles = node.primary_styles();
    let parts = [node.before(), node.after()].into_iter().flatten();
    let mut inside = node.children.iter().copied().chain(parts);
    styles.is_some_and(|s| !s.get_effects().backdrop_filter.0.is_empty())
        || inside.any(|id| has_glass(node.with(id)))
}

fn turns_slowly(motion: &Motion) -> bool {
    let sides = |(transform, _): &(Affine, f32)| {
        let [a, b, c, d, ..] = transform.as_coeffs();
        [Vec2::new(a, b), Vec2::new(c, d)]
    };
    motion.frames.array_windows().all(|[one, next]| {
        // Flipping and skewing change one side alone.
        sides(one)
            .into_iter()
            .zip(sides(next))
            .any(|(a, b)| a.dot(b) >= FARTHEST_TURN * a.hypot() * b.hypot())
    })
}

/// Has the animations that began within `began` begin at `at` instead, all in ms.
pub fn begin(doc: &BaseDocument, began: RangeInclusive<f64>, at: f64) {
    let shift = |start: f64| match began.contains(&(start * 1e3)) {
        true => at / 1e3 - start,
        false => 0.0,
    };
    for set in doc.animations().sets.write().values_mut() {
        for transition in &mut set.transitions {
            transition.start_time += shift(transition.start_time - transition.delay);
        }
        for animation in &mut set.animations {
            let (KeyframesIterationState::Finite(done, _)
            | KeyframesIterationState::Infinite(done)) = animation.iteration_state;
            // What has been round before starts anew each time.
            if done == 0.0 {
                animation.started_at += shift(animation.started_at - animation.delay);
            }
        }
    }
}

/// Whether anything moves by itself, which what follows a scroll doesn't.
pub fn is_moving(doc: &BaseDocument) -> bool {
    doc.motions().values().any(|m| m.timeline == Timeline::Time)
}

/// The motions of all elements that have one, and whether anything is animated beside them.
pub fn motions(
    doc: &BaseDocument,
    tracks: &HashMap<NodeId, Vec<Track>>,
) -> (HashMap<NodeId, Motion>, bool) {
    let mut has_others = false;
    let scale = doc.viewport().scale();
    let is_scrolled_by_display = doc.viewport().pointer == Some(Pointer::Coarse);
    let mut motions = HashMap::new();
    let mut sets: HashMap<NodeId, ElementAnimationSet> = tracks
        .keys()
        .map(|id| (*id, ElementAnimationSet::default()))
        .collect();
    for (key, all) in doc.animations().sets.read().iter() {
        let mut set = ElementAnimationSet::default();
        for transition in all.transitions.iter().filter(|t| is_running(&t.state)) {
            if key.pseudo_element.is_none() && is_move(transition.property_animation.property_id())
            {
                set.transitions.push(transition.clone());
            } else {
                has_others = true;
            }
        }
        let running = all.animations.iter().filter(|a| is_running(&a.state));
        set.animations.extend(running.cloned());
        let starts = set.animations.iter().map(|a| a.started_at);
        for map in starts.filter_map(|at| set.get_value_map_for_active_animations(at)) {
            has_others |= !map.keys().all(|property| is_move(property.as_borrowed()));
        }
        let id = doc.tree().id_from_opaque(key.node);
        if key.pseudo_element.is_some() {
            has_others |= !set.animations.is_empty();
        } else if !set.is_empty() {
            sets.insert(id, set);
        } else if is_scrolled_by_display
            && !sets.contains_key(&id)
            && let Some(node) = doc.get_node(id)
            && let Some(motion) = scroll_motion(doc, node, key, all, scale)
        {
            motions.insert(id, motion);
        }
    }
    for (id, set) in sets {
        let Some(node) = doc.get_node(id) else {
            continue;
        };
        let tracks = tracks.get(&id).map_or(&[][..], |tracks| tracks);
        match (Mover { node, set, tracks }).motion(scale) {
            Some(motion) => drop(motions.insert(id, motion)),
            None => has_others = true,
        }
    }
    (motions, has_others)
}
