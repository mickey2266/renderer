//! A page as the CSS engine sees it. Nodes go by numbers the caller gives them.
mod anchor;
mod faces;
mod field;
#[cfg(feature = "system-fonts")]
mod fonts;
mod measure;
mod motion;
mod pace;
mod pointer;
mod resources;
mod select;
mod sheet;
mod views;

pub use blitz_dom::parse_transform_matrix;
pub use blitz_traits::shell::Pointer;
pub use faces::{FontSource, is_font};
pub use field::{Edit, FieldBoxes, FieldState, Pick, To};
pub use measure::{Metrics, Reach, Resized};
pub use motion::Span;
pub use pace::Pace;
pub use pointer::Phase;
pub use resources::{Picture, Resources};
pub use views::Shown;

use blitz_dom::{DocumentConfig, LocalName, QualName, UserAgentStylesheet, local_name, ns};
use blitz_html::HtmlDocument;
use blitz_traits::events::DomEventData;
use blitz_traits::node_id::NodeId;
use blitz_traits::shell::{ColorScheme, Viewport};
use blitz_traits::time::Timestamp;
use motion::Track;
use parley::FontFamilyName;
use resources::Provider;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant};
use style::device::Device;

/// The file of the first family of a CSS `font-family` list that the system has, and the face's index in it, once a
/// page has started.
pub fn font_file(families: &str, bold: bool) -> Option<(PathBuf, u32)> {
    let mut names = FontFamilyName::parse_css_list(families).flatten();
    names.find_map(|name| system_font(&name, bold))
}

/// The file of a system font with `ch` and the face's index in it, once a page has started: `family`'s if it has it,
/// else one the page would fall back on.
pub fn font_file_with(family: &str, ch: char) -> Option<(PathBuf, u32)> {
    #[cfg(feature = "system-fonts")]
    return fonts::file_with(family, ch);
    #[cfg(not(feature = "system-fonts"))]
    {
        let _ = (family, ch);
        None
    }
}

fn system_font(name: &FontFamilyName, bold: bool) -> Option<(PathBuf, u32)> {
    #[cfg(feature = "system-fonts")]
    return fonts::file(name, bold);
    #[cfg(not(feature = "system-fonts"))]
    {
        let _ = (name, bold);
        None
    }
}

/// Times closer than this many ms are the same.
const SAME: f64 = 1e-3;
/// In ms.
const FRAME: f64 = 16.0;

/// The numbers every document starts with.
pub const ROOT: u32 = 1;
pub const HEAD: u32 = 2;
pub const BODY: u32 = 3;

/// What a layout did that the page has listeners for.
pub struct Moved {
    pub node: u32,
    pub event: &'static str,
    /// The property or the animation.
    pub name: String,
}

/// What the page takes of its window.
#[derive(Clone, Copy, PartialEq)]
pub struct Shape {
    /// In device pixels, with how many of those a CSS pixel is.
    pub size: (u32, u32),
    pub scale: f32,
    /// What bars, corners and the like cover of each side, in device pixels: top, right, bottom and left.
    pub insets: [f32; 4],
    /// What an on-screen keyboard covers of the bottom, in device pixels. The page is laid out above it.
    pub keyboard: f32,
}

impl Shape {
    pub fn new(size: (u32, u32), scale: f32) -> Self {
        Self {
            size,
            scale,
            insets: [0.0; 4],
            keyboard: 0.0,
        }
    }

    pub fn page_size(&self) -> (u32, u32) {
        let height = (self.size.1 as f32 - self.keyboard).max(1.0);
        (self.size.0, height as u32)
    }

    fn page_insets(&self) -> [f32; 4] {
        let [top, right, bottom, left] = self.insets;
        [top, right, (bottom - self.keyboard).max(0.0), left]
    }

    fn place(&self, viewport: Viewport) -> Viewport {
        Device::set_safe_area_insets(self.page_insets().map(|inset| inset / self.scale));
        Viewport {
            window_size: self.page_size(),
            hidpi_scale: self.scale,
            ..viewport
        }
    }
}

/// The system's settings that the page's media queries ask after.
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Preferences {
    pub reduced_motion: bool,
    pub more_contrast: bool,
}

/// When the page has to be painted again.
pub struct Next {
    pub is_now: bool,
    /// When something that moves by itself gets to its end, in ms.
    pub at: Option<f64>,
}

pub struct Document {
    doc: HtmlDocument,
    has_answered: Arc<AtomicBool>,
    nodes: HashMap<u32, NodeId>,
    numbers: HashMap<NodeId, u32>,
    /// Boxes whose size is watched, with the size last told.
    watched: HashMap<u32, [f32; 4]>,
    scrolled: HashSet<u32>,
    /// Scrolled by a layout or the display, which the page is yet to be told.
    held: Vec<u32>,
    tracks: HashMap<NodeId, Vec<Track>>,
    parts: views::Parts,
    faces: HashMap<u32, faces::Face>,
    shape: Shape,
    /// Whether styles and layout have what scripts changed.
    is_settled: bool,
    /// Whether they are as of `now`.
    is_current: bool,
    began: Instant,
    /// In ms since it began.
    now: f64,
    /// How much further the screen is than the clock, as frames wait their turn to be shown.
    ahead: f64,
    pace: Pace,
    /// Whether time may move on before the next read.
    is_late: bool,
    /// When it was last painted, and the last that anything it showed then began.
    painted: f64,
    last_begun: f64,
}

fn attribute(name: &str) -> QualName {
    QualName::new(None, ns!(), LocalName::from(name))
}

impl Document {
    /// An empty page.
    pub fn new(
        shape: Shape,
        pointer: Pointer,
        preferences: Preferences,
        resources: Arc<dyn Resources>,
        began: Instant,
    ) -> Self {
        let viewport = shape.place(Viewport {
            pointer: Some(pointer),
            reduced_motion: preferences.reduced_motion,
            more_contrast: preferences.more_contrast,
            ..Viewport::new(0, 0, 1.0, ColorScheme::Dark)
        });
        let has_answered = Arc::new(AtomicBool::new(false));
        let provider = Provider {
            resources,
            has_answered: has_answered.clone(),
        };
        let config = DocumentConfig {
            base_url: Some("file:///".into()),
            ua_stylesheets: vec![
                UserAgentStylesheet::default_sheet(),
                UserAgentStylesheet::parse(include_str!("views.css")),
            ],
            net_provider: Some(Arc::new(provider)),
            viewport: Some(viewport),
            #[cfg(feature = "system-fonts")]
            font_ctx: Some(fonts::system()),
            ..Default::default()
        };
        let empty = "<!doctype html><html><head></head><body></body></html>";
        let doc = HtmlDocument::from_html(empty, config);
        let own = [
            (ROOT, doc.root_element().id),
            (HEAD, doc.find_head_node().unwrap().id),
            (BODY, doc.find_body_node().unwrap().id),
        ];
        Self {
            nodes: own.into_iter().collect(),
            numbers: own.into_iter().map(|(number, id)| (id, number)).collect(),
            watched: HashMap::new(),
            scrolled: HashSet::new(),
            held: Vec::new(),
            tracks: HashMap::new(),
            parts: views::Parts::default(),
            faces: HashMap::new(),
            shape,
            is_settled: false,
            is_current: false,
            began,
            now: 0.0,
            ahead: 0.0,
            pace: Pace::default(),
            is_late: false,
            painted: 0.0,
            last_begun: 0.0,
            has_answered,
            doc,
        }
    }

    pub fn resize(&mut self, shape: Shape) {
        let viewport = shape.place(self.doc.viewport().clone());
        self.doc.set_viewport(viewport);
        if shape.page_insets() != self.shape.page_insets() || shape.scale != self.shape.scale {
            self.doc.restyle_all();
        }
        self.shape = shape;
        self.is_settled = false;
    }

    pub fn prefer(&mut self, preferences: Preferences) {
        let viewport = Viewport {
            reduced_motion: preferences.reduced_motion,
            more_contrast: preferences.more_contrast,
            ..self.doc.viewport().clone()
        };
        self.doc.set_viewport(viewport);
        self.is_settled = false;
    }

    pub fn size(&self) -> (u32, u32) {
        self.shape.size
    }

    pub fn scale(&self) -> f32 {
        self.shape.scale
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    fn note(&mut self, number: u32, id: NodeId) {
        self.nodes.insert(number, id);
        self.numbers.insert(id, number);
    }

    fn id(&self, number: u32) -> Option<NodeId> {
        self.nodes.get(&number).copied()
    }

    fn number(&self, id: Option<NodeId>) -> Option<u32> {
        self.numbers.get(&id?).copied()
    }

    pub fn create_element(&mut self, number: u32, tag: &str, is_svg: bool) {
        let space = if is_svg { ns!(svg) } else { ns!(html) };
        let name = QualName::new(None, space, LocalName::from(tag));
        let id = self.doc.mutate().create_element(name, vec![]);
        self.note(number, id);
    }

    pub fn create_text(&mut self, number: u32, text: &str) {
        let id = self.doc.mutate().create_text_node(text);
        self.note(number, id);
    }

    pub fn set_text(&mut self, number: u32, text: &str) {
        let Some(id) = self.id(number) else { return };
        self.doc.mutate().set_node_text(id, text);
        self.is_settled = false;
        let parent = self.doc.get_node(id).and_then(|n| n.parent);
        let is_style = |id: &NodeId| {
            let node = self.doc.get_node(*id);
            node.is_some_and(|n| n.data.is_element_with_tag_name(&local_name!("style")))
        };
        if let Some(style) = parent.filter(is_style) {
            self.doc.process_style_element(style);
        }
    }

    pub fn set_rules(&mut self, number: u32, css: &str) {
        let Some(id) = self.id(number) else { return };
        self.doc.set_style_element_css(id, css);
        self.is_settled = false;
    }

    pub fn set_attribute(&mut self, number: u32, name: &str, value: Option<&str>) {
        let Some(id) = self.id(number) else { return };
        let mut doc = self.doc.mutate();
        match value {
            Some(value) => doc.set_attribute(id, attribute(name), value),
            None => doc.clear_attribute(id, attribute(name)),
        }
        drop(doc);
        // Setting a value puts the caret at its end, which has to stay in view.
        if name == "value" && self.doc.get_focussed_node_id() == Some(id) {
            self.doc.clamp_text_input_scroll(id);
        }
        self.is_settled = false;
    }

    /// Sets one property of the node's own style.
    pub fn set_style(&mut self, number: u32, property: &str, value: Option<&str>) {
        let Some(id) = self.id(number) else { return };
        let mut doc = self.doc.mutate();
        match value {
            Some(value) => doc.set_style_property(id, property, value),
            None => doc.remove_style_property(id, property),
        }
        drop(doc);
        self.is_settled = false;
    }

    pub fn supports(&self, condition: &str) -> bool {
        self.doc.css_supports_condition(condition)
    }

    /// Fills a `<style>` that isn't in the page yet with a file's sheet.
    pub fn set_sheet(&mut self, number: u32, path: &str, css: &str) {
        let Some(id) = self.id(number) else { return };
        let css = sheet::prepare(css, path);
        let mut doc = self.doc.mutate();
        let text = doc.create_text_node(&css);
        doc.append_children(id, &[text]);
    }

    /// Moves a node from wherever it is to the end of its parent, or before another child.
    pub fn insert(&mut self, parent: u32, number: u32, before: Option<u32>) {
        let (Some(parent), Some(id)) = (self.id(parent), self.id(number)) else {
            return;
        };
        let before = before.and_then(|n| self.id(n));
        let mut doc = self.doc.mutate();
        if doc.node_has_parent(id) {
            doc.remove_node(id);
        }
        match before.filter(|next| doc.parent_id(*next) == Some(parent)) {
            Some(next) => doc.insert_nodes_before(next, &[id]),
            None => doc.append_children(parent, &[id]),
        }
        drop(doc);
        self.is_settled = false;
    }

    /// Takes a node out of the page, to be put back or forgotten.
    pub fn remove(&mut self, number: u32) {
        let Some(id) = self.id(number) else { return };
        let mut doc = self.doc.mutate();
        if doc.node_has_parent(id) {
            doc.remove_node(id);
        }
        drop(doc);
        self.is_settled = false;
    }

    /// Drops a removed node and everything in it, whose numbers are free again.
    pub fn forget(&mut self, number: u32) {
        let Some(id) = self.id(number) else { return };
        let Self {
            doc,
            nodes,
            numbers,
            watched,
            scrolled,
            tracks,
            ..
        } = self;
        doc.mutate().remove_and_drop_node_with(id, &mut |gone| {
            tracks.remove(&gone);
            if let Some(number) = numbers.remove(&gone) {
                nodes.remove(&number);
                watched.remove(&number);
                scrolled.remove(&number);
            }
        });
        self.is_settled = false;
    }

    pub fn set_focus(&mut self, number: Option<u32>) {
        match number.and_then(|n| self.id(n)) {
            Some(id) => drop(self.doc.set_focus_to(id)),
            None => self.doc.clear_focus(),
        }
        // The caller tells of focus itself.
        while self.doc.pop_pending_event().is_some() {}
        self.is_settled = false;
    }

    /// Animates a property for a script, and says whether it does so by itself. If not, the script has to
    /// set every value. An animation with several properties does this for each.
    pub fn animate(
        &mut self,
        number: u32,
        animation: u32,
        property: &str,
        values: &str,
        span: Span,
        is_timed: bool,
    ) -> bool {
        let track = Track::new(&self.doc, animation, property, values, span, is_timed);
        let (Some(id), Some(track)) = (self.id(number), track) else {
            return false;
        };
        self.tracks.entry(id).or_default().push(track);
        self.play(id);
        true
    }

    /// Leaves the properties as they are.
    pub fn stop_animating(&mut self, number: u32, animation: u32) {
        let Some(id) = self.id(number) else { return };
        if let Some(tracks) = self.tracks.get_mut(&id) {
            tracks.retain(|track| track.id != animation);
            if tracks.is_empty() {
                self.tracks.remove(&id);
            }
            self.is_settled = false;
        }
    }

    fn play(&mut self, id: NodeId) {
        let mut doc = self.doc.mutate();
        for track in self.tracks.get(&id).into_iter().flatten() {
            doc.set_style_property(id, &track.property, track.css_at(self.now));
        }
        self.is_current = false;
    }

    /// Lets what scripts read next have moved on, as it has on the screen, but by the same time until this
    /// is called again. A clock left standing over a frame catches up too, or a transition that a change
    /// starts would begin in the past and be over by its first frame.
    pub fn let_time_pass(&mut self) {
        self.is_late = motion::is_moving(&self.doc) || self.elapsed() - self.now > FRAME;
    }

    fn elapsed(&self) -> f64 {
        self.began.elapsed().as_secs_f64() * 1e3
    }

    /// The time that everything is read at, in ms.
    pub fn time(&mut self) -> f64 {
        if std::mem::take(&mut self.is_late) {
            self.move_on(self.clock());
        }
        self.now
    }

    /// The time by now, which is the screen's while something moves on it.
    pub fn clock(&self) -> f64 {
        let is_moving = motion::is_moving(&self.doc);
        self.elapsed() + if is_moving { self.ahead } else { 0.0 }
    }

    fn move_on(&mut self, now: f64) {
        self.now = self.now.max(now);
        let at = Duration::from_secs_f64(self.now / 1e3);
        self.doc.set_frame_time(Timestamp::from_duration(at));
        let ids: Vec<NodeId> = self.tracks.keys().copied().collect();
        for id in ids {
            self.play(id);
        }
        self.is_current = false;
    }

    fn resolve(&mut self) {
        self.has_answered.store(false, Relaxed);
        self.doc.resolve_at_frame_time();
        // A picture named by a style is asked for as that is resolved. One that is there at once, such as a data URL's,
        // would otherwise not show until something else has the page painted again.
        if self.has_answered.swap(false, Relaxed) {
            self.doc.resolve_at_frame_time();
        }
    }

    /// Brings styles and layout up to date.
    fn settle(&mut self) {
        self.time();
        if self.is_settled && self.is_current {
            return;
        }
        let anchors = if self.is_settled {
            Vec::new()
        } else {
            self.anchors()
        };
        (self.is_settled, self.is_current) = (true, true);
        self.resolve();
        self.hold(anchors);
    }

    /// Says when what was last painted was first shown, which is when what began with it did. Answers with
    /// how much later that is, if a script has to know.
    pub fn show(&mut self, pace: Pace) -> Option<f64> {
        self.pace = pace;
        let at = pace.last;
        let late = at - self.painted;
        self.ahead = at - self.elapsed();
        self.last_begun = at;
        // Only what began with it: what an earlier one was shown at can be past when this one was painted.
        let with_frame = self.painted - SAME..=self.painted + SAME;
        motion::begin(&self.doc, with_frame.clone(), at);
        let tracks = self.tracks.values_mut().flatten();
        let mut begun = tracks
            .filter(|t| !t.is_timed && with_frame.contains(&t.span.start))
            .peekable();
        let has_any = begun.peek().is_some();
        for track in begun {
            track.span.start += late;
            track.span.end += late;
        }
        has_any.then_some(late)
    }

    /// Moves time on to when a frame begun now is seen, and stops it there until scripts are run for something
    /// else.
    pub fn begin_frame(&mut self) -> f64 {
        self.is_late = false;
        let seen = self.pace.next(self.elapsed());
        self.move_on(seen.unwrap_or_else(|| self.clock()));
        self.now
    }

    pub fn run_animations(&mut self) {
        if !self.doc.animations().sets.read().is_empty() {
            self.settle();
        }
    }

    pub fn prepare(&mut self) -> Next {
        self.settle();
        motion::begin(&self.doc, self.last_begun + SAME..=f64::INFINITY, self.now);
        (self.painted, self.last_begun) = (self.now, self.now);
        let (motions, has_others) = motion::motions(&self.doc, &self.tracks);
        if self.doc.set_motions(motions) {
            self.resolve();
        }
        self.doc.set_has_active_animations(has_others);
        let ends = self.doc.motions().values().filter_map(|m| m.end());
        Next {
            is_now: self.doc.is_animating(),
            at: ends.reduce(f64::min),
        }
    }
    pub fn take_moved(&mut self) -> Vec<Moved> {
        let scrolled = |node| Moved {
            node,
            event: "scroll",
            name: String::new(),
        };
        let mut moved: Vec<Moved> = self.held.drain(..).map(scrolled).collect();
        while let Some(event) = self.doc.pop_pending_event() {
            let (kind, name, pseudo_element) = match &event.data {
                DomEventData::TransitionStart(e) => {
                    ("transitionstart", &e.property_name, &e.pseudo_element)
                }
                DomEventData::TransitionEnd(e) => {
                    ("transitionend", &e.property_name, &e.pseudo_element)
                }
                DomEventData::TransitionCancel(e) => {
                    ("transitioncancel", &e.property_name, &e.pseudo_element)
                }
                DomEventData::AnimationStart(e) => {
                    ("animationstart", &e.animation_name, &e.pseudo_element)
                }
                DomEventData::AnimationCancel(e) => {
                    ("animationcancel", &e.animation_name, &e.pseudo_element)
                }
                DomEventData::AnimationEnd(e) => {
                    ("animationend", &e.animation_name, &e.pseudo_element)
                }
                DomEventData::Scroll(_) => {
                    moved.extend(self.number(Some(event.target)).map(scrolled));
                    continue;
                }
                _ => continue,
            };
            if let Some(node) = self
                .number(Some(event.target))
                .filter(|_| pseudo_element.is_empty())
            {
                moved.push(Moved {
                    node,
                    event: kind,
                    name: name.to_string(),
                });
            }
        }
        moved
    }

    pub fn paint(&mut self, scene: &mut impl anyrender::PaintScene) {
        let (width, height) = self.shape.size;
        blitz_paint::paint_scene(scene, &mut self.doc, 1.0, width, height, 0, 0);
    }
}
