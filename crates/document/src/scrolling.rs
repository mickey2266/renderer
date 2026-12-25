//! What a finger scrolls, which the page's painter and whatever shows it have to agree on.
use crate::Document;
use blitz_dom::{Point, ScrollLayers};

/// Where something is scrolled to and how far it can be, in CSS pixels across and down.
#[derive(Clone, Copy, Debug)]
pub struct ScrollPlace {
    pub number: u32,
    /// What scenes know it by.
    pub id: u64,
    pub at: [f64; 2],
    pub min: [f64; 2],
    pub max: [f64; 2],
}

impl Document {
    /// What is being scrolled, more of which is painted than shows, and how fast in CSS pixels a second.
    pub fn set_scrolling(&mut self, scrolling: Option<(u32, [f64; 2])>) {
        let scrolling =
            scrolling.and_then(|(number, [x, y])| Some((self.id(number)?, Point { x, y })));
        let layers = ScrollLayers {
            scrolling,
            ..self.doc.scroll_layers()
        };
        self.doc.set_scroll_layers(layers);
    }

    /// Of these, and of whatever else something goes along with.
    pub fn scroll_places(&self, mut numbers: Vec<u32>) -> Vec<ScrollPlace> {
        let along = self.doc.motions().values().filter_map(|m| m.along);
        for scroller in along.filter_map(|along| self.number(Some(along.scroller))) {
            if !numbers.contains(&scroller) {
                numbers.push(scroller);
            }
        }
        let place = |number: u32| {
            let id = self.id(number)?;
            let (at, min, max) = self.doc.scroll_extent(id);
            Some(ScrollPlace {
                number,
                id: id.as_u64(),
                at: [at.x, at.y],
                min: [min.x, min.y],
                max: [max.x, max.y],
            })
        };
        numbers.into_iter().filter_map(place).collect()
    }

    /// Says whether that moved it.
    pub fn scroll_by(&mut self, number: u32, [x, y]: [f64; 2]) -> bool {
        let was = self.metrics(number).scroll;
        self.scroll_to(number, was.0 + x, was.1 + y);
        self.metrics(number).scroll != was
    }
}
