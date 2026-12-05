//! Remote clients' engine calls and watches, forwarded to the engines' own sockets. One link
//! per engine, shared by the remote clients using it and closed once none does, so engine
//! hosts can exit when idle. Answers and events come back as deliveries for the main loop.

use megalink_proto::{Body, Done, EngineCall, EngineWatch, Envelope, Failure, FailureCode, Reader};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SEND_TIMEOUT: Duration = Duration::from_millis(500);

#[derive(Debug)]
pub struct Delivery {
    pub token: u64,
    pub id: u32,
    pub body: Body,
}

struct Waiting {
    token: u64,
    id: u32,
    watch: bool,
}

struct EngineLink {
    stream: UnixStream,
    reader: Reader,
    next_id: u32,
    waiting: HashMap<u32, Waiting>,
    users: Vec<u64>,
    watchers: Vec<u64>,
}

impl EngineLink {
    fn open(path: &Path) -> io::Result<EngineLink> {
        let stream = UnixStream::connect(path)?;
        stream.set_write_timeout(Some(SEND_TIMEOUT))?;
        stream.set_nonblocking(true)?;
        Ok(EngineLink { stream, reader: Reader::new(), next_id: 0, waiting: HashMap::new(), users: Vec::new(), watchers: Vec::new() })
    }

    fn send(&mut self, body: Body, waiting: Waiting) -> io::Result<()> {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let bytes = Envelope::new(self.next_id, body).to_wire().map_err(io::Error::other)?;
        self.stream.set_nonblocking(false)?;
        let sent = self.stream.write_all(&bytes);
        self.stream.set_nonblocking(true)?;
        sent?;
        add(&mut self.users, waiting.token);
        self.waiting.insert(self.next_id, waiting);
        Ok(())
    }

    /// Takes in what the engine sent; false once the link is closed or garbled.
    fn receive(&mut self, out: &mut Vec<Delivery>) -> bool {
        let mut buf = [0u8; 16384];
        let open = loop {
            match self.stream.read(&mut buf) {
                Ok(0) => break false,
                Ok(n) => self.reader.push(&buf[..n]),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break true,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break false,
            }
        };
        loop {
            match self.reader.next_message() {
                Ok(Some(m)) => self.answer(m, out),
                Ok(None) => return open,
                Err(_) => return false,
            }
        }
    }

    fn answer(&mut self, m: Envelope, out: &mut Vec<Delivery>) {
        let Some(body) = m.body else { return };
        if m.id == 0 {
            if matches!(body, Body::EngineEvent(_)) {
                out.extend(self.watchers.iter().map(|&token| Delivery { token, id: 0, body: body.clone() }));
            }
            return;
        }
        let Some(w) = self.waiting.remove(&m.id) else { return };
        if w.watch && matches!(body, Body::Done(_)) {
            add(&mut self.watchers, w.token);
        }
        out.push(Delivery { token: w.token, id: w.id, body });
    }
}

fn add(tokens: &mut Vec<u64>, token: u64) {
    if !tokens.contains(&token) {
        tokens.push(token);
    }
}

fn failure(code: FailureCode, message: impl Into<String>) -> Body {
    Body::Failure(Failure { code: code as i32, message: message.into() })
}

fn valid_name(engine: &str) -> bool {
    !engine.is_empty() && engine.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

pub struct EngineLinks {
    dir: PathBuf,
    links: HashMap<String, EngineLink>,
}

impl Default for EngineLinks {
    fn default() -> Self {
        EngineLinks::in_dir(Path::new(pupin_engine::SOCKET_DIR))
    }
}

impl EngineLinks {
    pub fn in_dir(dir: &Path) -> EngineLinks {
        EngineLinks { dir: dir.to_path_buf(), links: HashMap::new() }
    }

    pub fn names(&self) -> Vec<String> {
        pupin_engine::engines_in(&self.dir)
    }

    pub fn call(&mut self, token: u64, id: u32, call: EngineCall) -> Vec<Delivery> {
        let engine = call.engine.clone();
        self.send(&engine, Body::EngineCall(call), Waiting { token, id, watch: false })
    }

    pub fn watch(&mut self, token: u64, id: u32, engine: &str) -> Vec<Delivery> {
        if let Some(link) = self.links.get_mut(engine)
            && !link.watchers.is_empty()
        {
            add(&mut link.users, token);
            add(&mut link.watchers, token);
            return vec![Delivery { token, id, body: Body::Done(Done {}) }];
        }
        self.send(engine, Body::EngineWatch(EngineWatch { engine: engine.into() }), Waiting { token, id, watch: true })
    }

    fn send(&mut self, engine: &str, body: Body, waiting: Waiting) -> Vec<Delivery> {
        let (token, id) = (waiting.token, waiting.id);
        let refused = |body| vec![Delivery { token, id, body }];
        if !valid_name(engine) {
            return refused(failure(FailureCode::BadRequest, "not an engine name"));
        }
        if !self.links.contains_key(engine) {
            match EngineLink::open(&pupin_engine::socket_in(&self.dir, engine)) {
                Ok(link) => self.links.insert(engine.to_string(), link),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return refused(failure(FailureCode::NotFound, format!("no engine {engine}"))),
                Err(e) => return refused(failure(FailureCode::Unknown, format!("engine {engine}: {e}"))),
            };
        }
        let link = self.links.get_mut(engine).expect("opened above");
        match link.send(body, waiting) {
            Ok(()) => Vec::new(),
            Err(e) => {
                let mut out = refused(failure(FailureCode::Unknown, format!("engine {engine}: {e}")));
                out.extend(self.close(engine));
                out
            }
        }
    }

    /// Closes the link to `engine`, answering everything still waiting on it.
    fn close(&mut self, engine: &str) -> Vec<Delivery> {
        let Some(link) = self.links.remove(engine) else { return Vec::new() };
        let gone = || failure(FailureCode::Unknown, format!("engine {engine} went away"));
        link.waiting.into_values().map(|w| Delivery { token: w.token, id: w.id, body: gone() }).collect()
    }

    pub fn fds(&self) -> Vec<RawFd> {
        self.links.values().map(|l| l.stream.as_raw_fd()).collect()
    }

    /// Answers and events that arrived on any link.
    pub fn receive(&mut self) -> Vec<Delivery> {
        let mut out = Vec::new();
        let closed: Vec<String> = self.links.iter_mut().filter_map(|(name, link)| (!link.receive(&mut out)).then(|| name.clone())).collect();
        for name in closed {
            out.extend(self.close(&name));
        }
        out
    }

    /// A client left: it gets nothing more, and links nobody uses any longer close.
    pub fn forget(&mut self, token: u64) {
        for link in self.links.values_mut() {
            link.users.retain(|&t| t != token);
            link.watchers.retain(|&t| t != token);
            link.waiting.retain(|_, w| w.token != token);
        }
        self.links.retain(|_, link| !link.users.is_empty());
    }
}

#[cfg(test)]
mod tests;
