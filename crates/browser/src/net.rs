use crate::threads::set_priority;
use std::sync::mpsc::{Sender, channel};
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

/// Threads that take jobs in turn.
#[derive(Clone)]
pub struct Pool(Sender<Job>);

impl Pool {
    pub fn new(name: &str, threads: usize, priority: i32) -> Self {
        let (to, from) = channel::<Job>();
        let from = Arc::new(Mutex::new(from));
        for _ in 0..threads {
            let from = from.clone();
            let work = move || {
                set_priority(priority);
                loop {
                    let Ok(job) = from.lock().unwrap().recv() else {
                        return;
                    };
                    job();
                }
            };
            std::thread::Builder::new()
                .name(name.into())
                .spawn(work)
                .unwrap();
        }
        Self(to)
    }

    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        let _ = self.0.send(Box::new(job));
    }
}

/**
 * Threads that take the newest job first. For pictures: the ones asked for last are the ones on screen now, and those
 * asked for while scrolling past are worth less the longer they wait. A first-come queue made the poster focus came to
 * rest on wait for every poster scrolled past, seconds on a TV.
 */
#[derive(Clone)]
pub struct Stack(Arc<StackHandle>);

struct StackJobs {
    jobs: Mutex<(Vec<Job>, bool)>,
    ready: Condvar,
}

/// Dropped with the last `Stack`, which lets the threads end once the jobs are done.
struct StackHandle(Arc<StackJobs>);

impl Drop for StackHandle {
    fn drop(&mut self) {
        self.0.jobs.lock().unwrap().1 = true;
        self.0.ready.notify_all();
    }
}

impl Stack {
    pub fn new(name: &str, threads: usize, priority: i32) -> Self {
        let shared = Arc::new(StackJobs {
            jobs: Mutex::new((Vec::new(), false)),
            ready: Condvar::new(),
        });
        for _ in 0..threads {
            let shared = shared.clone();
            let work = move || {
                set_priority(priority);
                loop {
                    let job = {
                        let mut jobs = shared.jobs.lock().unwrap();
                        loop {
                            if let Some(job) = jobs.0.pop() {
                                break job;
                            }
                            if jobs.1 {
                                return;
                            }
                            jobs = shared.ready.wait(jobs).unwrap();
                        }
                    };
                    job();
                }
            };
            std::thread::Builder::new()
                .name(name.into())
                .spawn(work)
                .unwrap();
        }
        Self(Arc::new(StackHandle(shared)))
    }

    pub fn run(&self, job: impl FnOnce() + Send + 'static) {
        let shared = &self.0.0;
        shared.jobs.lock().unwrap().0.push(Box::new(job));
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
            .max_idle_connections_per_host(6)
            .build();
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
