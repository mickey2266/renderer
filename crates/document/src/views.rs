//! View transitions: elements as they were on the screen, and as they are, in boxes of an overlay.
use crate::{Document, motion};
use blitz_dom::{ScrollLayers, View, ViewTransition};
use blitz_traits::node_id::NodeId;
use kurbo::Point;
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Parts {
    places: blitz_paint::Places,
    corners: HashMap<u32, Point>,
}

pub enum Shown {
    /// What `Document::paint_part` painted for the element.
    Old(u32),
    New(u32),
}

impl Document {
    /// Has the page painted without `parts`, for `paint_part`.
    pub fn take_apart(&mut self, parts: &[u32]) {
        let ids: HashSet<NodeId> = parts.iter().filter_map(|part| self.id(*part)).collect();
        self.doc.set_painted_apart(ids);
        self.is_settled = false;
        self.parts = Parts::default();
    }

    /// Paints one of the parts, or the page for the root, which has to come before what is inside it.
    pub fn paint_part(&mut self, part: u32, scene: &mut impl anyrender::PaintScene) {
        self.settle();
        let Some(id) = self.id(part) else { return };
        let (width, height) = self.shape.size;
        // It stays as it is now, wherever the page scrolls to.
        let layers = self.doc.scroll_layers();
        self.doc.set_scroll_layers(ScrollLayers::default());
        let places = &mut self.parts.places;
        let corner = blitz_paint::paint_part(scene, &self.doc, id, places, width, height);
        self.doc.set_scroll_layers(layers);
        self.parts
            .corners
            .extend(corner.map(|corner| (part, corner)));
    }

    /// Paints `overlay` in place of the page, with something shown in each of `boxes`.
    pub fn show_views(&mut self, overlay: u32, boxes: &[(u32, Shown)]) {
        let Some(overlay) = self.id(overlay) else {
            return;
        };
        let view = |shown: &Shown| match shown {
            Shown::Old(part) => self.parts.corners.get(part).map(|corner| View::Kept {
                id: *part as u64,
                origin: *corner,
            }),
            Shown::New(part) => self.id(*part).map(View::Live),
        };
        let views = boxes
            .iter()
            .filter_map(|(number, shown)| Some((self.id(*number)?, view(shown)?)))
            .collect();
        self.doc
            .set_view_transition(Some(ViewTransition { overlay, views }));
        self.is_settled = false;
    }

    pub fn end_views(&mut self) {
        self.doc.set_view_transition(None);
        self.is_settled = false;
    }

    pub fn is_animated(&self, number: u32) -> bool {
        let Some(top) = self.id(number) else {
            return false;
        };
        let parent = |id: &NodeId| self.doc.get_node(*id)?.parent;
        let sets = self.doc.animations().sets.read();
        sets.iter().any(|(key, set)| {
            let id = self.doc.tree().id_from_opaque(key.node);
            set.animations.iter().any(|a| motion::is_running(&a.state))
                && std::iter::successors(Some(id), parent).any(|id| id == top)
        })
    }
}
