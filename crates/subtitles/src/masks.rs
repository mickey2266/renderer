//! libass's masks, copied once and shared by the pictures that show them, as libass keeps its own only until it
//! renders again.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A block: masks laid out for the GPU to take in one upload, in shelves one under another. An empty row and column
/// after each mask keep another's texels from its edge.
pub const BLOCK_WIDTH: usize = 2048;
/// The most rows a picture's block has, which any atlas fits.
pub const BLOCK_ROWS: usize = 2048;
/// Rows from which a shared mask gets a texture of its own, as it would hold a block's for long.
pub const BLOCK_TALLEST: usize = 512;

/// Where the next mask of a block goes, the tallest given first.
#[derive(Default)]
pub struct Shelves {
    x: usize,
    y: usize,
    shelf: usize,
    width: usize,
}

impl Shelves {
    /// None when the block would be over `rows`.
    pub fn place(&mut self, width: usize, height: usize, rows: usize) -> Option<(usize, usize)> {
        let next = self.x + width > BLOCK_WIDTH;
        let top = if next {
            self.y + self.shelf + 1
        } else {
            self.y
        };
        if top + height >= rows {
            return None;
        }
        if next {
            *self = Self {
                y: top,
                width: self.width,
                ..Default::default()
            };
        }
        self.shelf = self.shelf.max(height);
        let at = (self.x, self.y);
        self.x += width + 1;
        self.width = self.width.max(self.x - 1);
        Some(at)
    }

    pub fn width(&self) -> usize {
        self.width + usize::from(self.width < BLOCK_WIDTH)
    }

    pub fn height(&self) -> usize {
        self.y + self.shelf + 1
    }
}

/// A mask that libass gave a cache id, which other pictures can show too.
pub struct Mask {
    /// Unique for as long as the process runs, as the GPU's places outlive the store's masks.
    pub id: u64,
    pub width: usize,
    pub height: usize,
    /// `width` by `height`, row after row.
    pub pixels: Box<[u8]>,
    retired: Arc<Mutex<Vec<u64>>>,
}

impl Drop for Mask {
    fn drop(&mut self) {
        self.retired.lock().unwrap().push(self.id);
    }
}

pub enum Source {
    Shared(Arc<Mask>),
    /// One libass gave no cache id, which no other picture can show: where it is in the picture's block.
    Own {
        x: usize,
        y: usize,
    },
}

pub struct Placed {
    pub source: Source,
    pub width: usize,
    pub height: usize,
    pub x: i32,
    pub y: i32,
    /// RGBA, the alpha counting transparency.
    pub color: u32,
}

/// A shared mask whose pixels the picture's block carries too, and where.
pub struct Carried {
    pub mask: Arc<Mask>,
    pub x: usize,
    pub y: usize,
}

/// A rendered moment's images, as placed masks.
pub struct Picture {
    pub id: u64,
    pub placed: Vec<Placed>,
    /// The masks new with the picture, in one block for the GPU to take at once: its own and copies of the shared.
    pub block: Vec<u8>,
    pub block_width: usize,
    pub block_height: usize,
    pub carried: Vec<Carried>,
    /// What its masks hold, the shared counted in full.
    pub bytes: usize,
    /// Of those, what no picture before it held.
    pub fresh_bytes: usize,
    spares: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl Picture {
    /// Of the images, the rectangle they cover: left, top, right, bottom.
    pub fn bounds(&self) -> Option<(i32, i32, i32, i32)> {
        self.placed.iter().fold(None, |b, p| {
            let (r, d) = (p.x + p.width as i32, p.y + p.height as i32);
            Some(match b {
                None => (p.x, p.y, r, d),
                Some((l, t, rr, dd)) => (l.min(p.x), t.min(p.y), rr.max(r), dd.max(d)),
            })
        })
    }
}

/// Fresh memory costs a fault for every page, so blocks let go of are taken again.
const SPARES: usize = 4;
const SPARE_LEAST: usize = 64 << 10;

impl Drop for Picture {
    fn drop(&mut self) {
        let block = std::mem::take(&mut self.block);
        if block.capacity() < SPARE_LEAST {
            return;
        }
        let mut spares = self.spares.lock().unwrap();
        if spares.len() < SPARES {
            spares.push(block);
        } else if let Some(least) = spares.iter_mut().min_by_key(|s| s.capacity())
            && least.capacity() < block.capacity()
        {
            *least = block;
        }
    }
}

/// The same view libass gives of a bitmap it keeps, as a clipped image shows part of one.
#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct Key {
    cache_id: u32,
    bitmap: usize,
    width: usize,
    height: usize,
    stride: usize,
}

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn new_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// Finding the masks nothing shows means looking at every mask, so it's done this many pictures apart, or once this
/// many times what is kept of them has been made since.
const TRIM_EVERY: u64 = 24;
const TRIM_PAST: usize = 2;

struct Kept {
    mask: Arc<Mask>,
    /// The picture that last showed it.
    used: u64,
}

/// An image of the picture being made.
struct Slot {
    /// The store's mask and whether it's new, its pixels still to copy; None for one the picture is to own.
    mask: Option<(Arc<Mask>, bool)>,
    /// In the picture's block, when that carries it.
    at: (usize, usize),
    in_block: bool,
}

pub struct MaskStore {
    masks: HashMap<Key, Kept>,
    pictures: u64,
    /// Bytes of masks nothing shows that are kept for when they show again.
    keep: usize,
    /// Bytes of the masks made since it last let go of any.
    made: usize,
    retired: Arc<Mutex<Vec<u64>>>,
    spares: Arc<Mutex<Vec<Vec<u8>>>>,
}

impl MaskStore {
    pub fn new(keep: usize) -> Self {
        Self {
            masks: HashMap::new(),
            pictures: 0,
            keep,
            made: 0,
            retired: Default::default(),
            spares: Default::default(),
        }
    }

    /// The ids of masks let go of since last asked, whose places on the GPU are free again.
    pub fn retired(&self) -> Arc<Mutex<Vec<u64>>> {
        self.retired.clone()
    }

    /// The images as a picture of placed masks, copying the masks the store hasn't got.
    pub fn picture(&mut self, images: &[ass::Image]) -> Picture {
        self.pictures += 1;
        let mut slots: Vec<Slot> = Vec::with_capacity(images.len());
        for image in images {
            let (width, height) = (image.width as usize, image.height as usize);
            let own = image.cache_id == 0 && width <= BLOCK_WIDTH && height <= BLOCK_ROWS;
            let mask = (!own).then(|| self.take(image));
            slots.push(Slot {
                mask,
                at: (0, 0),
                in_block: false,
            });
        }
        let mut tall: Vec<usize> = (0..images.len())
            .filter(|&i| match &slots[i].mask {
                None => true,
                Some((_, fresh)) => {
                    *fresh
                        && (images[i].width as usize) <= BLOCK_WIDTH
                        && (images[i].height as usize) < BLOCK_TALLEST
                }
            })
            .collect();
        tall.sort_by_key(|&i| std::cmp::Reverse(images[i].height));
        let mut shelves = Shelves::default();
        let mut placed_any = false;
        for (n, &i) in tall.iter().enumerate() {
            let (width, height) = (images[i].width as usize, images[i].height as usize);
            if let Some(at) = shelves.place(width, height, BLOCK_ROWS) {
                slots[i].at = at;
                slots[i].in_block = true;
                placed_any = true;
                continue;
            }
            // No room in the block for the rest: those that were to be the picture's own are the store's.
            for &left in &tall[n..] {
                if slots[left].mask.is_none() {
                    slots[left].mask = Some(self.take(&images[left]));
                }
            }
            break;
        }
        let (block_width, block_height) = if placed_any {
            (shelves.width(), shelves.height())
        } else {
            (0, 0)
        };
        let mut block = self.spare(block_width * block_height);
        let mut placed = Vec::with_capacity(images.len());
        let mut carried = Vec::new();
        let mut fresh_bytes = block.capacity();
        for (image, slot) in images.iter().zip(slots) {
            let Slot {
                mask,
                at: (bx, by),
                in_block,
            } = slot;
            let (width, height) = (image.width as usize, image.height as usize);
            if in_block {
                copy(image, &mut block[by * block_width + bx..], block_width);
            }
            let source = match mask {
                None => Source::Own { x: bx, y: by },
                Some((mask, fresh)) => {
                    if fresh {
                        fresh_bytes += mask.pixels.len();
                    }
                    if in_block {
                        carried.push(Carried {
                            mask: mask.clone(),
                            x: bx,
                            y: by,
                        });
                    }
                    Source::Shared(mask)
                }
            };
            placed.push(Placed {
                source,
                width,
                height,
                x: image.x,
                y: image.y,
                color: image.color,
            });
        }
        if self.pictures.is_multiple_of(TRIM_EVERY) || self.made > TRIM_PAST * self.keep {
            self.made = 0;
            self.trim();
        }
        let shared = placed.iter().filter_map(|p| match &p.source {
            Source::Shared(mask) => Some(mask.pixels.len()),
            Source::Own { .. } => None,
        });
        Picture {
            id: new_id(),
            bytes: block.capacity() + shared.sum::<usize>(),
            fresh_bytes,
            placed,
            block,
            block_width,
            block_height,
            carried,
            spares: self.spares.clone(),
        }
    }

    /// The image's mask, found or made; a made one is new.
    fn take(&mut self, image: &ass::Image) -> (Arc<Mask>, bool) {
        let (width, height) = (image.width as usize, image.height as usize);
        let key = Key {
            cache_id: image.cache_id,
            bitmap: image.bitmap.as_ptr() as usize,
            width,
            height,
            stride: image.stride,
        };
        // An image with no cache id has no lasting bitmap, so its copy isn't shared.
        if image.cache_id != 0
            && let Some(kept) = self.masks.get_mut(&key)
        {
            kept.used = self.pictures;
            return (kept.mask.clone(), false);
        }
        self.made += width * height;
        let mut pixels = vec![0; width * height].into_boxed_slice();
        copy(image, &mut pixels, width);
        let mask = Arc::new(Mask {
            id: new_id(),
            width,
            height,
            pixels,
            retired: self.retired.clone(),
        });
        if image.cache_id != 0 {
            let kept = Kept {
                mask: mask.clone(),
                used: self.pictures,
            };
            self.masks.insert(key, kept);
        }
        (mask, true)
    }

    /// Lets go of the masks nothing shows, the longest unshown first, past what is kept.
    fn trim(&mut self) {
        let mut unshown: Vec<(u64, Key, usize)> = self
            .masks
            .iter()
            .filter(|(_, k)| Arc::strong_count(&k.mask) == 1)
            .map(|(key, k)| (k.used, *key, k.mask.pixels.len()))
            .collect();
        let mut kept: usize = unshown.iter().map(|u| u.2).sum();
        if kept <= self.keep {
            return;
        }
        unshown.sort_unstable_by_key(|u| u.0);
        for (_, key, bytes) in unshown {
            if kept <= self.keep {
                break;
            }
            self.masks.remove(&key);
            kept -= bytes;
        }
    }

    /// Zeroed memory for a block of `bytes`: a spare's that isn't much more, or fresh.
    fn spare(&self, bytes: usize) -> Vec<u8> {
        let mut spares = self.spares.lock().unwrap();
        let fits = spares
            .iter()
            .enumerate()
            .filter(|(_, s)| s.capacity() >= bytes && s.capacity() <= 2 * bytes)
            .min_by_key(|(_, s)| s.capacity())
            .map(|(i, _)| i);
        let Some(i) = fits else {
            return vec![0; bytes];
        };
        let mut block = spares.swap_remove(i);
        block.clear();
        block.resize(bytes, 0);
        block
    }
}

fn copy(image: &ass::Image, to: &mut [u8], span: usize) {
    let width = image.width as usize;
    for row in 0..image.height as usize {
        let from = &image.bitmap[row * image.stride..row * image.stride + width];
        to[row * span..row * span + width].copy_from_slice(from);
    }
}
