use crate::threads::set_priority;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use ureq::{Agent, ResponseExt, http};

const LARGEST_BODY: u64 = 64 << 20;

pub struct Request {
    pub method: String,
    pub url: String,
    /// `name: value` lines.
    pub headers: String,
    pub body: Vec<u8>,
}

pub struct Response {
    pub status: u16,
    pub url: String,
    pub headers: String,
    pub body: Vec<u8>,
}

type Job = Box<dyn FnOnce() + Send>;

#[derive(Clone, Copy)]
pub enum Order {
    Oldest,
    Newest,
}

struct Queue {
    jobs: VecDeque<Job>,
    closed: bool,
}

struct Shared {
    queue: Mutex<Queue>,
    ready: Condvar,
    order: Order,
}

impl Shared {
    fn next(&self) -> Option<Job> {
        let mut queue = self.queue.lock().unwrap();
        loop {
            let job = match self.order {
                Order::Oldest => queue.jobs.pop_front(),
                Order::Newest => queue.jobs.pop_back(),
            };
            if job.is_some() || queue.closed {
                return job;
            }
            queue = self.ready.wait(queue).unwrap();
        }
    }
}

/// The threads hold the `Shared` too, so only this one's drop says the pool is gone.
struct Owner(Arc<Shared>);

impl Drop for Owner {
    fn drop(&mut self) {
        self.0.queue.lock().unwrap().closed = true;
        self.0.ready.notify_all();
    }
}

#[derive(Clone)]
pub struct Pool(Arc<Owner>);

impl Pool {
    pub fn new(name: &str, threads: usize, priority: i32, order: Order) -> Self {
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                jobs: VecDeque::new(),
                closed: false,
            }),
            ready: Condvar::new(),
            order,
        });
        for _ in 0..threads {
            let shared = shared.clone();
            let work = move || {
                set_priority(priority);
                while let Some(job) = shared.next() {
                    job();
                }
            };
            std::thread::Builder::new()
                .name(name.into())
                .spawn(work)
                .unwrap();
        }
        Self(Arc::new(Owner(shared)))
    }

    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        let shared = &self.0.0;
        shared.queue.lock().unwrap().jobs.push_back(Box::new(job));
        shared.ready.notify_one();
    }
}

#[derive(Clone)]
pub struct Client {
    agent: Agent,
    user_agent: Arc<str>,
}

impl Client {
    pub fn new(user_agent: &str) -> Self {
        let config = Agent::config_builder()
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(10)))
            .timeout_global(Some(Duration::from_secs(60)))
            .max_idle_connections_per_host(6);
        // The system's trust, so a server signed by a CA the person installed works.
        #[cfg(target_vendor = "apple")]
        let config = config.tls_config(
            ureq::tls::TlsConfig::builder()
                .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                .build(),
        );
        let config = config.build();
        Self {
            agent: config.into(),
            user_agent: user_agent.into(),
        }
    }

    pub fn send(&self, request: &Request) -> Result<Response, String> {
        let builder = http::Request::builder()
            .method(request.method.as_str())
            .uri(&request.url)
            .header("user-agent", &*self.user_agent);
        let lines = request
            .headers
            .lines()
            .filter_map(|line| line.split_once(": "));
        let builder = lines.fold(builder, |builder, (name, value)| {
            builder.header(name, value)
        });
        let has_body = matches!(request.method.as_str(), "POST" | "PUT" | "PATCH");
        let answer = if has_body {
            self.agent
                .run(builder.body(&request.body[..]).map_err(|e| e.to_string())?)
        } else {
            self.agent.run(builder.body(()).map_err(|e| e.to_string())?)
        };
        let mut answer = answer.map_err(|e| e.to_string())?;
        let mut headers = String::new();
        for (name, value) in answer.headers() {
            headers.push_str(&format!("{name}: {}\n", value.to_str().unwrap_or_default()));
        }
        let body = answer
            .body_mut()
            .with_config()
            .limit(LARGEST_BODY)
            .read_to_vec();
        Ok(Response {
            status: answer.status().as_u16(),
            url: answer.get_uri().to_string(),
            headers,
            body: body.map_err(|e| e.to_string())?,
        })
    }
}
