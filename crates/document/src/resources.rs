use blitz_traits::net::{Bytes, NetHandler, NetProvider, Request, http::header::ACCEPT};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

/// A picture the host decodes when it is drawn, so the document only knows its size.
#[derive(Clone, Copy)]
pub struct Picture {
    pub key: u64,
    pub width: u32,
    pub height: u32,
}

impl Picture {
    /// What `patches/blitz.patch` takes for a picture's file.
    fn stand_in(self) -> Vec<u8> {
        let mut out = b"HOSTIMG\0".to_vec();
        out.extend(self.width.to_le_bytes());
        out.extend(self.height.to_le_bytes());
        out.extend(self.key.to_le_bytes());
        out
    }
}

/// Where the page's files come from, by their path.
pub trait Resources: Send + Sync {
    fn picture(&self, name: &str) -> Option<Picture>;
    fn read(&self, name: &str) -> Option<Vec<u8>>;
    fn download(&self, url: String, done: Box<dyn FnOnce(Option<Picture>) + Send>);
}

pub(crate) struct Provider {
    pub resources: Arc<dyn Resources>,
    /// Set when something was there at once, which the document takes up as it is next resolved.
    pub has_answered: Arc<AtomicBool>,
}

impl NetProvider for Provider {
    fn fetch(&self, _document: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        let is_image = request
            .headers
            .get(ACCEPT)
            .is_some_and(|accept| accept.as_bytes().starts_with(b"image/"));
        if is_image && matches!(request.url.scheme(), "http" | "https") {
            let done = move |picture: Option<Picture>| match picture {
                Some(p) => handler.bytes(url, Bytes::from(p.stand_in())),
                None => handler.error(url, "no picture".into()),
            };
            return self.resources.download(request.url.into(), Box::new(done));
        }
        let name = request.url.path().trim_start_matches('/');
        let file = if request.url.scheme() == "data" {
            contents(&url)
        } else {
            let picture = self.resources.picture(name);
            picture.map_or_else(|| self.resources.read(name), |p| Some(p.stand_in()))
        };
        self.has_answered.store(true, Relaxed);
        match file {
            Some(file) => handler.bytes(url, Bytes::from(file)),
            None => handler.error(url, format!("no {name}")),
        }
    }
}

fn contents(url: &str) -> Option<Vec<u8>> {
    let (contents, _) = data_url::DataUrl::process(url).ok()?.decode_to_vec().ok()?;
    Some(contents)
}
