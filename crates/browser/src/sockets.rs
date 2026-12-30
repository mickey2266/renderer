use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::Arc;
use tokio::runtime;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{Connector, connect_async_tls_with_config};

pub enum News {
    Open,
    Text(String),
    Closed,
}

type Tell = Arc<dyn Fn(u32, News) + Send + Sync>;

/// The page's WebSockets, by its numbers for them.
pub struct Sockets {
    runtime: runtime::Handle,
    tell: Tell,
    open: HashMap<u32, UnboundedSender<String>>,
    /// Ends the thread as it is dropped.
    _running: oneshot::Sender<()>,
}

impl Sockets {
    pub fn new(tell: impl Fn(u32, News) + Send + Sync + 'static) -> Self {
        let runtime = runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let handle = runtime.handle().clone();
        let (running, stopped) = oneshot::channel();
        let work = move || runtime.block_on(stopped);
        std::thread::Builder::new()
            .name("sockets".into())
            .spawn(work)
            .unwrap();
        Self {
            runtime: handle,
            tell: Arc::new(tell),
            open: HashMap::new(),
            _running: running,
        }
    }

    pub fn connect(&mut self, id: u32, url: String) {
        let (to, from) = unbounded_channel();
        self.open.insert(id, to);
        let tell = self.tell.clone();
        self.runtime.spawn(async move {
            talk(id, &url, from, &tell).await;
            tell(id, News::Closed);
        });
    }

    pub fn send(&self, id: u32, text: String) {
        if let Some(to) = self.open.get(&id) {
            let _ = to.send(text);
        }
    }

    pub fn close(&mut self, id: u32) {
        self.open.remove(&id);
    }
}

/// The system's trust, as `net::Client` has.
#[cfg(target_vendor = "apple")]
fn trust() -> Option<Connector> {
    use rustls_platform_verifier::ConfigVerifierExt;
    let config = rustls::ClientConfig::with_platform_verifier().ok()?;
    Some(Connector::Rustls(Arc::new(config)))
}

#[cfg(not(target_vendor = "apple"))]
fn trust() -> Option<Connector> {
    None
}

async fn talk(id: u32, url: &str, mut from: UnboundedReceiver<String>, tell: &Tell) {
    let Ok((socket, _)) = connect_async_tls_with_config(url, None, false, trust()).await else {
        return;
    };
    tell(id, News::Open);
    let (mut out, mut incoming) = socket.split();
    loop {
        tokio::select! {
            message = incoming.next() => match message {
                Some(Ok(Message::Text(text))) => tell(id, News::Text(text.to_string())),
                Some(Ok(Message::Close(_)) | Err(_)) | None => return,
                _ => {}
            },
            text = from.recv() => match text {
                Some(text) => if out.send(Message::text(text)).await.is_err() { return },
                None => {
                    let _ = out.close().await;
                    return;
                }
            },
        }
    }
}
