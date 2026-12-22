mod copies;
mod decode;
mod wash;

use crate::net::{Client, Request, Stack};
use crate::threads::PICTURES;
use crate::trace::section;
use copies::Copies;
use decode::{decode, fit};
use document::Picture;
use image::{DynamicImage, ImageReader, RgbaImage};
use paint::{Blur, Pixels};
use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
pub use wash::{SIZE as WASH_SIZE, Wash};

const UNUSED_BUDGET: usize = 32 << 20;
/// Past this, a downloaded file is worth decoding once more to store it smaller.
const LARGE_FILE: usize = 600 << 10;
const FOLDER: &str = "pictures";

/// A picture the page can show, by the name the renderer has for it.
pub struct Loaded {
    pub name: String,
    pub width: u32,
    pub height: u32,
}

enum Source {
    File,
    /// What the page drew on a canvas, which can't be read again.
    Drawn(Arc<Vec<u8>>),
    /// What the display draws on a canvas itself.
    #[cfg(feature = "libass")]
    Surface,
}

struct Entry {
    name: String,
    size: (u32, u32),
    source: Source,
    /// By the key of their blur. Those still being decoded have nothing.
    decodes: HashMap<u64, Option<Pixels>>,
}

#[derive(Default)]
struct Store {
    keys: HashMap<String, u64>,
    entries: HashMap<u64, Entry>,
    next_key: u64,
    /// What has been decoded and not drawn since, the oldest first: its key, blur and bytes.
    unused: VecDeque<(u64, u64, usize)>,
}

impl Store {
    fn keep(&mut self, key: u64, blur: u64, pixels: Pixels) {
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        self.unused.retain(|one| (one.0, one.1) != (key, blur));
        self.unused.push_back((key, blur, pixels.rgba.len()));
        entry.decodes.insert(blur, Some(pixels));
        let mut held: usize = self.unused.iter().map(|one| one.2).sum();
        // What left the page before it was drawn would be held for good.
        while held > UNUSED_BUDGET && self.unused.len() > 1 {
            let (key, blur, bytes) = self.unused.pop_front().unwrap();
            held -= bytes;
            if let Some(entry) = self.entries.get_mut(&key) {
                entry.decodes.remove(&blur);
            }
        }
    }

    fn add(&mut self, name: &str, size: (u32, u32), source: Source) {
        if self.keys.contains_key(name) {
            return;
        }
        self.next_key += 1;
        self.keys.insert(name.into(), self.next_key);
        let entry = Entry {
            name: name.into(),
            size,
            source,
            decodes: HashMap::new(),
        };
        self.entries.insert(self.next_key, entry);
    }
}

/// Pictures live on disk. One is decoded when it is first drawn, at the size it is drawn at, and again
/// if the GPU has let go of it since.
#[derive(Clone)]
pub struct Pictures {
    store: Arc<Mutex<Store>>,
    cache: Arc<PathBuf>,
    client: Client,
    /// Downloads, newest first.
    fetches: Stack,
    /// What needs only the disk, newest first: never behind a download.
    files: Stack,
    decodes: Stack,
    copies: Copies,
    canvases: Arc<Mutex<HashMap<u32, String>>>,
    /// In device pixels, as nothing is drawn larger.
    screen: (u32, u32),
}

fn name_for(of: impl Hash) -> String {
    let mut hasher = DefaultHasher::new();
    of.hash(&mut hasher);
    format!("{FOLDER}/{:016x}", hasher.finish())
}

impl Pictures {
    pub fn new(cache: &Path, disk_budget: u64, screen: (u32, u32), client: Client) -> Self {
        let pictures = Self {
            store: Default::default(),
            cache: Arc::new(cache.into()),
            client,
            fetches: Stack::new("pictures", 4, PICTURES),
            files: Stack::new("picture files", 2, PICTURES),
            decodes: Stack::new("decoder", 2, PICTURES),
            copies: Copies::new(),
            canvases: Default::default(),
            screen,
        };
        let folder = cache.join(FOLDER);
        let _ = std::fs::create_dir_all(&folder);
        pictures.decodes.run(move || prune(&folder, disk_budget));
        pictures
    }

    /// Lets go of what was decoded and not drawn since.
    pub fn trim(&self) {
        let mut store = self.store.lock().unwrap();
        for (key, blur, _) in std::mem::take(&mut store.unused) {
            if let Some(entry) = store.entries.get_mut(&key) {
                entry.decodes.remove(&blur);
            }
        }
    }

    /// Fetches a picture unless it is on disk, which is looked at first, apart from the downloads.
    pub fn fetch(&self, url: String, done: impl FnOnce(Option<Loaded>) + Send + 'static) {
        let this = self.clone();
        self.files.run(move || {
            let name = name_for(&url);
            if let Some((file, name)) = this.kept(&name) {
                return done(this.know(name, &file));
            }
            let again = this.clone();
            this.fetches.run(move || done(again.find(url)));
        });
    }

    pub fn recall(&self, name: String, done: impl FnOnce(Option<Loaded>) + Send + 'static) {
        let this = self.clone();
        self.files.run(move || {
            let file = std::fs::read(this.cache.join(&name)).ok();
            done(file.and_then(|file| this.know(name, &file)));
        });
    }

    /// Its file, if it is on disk (an SVG under its own name).
    fn kept(&self, name: &str) -> Option<(Vec<u8>, String)> {
        [name.to_string(), format!("{name}.svg")]
            .into_iter()
            .find_map(|name| Some((std::fs::read(self.cache.join(&name)).ok()?, name)))
    }

    fn find(&self, url: String) -> Option<Loaded> {
        let name = name_for(&url);
        let found = self.kept(&name).or_else(|| {
            let answer = section(c"download", || {
                self.client.send(&Request {
                    method: "GET".into(),
                    url,
                    headers: "accept: image/webp,image/png,image/jpeg,*/*;q=0.5\n".into(),
                    body: Vec::new(),
                })
            });
            let answer = answer
                .ok()
                .filter(|r| r.status == 200 && !r.body.is_empty())?;
            self.write(name, answer.body)
        });
        let (file, name) = found?;
        self.know(name, &file)
    }

    /// Takes a file the page has.
    pub fn take_file(&self, file: Vec<u8>, done: impl FnOnce(Option<Loaded>) + Send + 'static) {
        let this = self.clone();
        self.files.run(move || {
            let written = this.write(name_for(&file), file);
            done(written.and_then(|(file, name)| this.know(name, &file)));
        });
    }

    /// Kept as it is stored, which may be smaller.
    fn write(&self, name: String, file: Vec<u8>) -> Option<(Vec<u8>, String)> {
        let head = String::from_utf8_lossy(&file[..file.len().min(300)]);
        let is_svg = head.contains("<svg") || head.starts_with("<?xml");
        let name = if is_svg { format!("{name}.svg") } else { name };
        let file = match !is_svg && file.len() > LARGE_FILE {
            true => section(c"fit", || fit(&file, self.screen)).unwrap_or(file),
            false => file,
        };
        std::fs::write(self.cache.join(&name), &file).ok()?;
        Some((file, name))
    }

    fn know(&self, name: String, file: &[u8]) -> Option<Loaded> {
        let (width, height) = if name.ends_with(".svg") {
            // What a browser gives one that doesn't say.
            (300, 150)
        } else {
            let size = size_of_file(file)?;
            self.store.lock().unwrap().add(&name, size, Source::File);
            size
        };
        Some(Loaded {
            name,
            width,
            height,
        })
    }

    /// Names what is on a canvas now, in place of what was there before.
    pub fn take_canvas(&self, node: u32, size: (u32, u32), rgba: Vec<u8>) -> String {
        self.name_canvas(node, size, Source::Drawn(Arc::new(rgba)))
            .0
    }

    /// Names a canvas that the display draws on, with the key it knows the picture by.
    #[cfg(feature = "libass")]
    pub fn take_surface(&self, node: u32, size: (u32, u32)) -> (String, u64) {
        self.name_canvas(node, size, Source::Surface)
    }

    fn name_canvas(&self, node: u32, size: (u32, u32), source: Source) -> (String, u64) {
        let mut store = self.store.lock().unwrap();
        let name = format!("canvas/{node}/{}", store.next_key);
        store.add(&name, size, source);
        let key = store.keys[&name];
        if let Some(old) = self.canvases.lock().unwrap().insert(node, name.clone())
            && let Some(key) = store.keys.remove(&old)
        {
            store.entries.remove(&key);
        }
        (name, key)
    }

    /// Decodes a picture for the page to read, at most `widest` across.
    pub fn open(
        &self,
        name: &str,
        widest: u32,
        done: impl FnOnce(Option<RgbaImage>) + Send + 'static,
    ) {
        let path = self.cache.join(name);
        self.decodes.run(move || {
            let picture = std::fs::read(path)
                .ok()
                .and_then(|f| image::load_from_memory(&f).ok());
            let picture = picture.map(|p| {
                if p.width() > widest {
                    p.thumbnail(widest, u32::MAX)
                } else {
                    p
                }
            });
            done(picture.map(DynamicImage::into_rgba8));
        });
    }

    /// The wash of a picture, fetched unless it is on disk.
    pub fn wash(&self, url: String, widest: u32, done: impl FnOnce(Option<Wash>) + Send + 'static) {
        let this = self.clone();
        self.fetch(url, move |loaded| match loaded {
            Some(loaded) => this.open(&loaded.name, widest, |art| {
                done(art.map(|art| section(c"wash", || wash::wash(&art))));
            }),
            None => done(None),
        });
    }

    pub fn prepare(&self, name: &str, size: (u32, u32), done: impl FnOnce() + Send + 'static) {
        let key = self.store.lock().unwrap().keys.get(name).copied();
        match key {
            Some(key) => self.decode_soon(key, name, size, Blur::NONE, done),
            None => done(),
        }
    }

    fn decode_soon(
        &self,
        key: u64,
        name: &str,
        size: (u32, u32),
        blur: Blur,
        done: impl FnOnce() + Send + 'static,
    ) {
        let path = self.cache.join(name);
        let (store, copies) = (self.store.clone(), self.copies.clone());
        self.decodes.run(move || {
            // Without pixels it would be asked for on every frame.
            let decoded = section(c"decode", || decode(&path, size, blur, &copies));
            let pixels = decoded.unwrap_or_else(|| Pixels::clear(size));
            store.lock().unwrap().keep(key, blur.key(), pixels);
            done();
        });
    }

    pub fn picture(&self, name: &str) -> Option<Picture> {
        let store = self.store.lock().unwrap();
        let key = *store.keys.get(name)?;
        let (width, height) = store.entries.get(&key)?.size;
        Some(Picture { key, width, height })
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        if name.starts_with(FOLDER) {
            std::fs::read(self.cache.join(name)).ok()
        } else {
            None
        }
    }
}

impl paint::Pictures for Pictures {
    fn take(&self, key: u64, size: (u32, u32), blur: Blur) -> Option<Pixels> {
        let mut store = self.store.lock().unwrap();
        let entry = store.entries.get_mut(&key)?;
        #[cfg(feature = "libass")]
        if let Source::Surface = entry.source {
            return None;
        }
        if let Source::Drawn(rgba) = &entry.source {
            let is_opaque = rgba.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
            return Some(Pixels {
                width: entry.size.0,
                height: entry.size.1,
                rgba: rgba.to_vec(),
                opaque: is_opaque,
            });
        }
        let look = blur.key();
        if let Some(decoded) = entry.decodes.get_mut(&look) {
            let pixels = decoded.take()?;
            entry.decodes.remove(&look);
            store.unused.retain(|one| (one.0, one.1) != (key, look));
            return Some(pixels);
        }
        entry.decodes.insert(look, None);
        let name = entry.name.clone();
        drop(store);
        self.decode_soon(key, &name, size, blur, || ());
        None
    }
}

fn size_of_file(file: &[u8]) -> Option<(u32, u32)> {
    let reader = ImageReader::new(Cursor::new(file))
        .with_guessed_format()
        .ok()?;
    reader.into_dimensions().ok()
}

/// Deletes the oldest files past the budget.
fn prune(folder: &Path, budget: u64) {
    let mut files: Vec<(SystemTime, u64, PathBuf)> = std::fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|file| {
            let about = file.metadata().ok()?;
            Some((about.modified().ok()?, about.len(), file.path()))
        })
        .collect();
    files.sort();
    let mut held: u64 = files.iter().map(|f| f.1).sum();
    for (_, size, path) in files {
        if held <= budget {
            return;
        }
        held -= size;
        let _ = std::fs::remove_file(path);
    }
}
