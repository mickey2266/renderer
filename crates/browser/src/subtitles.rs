//! Canvases that libass draws subtitles on. The page's thread feeds their layers and the display's shows each picture
//! as the video's clock reaches it.

use paint::Painter;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use subtitles::{Layer, Order};

struct Shown {
    layer: Layer,
    /// The picture the canvas shows them as.
    key: u64,
    size: (u32, u32),
    /// Whether the display has a surface for that picture.
    is_open: bool,
}

#[derive(Default)]
struct Shared {
    shown: HashMap<u32, Shown>,
    /// The pictures of layers that are gone, for the display to let go of.
    closed: Vec<u64>,
    on_gpu: Option<bool>,
    cache_mb: i32,
}

/// By the canvases' nodes.
#[derive(Clone)]
pub struct Layers(Arc<Mutex<Shared>>);

impl Layers {
    pub fn new(cache_mb: i32) -> Self {
        Self(Arc::new(Mutex::new(Shared {
            cache_mb,
            ..Default::default()
        })))
    }

    /// Starts libass for the canvas or gives it another picture; false if libass can't start.
    pub fn open(
        &self,
        node: u32,
        key: u64,
        size: (u32, u32),
        wake: impl Fn() + Send + 'static,
    ) -> bool {
        let mut shared = self.0.lock().unwrap();
        if let Some(shown) = shared.shown.get_mut(&node) {
            let old = std::mem::replace(&mut shown.key, key);
            shown.size = size;
            shown.is_open = false;
            shown
                .layer
                .order(Order::FrameSize(size.0 as i32, size.1 as i32));
            shared.closed.push(old);
            return true;
        }
        let font = document::font_file("sans-serif", false)
            .and_then(|(path, _)| path.to_str().map(String::from));
        let fallback = Box::new(document::font_file_with);
        let Some(layer) = Layer::new(font, Some(fallback), shared.cache_mb, wake) else {
            return false;
        };
        layer.order(Order::FrameSize(size.0 as i32, size.1 as i32));
        let shown = Shown {
            layer,
            key,
            size,
            is_open: false,
        };
        shared.shown.insert(node, shown);
        true
    }

    pub fn order(&self, node: u32, order: Order) {
        if let Some(shown) = self.0.lock().unwrap().shown.get(&node) {
            shown.layer.order(order);
        }
    }

    pub fn set_clock(&self, node: u32, position_ms: f64, rate: f64) {
        if let Some(shown) = self.0.lock().unwrap().shown.get(&node) {
            shown.layer.set_clock(position_ms, rate);
        }
    }

    pub fn draw_on_gpu(&self, on_gpu: bool) {
        self.0.lock().unwrap().on_gpu = Some(on_gpu);
    }

    pub fn close(&self, node: u32) {
        let mut shared = self.0.lock().unwrap();
        let Some(shown) = shared.shown.remove(&node) else {
            return;
        };
        shared.closed.push(shown.key);
        // Its thread is let go of outside the lock, as the display waits on it.
        drop(shared);
        drop(shown);
    }

    pub fn close_all(&self) {
        let mut shared = self.0.lock().unwrap();
        let gone: Vec<Shown> = shared.shown.drain().map(|(_, shown)| shown).collect();
        shared.closed.extend(gone.iter().map(|shown| shown.key));
        drop(shared);
        drop(gone);
    }

    /// Draws the pictures due by `when`. Says whether any changed, and when the next is due.
    pub fn show(&self, painter: &mut Painter, when: Instant) -> (bool, Option<Instant>) {
        let mut shared = self.0.lock().unwrap();
        for key in shared.closed.drain(..) {
            painter.close_subtitles(key);
        }
        if let Some(on_gpu) = shared.on_gpu.take() {
            painter.draw_subtitles_on_gpu(on_gpu);
        }
        let (mut is_changed, mut next) = (false, None::<Instant>);
        for shown in shared.shown.values_mut() {
            if !shown.is_open {
                painter.open_subtitles(shown.key, shown.size);
                shown.is_open = true;
                is_changed = true;
            }
            let (picture, due) = shown.layer.take(when, Duration::ZERO);
            if let Some(picture) = picture {
                let retired = std::mem::take(&mut *shown.layer.retired().lock().unwrap());
                painter.show_subtitles(shown.key, &picture.picture, &retired);
                is_changed = true;
            }
            next = match (next, due) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
        }
        (is_changed, next)
    }
}
