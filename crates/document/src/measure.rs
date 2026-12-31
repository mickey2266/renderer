use crate::{Document, ROOT};
use blitz_dom::local_name;
use blitz_dom::{BaseDocument, Node};
use blitz_traits::node_id::NodeId;
use kurbo::{Affine, Rect, Size, Vec2};

/// A node's sizes, in CSS pixels. The root's scroll and client boxes are the window's.
#[derive(Default)]
pub struct Metrics {
    pub scroll: (f64, f64),
    pub scroll_min: (f64, f64),
    pub scroll_size: (f64, f64),
    pub client_size: (f64, f64),
    pub offset: (f64, f64),
    pub offset_size: (f64, f64),
}

#[derive(Clone, Copy, PartialEq)]
pub struct Reach {
    pub offset: Vec2,
    pub min: Vec2,
    pub max: Vec2,
}

impl Reach {
    pub fn clamp(&self, offset: Vec2) -> Vec2 {
        Vec2::new(
            offset.x.clamp(self.min.x, self.max.x),
            offset.y.clamp(self.min.y, self.max.y),
        )
    }
}

/// A watched box whose size changed.
pub struct Resized {
    pub node: u32,
    pub client_size: (f32, f32),
    pub border_size: (f32, f32),
}

impl Document {
    /// Where a node shows in the window, scrolling and transforms included.
    pub fn rect(&mut self, number: u32) -> Rect {
        self.settle();
        self.id(number)
            .and_then(|id| rect_of(&self.doc, id))
            .unwrap_or_default()
    }

    pub fn is_displayed(&mut self, number: u32) -> bool {
        self.settle();
        self.id(number)
            .is_some_and(|id| is_displayed(&self.doc, id) && !is_skipped(&self.doc, id))
    }

    pub fn offset_parent(&mut self, number: u32) -> Option<u32> {
        self.settle();
        let id = self.id(number)?;
        let doc: &BaseDocument = &self.doc;
        let node = doc.get_node(id)?;
        let is_body = node.data.is_element_with_tag_name(&local_name!("body"));
        if number == ROOT || is_body || !is_displayed(doc, id) {
            return None;
        }
        self.number(Some(node.offset_parent()?.id))
    }

    pub fn metrics(&mut self, number: u32) -> Metrics {
        self.settle();
        let doc: &BaseDocument = &self.doc;
        let node = self.nodes.get(&number).and_then(|id| doc.get_node(*id));
        let Some(node) = node.filter(|n| n.is_element() && n.primary_styles().is_some()) else {
            return Metrics::default();
        };
        let offset = doc.offset_rect(node.id);
        let (scroll_min, _) = node.scroll_range();
        let mut metrics = Metrics {
            scroll: (node.scroll_offset().x, node.scroll_offset().y),
            scroll_min: (scroll_min.x, scroll_min.y),
            scroll_size: (node.scroll_width() as f64, node.scroll_height() as f64),
            client_size: (node.client_width() as f64, node.client_height() as f64),
            offset: offset.as_ref().map_or((0.0, 0.0), |o| (o.x, o.y)),
            offset_size: offset.as_ref().map_or((0.0, 0.0), |o| (o.width, o.height)),
        };
        if number == ROOT {
            let scroll = doc.viewport_scroll();
            let (width, height) = doc.viewport().window_size;
            let scale = doc.viewport().scale_f64();
            let window = (width as f64 / scale, height as f64 / scale);
            let page = node.final_layout().size.height as f64;
            metrics.scroll = (scroll.x, scroll.y);
            metrics.scroll_min = (0.0, 0.0);
            metrics.client_size = window;
            metrics.scroll_size.0 = metrics.scroll_size.0.max(window.0);
            metrics.scroll_size.1 = metrics.scroll_size.1.max(window.1).max(page);
        }
        metrics
    }

    /// Scrolls as far as there is to scroll.
    pub fn scroll_to(&mut self, number: u32, x: f64, y: f64) {
        let Metrics {
            scroll_min: min,
            scroll_size,
            client_size,
            ..
        } = self.metrics(number);
        let x = x.clamp(min.0, min.0 + (scroll_size.0 - client_size.0).max(0.0));
        let y = y.clamp(min.1, min.1 + (scroll_size.1 - client_size.1).max(0.0));
        if y > 0.0 {
            self.scrolled.insert(number);
        } else {
            self.scrolled.remove(&number);
        }
        if number == ROOT {
            let mut scroll = self.doc.viewport_scroll();
            (scroll.x, scroll.y) = (x, y);
            self.doc.set_viewport_scroll(scroll);
            self.is_current &= !self.doc.has_scroll_timelines();
            return;
        }
        let Some(id) = self.id(number) else { return };
        if let Some(node) = self.doc.get_node_mut(id) {
            let offset = node.scroll_offset_mut();
            (offset.x, offset.y) = (x, y);
            // Whether its drawing can be kept depends on it being scrolled.
            node.paint_weight.set((0, 0));
        }
        self.is_settled = false;
    }

    pub fn scroll_key(&self, number: u32) -> Option<u64> {
        self.id(number).map(NodeId::as_u64)
    }

    /// In device pixels.
    pub fn reach(&mut self, key: u64) -> Option<Reach> {
        let number = self.number(Some(NodeId::from_u64(key)))?;
        let m = self.metrics(number);
        let scale = self.shape.scale as f64;
        let [offset, min, room] = [
            m.scroll,
            m.scroll_min,
            (
                m.scroll_size.0 - m.client_size.0,
                m.scroll_size.1 - m.client_size.1,
            ),
        ]
        .map(|(x, y)| Vec2::new(x, y));
        Some(Reach {
            offset: offset * scale,
            min: min * scale,
            max: (min + Vec2::new(room.x.max(0.0), room.y.max(0.0))) * scale,
        })
    }

    /// In device pixels. Answers with where it ended up.
    pub fn scroll_shown(&mut self, key: u64, to: Vec2) -> Vec2 {
        let Some(number) = self.number(Some(NodeId::from_u64(key))) else {
            return to;
        };
        let to = to / self.shape.scale as f64;
        self.scroll_to(number, to.x, to.y);
        self.held.push(number);
        self.reach(key).map_or(to, |reach| reach.offset)
    }

    pub fn computed_style(&mut self, number: u32, property: &str) -> String {
        self.settle();
        self.id(number)
            .map(|id| self.doc.resolved_style_value(id, property))
            .unwrap_or_default()
    }

    /// What the node's properties are on their way to, each on a line after its name and a tab.
    pub fn transitions(&mut self, number: u32) -> String {
        self.settle();
        let ends = self.id(number).map(|id| self.doc.transition_ends(id));
        ends.unwrap_or_default()
            .iter()
            .map(|(name, end)| format!("{name}\t{end}\n"))
            .collect()
    }

    pub fn watch_size(&mut self, number: u32, is_watched: bool) {
        if is_watched {
            self.watched.insert(number, [f32::NAN; 4]);
        } else {
            self.watched.remove(&number);
        }
    }

    pub fn take_resized(&mut self) -> Vec<Resized> {
        let Self {
            watched,
            nodes,
            doc,
            ..
        } = self;
        let mut out = Vec::new();
        for (&number, last) in watched {
            let Some(node) = nodes.get(&number).and_then(|id| doc.get_node(*id)) else {
                continue;
            };
            let border = node.final_layout().size;
            let (width, height) = (node.client_width(), node.client_height());
            let now = [width, height, border.width, border.height];
            if now != *last {
                *last = now;
                out.push(Resized {
                    node: number,
                    client_size: (width, height),
                    border_size: (border.width, border.height),
                });
            }
        }
        out
    }
}

fn outwards(doc: &BaseDocument, id: NodeId) -> impl Iterator<Item = &Node> {
    let tree = doc.tree();
    std::iter::successors(tree.get(id), |node| node.parent.and_then(|id| tree.get(id)))
}

fn is_displayed(doc: &BaseDocument, id: NodeId) -> bool {
    let is_hidden = |node: &Node| node.display_style().is_none_or(|display| display.is_none());
    !outwards(doc, id).any(|node| node.is_element() && is_hidden(node))
}

fn is_skipped(doc: &BaseDocument, id: NodeId) -> bool {
    outwards(doc, id).skip(1).any(Node::skips_contents)
}

/// Nothing for a hidden box, which still has its last layout.
pub(crate) fn rect_of(doc: &BaseDocument, id: NodeId) -> Option<Rect> {
    let tree = doc.tree();
    if !is_displayed(doc, id) {
        return None;
    }
    let node = tree.get(id)?;
    let size = node.final_layout().size;
    let mut own = Size::new(size.width as f64, size.height as f64).to_rect();
    let mut at = Some(id);
    if doc.inline_fragment_rects(id).is_some() {
        // An inline element has only its lines' boxes.
        let lines = node.inline_root_ancestor()?.id;
        let (inner, outer) = (
            doc.get_client_bounding_rect(id)?,
            doc.get_client_bounding_rect(lines)?,
        );
        let corner = (inner.x - outer.x, inner.y - outer.y);
        own = Rect::from_origin_size(corner, (inner.width, inner.height));
        at = Some(lines);
    }
    Some(to_window(doc, at?, node).transform_rect_bbox(own))
}

/// Takes a point in a shown box, from its border box's corner, to the window, in CSS pixels.
pub(crate) fn box_to_window(doc: &BaseDocument, id: NodeId) -> Option<Affine> {
    let node = doc.tree().get(id)?;
    is_displayed(doc, id).then(|| to_window(doc, id, node))
}

/// Unless `anchor` stays in place, the page's scroll moves it too.
fn to_window(doc: &BaseDocument, from: NodeId, anchor: &Node) -> Affine {
    let tree = doc.tree();
    let mut at = Some(from);
    let scale = doc.viewport().scale_f64();
    let mut to_page = Affine::IDENTITY;
    while let Some(node) = at.and_then(|id| tree.get(id)) {
        let place = node.placement();
        let [a, b, c, d, x, y] = node
            .transform()
            .as_deref()
            .copied()
            .unwrap_or_default()
            .as_coeffs();
        let transform = Affine::new([a, b, c, d, x / scale, y / scale]);
        to_page = Affine::translate((place.x as f64, place.y as f64)) * transform * to_page;
        at = node.containing_block();
        if let Some(parent) = at.and_then(|id| tree.get(id)) {
            let scroll = parent.scroll_offset();
            to_page = Affine::translate((-scroll.x, -scroll.y)) * to_page;
        }
    }
    if anchor.is_viewport_anchored() {
        return to_page;
    }
    let scroll = tree.viewport_scroll();
    Affine::translate((-scroll.x, -scroll.y)) * to_page
}
