//! megalinkd: the pupinOS side of megaLink. One poll() loop; nothing runs while no client is
//! connected, and the process exits a minute after the last one leaves (socket activation
//! starts it again).

mod engine_links;
mod hw;

use hw::{Keyboard, Screen};
use megalink_proto::*;
use pupin_gfx::Key;
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::linux::net::SocketAddrExt;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{SocketAddr, UnixListener, UnixStream};
use std::time::{Duration, Instant};

const IDLE_EXIT: Duration = Duration::from_secs(60);
const CONTROL_IDLE: Duration = Duration::from_secs(30);
const CHECK_EVERY: Duration = Duration::from_millis(50);
const UNTIL_EVERY: Duration = Duration::from_millis(200);
const MAX_CLIENTS: usize = 4;
const MAX_OUT: usize = 8 << 20;
const SHELL_TIMEOUT: Duration = Duration::from_millis(500);
const READ_CAP: usize = 64 << 10;
const MAX_WAITS: usize = 8;

struct UntilWait {
    id: u32,
    text: String,
    deadline: Instant,
    asked: bool,
    next: Instant,
    last: String,
}

struct Client {
    token: u64,
    stream: UnixStream,
    reader: Reader,
    out: Vec<u8>,
    hello: bool,
    enc: Encoder,
    pull: Option<u32>,
    settles: Vec<(u32, Duration, Instant, Instant)>,
    untils: Vec<UntilWait>,
    held: Vec<hw::Chord>,
    dead: bool,
}

impl Client {
    fn send(&mut self, id: u32, body: Body) {
        match Envelope::new(id, body).to_wire() {
            Ok(b) => self.out.extend_from_slice(&b),
            Err(_) => self.dead = true,
        }
        self.flush();
    }

    fn flush(&mut self) {
        while !self.out.is_empty() {
            match self.stream.write(&self.out) {
                Ok(0) => {
                    self.dead = true;
                    return;
                }
                Ok(n) => {
                    self.out.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    self.dead = true;
                    return;
                }
            }
        }
        if self.out.len() > MAX_OUT {
            self.dead = true;
        }
    }
}

enum Pending {
    Forward { token: u64, id: u32, mirror: Option<bool> },
    Until { token: u64, id: u32 },
    Silent,
}

struct Shell {
    stream: UnixStream,
    reader: Reader,
    next_id: u32,
    pending: HashMap<u32, Pending>,
}

impl Shell {
    fn connect() -> io::Result<Shell> {
        let stream = UnixStream::connect_addr(&SocketAddr::from_abstract_name(b"pupinui-control")?)?;
        stream.set_write_timeout(Some(SHELL_TIMEOUT))?;
        stream.set_nonblocking(true)?;
        Ok(Shell { stream, reader: Reader::new(), next_id: 0, pending: HashMap::new() })
    }

    fn ask(&mut self, body: Body, p: Pending) -> io::Result<()> {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        let bytes = Envelope::new(self.next_id, body).to_wire().map_err(io::Error::other)?;
        self.stream.set_nonblocking(false)?;
        let r = self.stream.write_all(&bytes);
        self.stream.set_nonblocking(true)?;
        r?;
        self.pending.insert(self.next_id, p);
        Ok(())
    }
}

fn failure(code: FailureCode, message: impl Into<String>) -> Body {
    Body::Failure(Failure { code: code as i32, message: message.into() })
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    let mut cred = libc::ucred { pid: 0, uid: 0, gid: 0 };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: SO_PEERCRED fills a ucred of the size we pass on a socket we own.
    let r = unsafe { libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
    (r == 0).then_some(cred.uid)
}

fn welcome() -> Body {
    Body::Welcome(Welcome { version: VERSION, caps: CAP_MIRROR | CAP_KEYS | CAP_TEXT | CAP_APPS | CAP_ENGINES, width: WIDTH as u32, height: HEIGHT as u32, device: hostname() })
}

fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname").map(|s| s.trim().to_string()).unwrap_or_default()
}

struct Daemon {
    listener: UnixListener,
    from_systemd: bool,
    clients: Vec<Client>,
    next_token: u64,
    shell: Option<Shell>,
    engine_links: engine_links::EngineLinks,
    screen: Screen,
    keyboard: Keyboard,
    controller: Option<(u64, Instant)>,
    mirror_owner: Option<u64>,
    last_change: Instant,
    dirty: bool,
    want_frame: bool,
    alone_since: Option<Instant>,
}

impl Daemon {
    fn take_control(&mut self, token: u64, now: Instant) -> bool {
        let free = match self.controller {
            None => true,
            Some((t, _)) if t == token => true,
            Some((t, at)) => now >= at + CONTROL_IDLE || !self.clients.iter().any(|c| c.token == t && !c.dead),
        };
        if free {
            if let Some((old, _)) = self.controller.filter(|(t, _)| *t != token)
                && let Some(c) = self.clients.iter_mut().find(|c| c.token == old)
            {
                let chords = std::mem::take(&mut c.held);
                self.release(&chords, &[]);
            }
            self.controller = Some((token, now));
        }
        free
    }

    /// Lets go of `chords`, keeping modifiers that a chord in `keep` still holds.
    fn release(&mut self, chords: &[hw::Chord], keep: &[hw::Chord]) {
        for c in chords.iter().rev() {
            let _ = self.keyboard.set(c.code, false);
        }
        for m in [42u16, 29, 56] {
            if chords.iter().any(|c| c.mods().any(|x| x == m)) && !keep.iter().any(|c| c.mods().any(|x| x == m)) {
                let _ = self.keyboard.set(m, false);
            }
        }
    }

    fn client(&mut self, token: u64) -> Option<&mut Client> {
        self.clients.iter_mut().find(|c| c.token == token && !c.dead)
    }

    fn shell(&mut self) -> Option<&mut Shell> {
        if self.shell.is_none() {
            self.shell = Shell::connect().map_err(|e| eprintln!("megalinkd: home screen: {e}")).ok();
        }
        self.shell.as_mut()
    }

    fn forward(&mut self, token: u64, id: u32, body: Body, mirror: Option<bool>) {
        let sent = self.shell().map(|s| s.ask(body, Pending::Forward { token, id, mirror }));
        if !matches!(sent, Some(Ok(()))) {
            self.shell_lost();
            if let Some(c) = self.client(token) {
                c.send(id, failure(FailureCode::Unsupported, "home screen not reachable"));
            }
        }
    }

    fn request(&mut self, token: u64, env: Envelope, now: Instant) {
        let id = env.id;
        let Some(c) = self.client(token) else { return };
        let Some(body) = env.body else {
            c.send(id, failure(FailureCode::Unsupported, "unknown request"));
            return;
        };
        if !c.hello {
            match body {
                Body::Hello(h) if h.version >= 1 => {
                    c.hello = true;
                    c.send(id, welcome());
                }
                _ => {
                    c.send(id, failure(FailureCode::BadRequest, "hello first"));
                    c.dead = true;
                }
            }
            return;
        }
        let controls = matches!(body, Body::Key(_) | Body::AppStart(_) | Body::AppStop(_) | Body::Mirror(Mirror { on: true }) | Body::EngineCall(EngineCall { control: true, .. }));
        if controls && !self.take_control(token, now) {
            if let Some(c) = self.client(token) {
                c.send(id, failure(FailureCode::Busy, "another client has control"));
            }
            return;
        }
        match body {
            Body::Hello(_) => {
                if let Some(c) = self.client(token) {
                    c.send(id, welcome());
                }
            }
            Body::Key(k) => {
                let reply = self.key(token, &k);
                self.last_change = now;
                if let Some(c) = self.client(token) {
                    c.send(id, reply);
                }
            }
            Body::FramePull(p) => {
                if let Some(c) = self.client(token) {
                    if p.full {
                        c.enc.reset();
                    }
                    if let Some(old) = c.pull.replace(id) {
                        c.send(old, failure(FailureCode::Busy, "replaced by a newer frame request"));
                    }
                }
                self.want_frame = true;
            }
            Body::Settle(s) => {
                let quiet = Duration::from_millis(if s.quiet_ms == 0 { 50 } else { s.quiet_ms.into() });
                let deadline = now + Duration::from_millis(if s.timeout_ms == 0 { 5000 } else { s.timeout_ms.into() });
                self.screen.transfers_moved();
                if let Some(c) = self.client(token) {
                    if c.settles.len() >= MAX_WAITS {
                        c.send(id, failure(FailureCode::Busy, "too many waits"));
                    } else {
                        c.settles.push((id, quiet, deadline, now));
                    }
                }
            }
            Body::Until(u) => {
                let deadline = now + Duration::from_millis(if u.timeout_ms == 0 { 10_000 } else { u.timeout_ms.into() });
                if let Some(c) = self.client(token) {
                    if c.untils.len() >= MAX_WAITS {
                        c.send(id, failure(FailureCode::Busy, "too many waits"));
                    } else {
                        c.untils.push(UntilWait { id, text: u.text, deadline, asked: false, next: now, last: String::new() });
                    }
                }
            }
            Body::Mirror(m) => self.forward(token, id, Body::Mirror(m.clone()), Some(m.on)),
            b @ (Body::TextPull(_) | Body::StatePull(_) | Body::AppsPull(_) | Body::AppStart(_) | Body::AppStop(_) | Body::Wake(_)) => self.forward(token, id, b, None),
            Body::EnginesPull(_) => {
                let names = self.engine_links.names();
                if let Some(c) = self.client(token) {
                    c.send(id, Body::Engines(Engines { names }));
                }
            }
            Body::EngineCall(call) => {
                let answers = self.engine_links.call(token, id, call);
                self.deliver(answers);
            }
            Body::EngineWatch(w) => {
                let answers = self.engine_links.watch(token, id, &w.engine);
                self.deliver(answers);
            }
            _ => {
                if let Some(c) = self.client(token) {
                    c.send(id, failure(FailureCode::Unsupported, "not supported"));
                }
            }
        }
    }

    fn key(&mut self, token: u64, k: &megalink_proto::Key) -> Body {
        let Some(key) = Key::parse(&k.name) else { return failure(FailureCode::BadRequest, format!("unknown key {:?}", k.name)) };
        let Some(chord) = hw::chord(key) else { return failure(FailureCode::Unsupported, format!("{:?} cannot be typed", k.name)) };
        let held = self.client(token).map(|c| c.held.clone()).unwrap_or_default();
        let held_mod = |m: u16| held.iter().any(|h| h.mods().any(|x| x == m));
        let r = match KeyAction::try_from(k.action) {
            Ok(KeyAction::Tap) => {
                let extra: Vec<u16> = chord.mods().filter(|&m| !held_mod(m)).collect();
                let mut r = Ok(());
                for &m in &extra {
                    r = r.and_then(|_| self.keyboard.set(m, true));
                }
                r = r.and_then(|_| self.keyboard.set(chord.code, true)).and_then(|_| self.keyboard.set(chord.code, false));
                for &m in extra.iter().rev() {
                    let _ = self.keyboard.set(m, false);
                }
                r
            }
            Ok(KeyAction::Down) if held.contains(&chord) => Ok(()),
            Ok(KeyAction::Down) => {
                let mut r = Ok(());
                for m in chord.mods().filter(|&m| !held_mod(m)) {
                    r = r.and_then(|_| self.keyboard.set(m, true));
                }
                r = r.and_then(|_| self.keyboard.set(chord.code, true));
                if let Some(c) = self.client(token) {
                    c.held.push(chord);
                }
                r
            }
            Ok(KeyAction::Up) => {
                let rest: Vec<hw::Chord> = held.iter().copied().filter(|h| *h != chord).collect();
                if rest.len() < held.len() {
                    self.release(&[chord], &rest);
                    if let Some(c) = self.client(token) {
                        c.held = rest;
                    }
                }
                Ok(())
            }
            Err(_) => return failure(FailureCode::BadRequest, "unknown key action"),
        };
        match r {
            Ok(()) => Body::Done(Done {}),
            Err(e) => failure(FailureCode::Unknown, format!("keyboard: {e}")),
        }
    }

    fn shell_message(&mut self, env: Envelope, now: Instant) {
        if env.id == 0 {
            if let Some(Body::State(s)) = &env.body {
                if !s.mirror && self.mirror_owner.take().is_some() {
                    hw::led(false);
                }
                let body = Body::State(s.clone());
                for c in self.clients.iter_mut().filter(|c| c.hello && !c.dead) {
                    c.send(0, body.clone());
                }
            }
            return;
        }
        let Some(p) = self.shell.as_mut().and_then(|s| s.pending.remove(&env.id)) else { return };
        match p {
            Pending::Forward { token, id, mirror } => {
                let done = matches!(env.body, Some(Body::Done(_)));
                if let (Some(on), true) = (mirror, done) {
                    if on && self.client(token).is_none() {
                        self.mirror_off_quietly();
                        return;
                    }
                    hw::led(on);
                    self.mirror_owner = on.then_some(token);
                }
                let body = env.body.unwrap_or_else(|| failure(FailureCode::Unknown, "empty reply"));
                if let Some(c) = self.client(token) {
                    c.send(id, body);
                }
            }
            Pending::Until { token, id } => {
                let Some(c) = self.client(token) else { return };
                let Some(i) = c.untils.iter().position(|u| u.id == id) else { return };
                let u = &mut c.untils[i];
                u.asked = false;
                u.next = now + UNTIL_EVERY;
                let text = match env.body {
                    Some(Body::Text(t)) if t.available => t.text,
                    _ => {
                        c.untils.remove(i);
                        c.send(id, failure(FailureCode::Unsupported, "the app in front gives no screen text"));
                        return;
                    }
                };
                if text.contains(&u.text) {
                    c.untils.remove(i);
                    c.send(id, Body::Done(Done {}));
                } else {
                    u.last = text;
                }
            }
            Pending::Silent => {}
        }
    }

    /// Frames, settles and untils that can be answered now.
    fn service(&mut self, now: Instant) {
        let waiting = self.clients.iter().any(|c| c.pull.is_some());
        if waiting && (self.dirty || self.want_frame) {
            if let Err(e) = self.screen.read() {
                eprintln!("megalinkd: framebuffer: {e}");
            } else {
                let buf = std::mem::take(&mut self.screen.buf);
                for c in self.clients.iter_mut().filter(|c| c.pull.is_some() && !c.dead) {
                    if let Some(u) = c.enc.update(&buf) {
                        let id = c.pull.take().unwrap();
                        c.send(id, Body::Frame(u));
                    }
                }
                self.screen.buf = buf;
            }
        }
        self.dirty = false;
        self.want_frame = false;
        let last_change = self.last_change;
        let mut asks = Vec::new();
        for c in self.clients.iter_mut().filter(|c| !c.dead) {
            let mut replies = Vec::new();
            c.settles.retain(|&(id, quiet, deadline, start)| {
                if now >= last_change.max(start) + quiet {
                    replies.push((id, Body::Done(Done {})));
                    false
                } else if now >= deadline {
                    replies.push((id, failure(FailureCode::Timeout, "the screen kept changing")));
                    false
                } else {
                    true
                }
            });
            c.untils.retain_mut(|u| {
                if now >= u.deadline {
                    replies.push((u.id, failure(FailureCode::Timeout, std::mem::take(&mut u.last))));
                    return false;
                }
                if !u.asked && now >= u.next {
                    u.asked = true;
                    asks.push((c.token, u.id));
                }
                true
            });
            for (id, b) in replies {
                c.send(id, b);
            }
        }
        for (token, id) in asks {
            let ok = self.shell().map(|s| s.ask(Body::TextPull(TextPull {}), Pending::Until { token, id }));
            if !matches!(ok, Some(Ok(()))) {
                self.shell_lost();
                if let Some(c) = self.client(token) {
                    c.untils.retain(|u| u.id != id);
                    c.send(id, failure(FailureCode::Unsupported, "home screen not reachable"));
                }
            }
        }
    }

    fn timeout(&self, now: Instant) -> Option<Duration> {
        let mut t: Vec<Instant> = Vec::new();
        let busy = self.clients.iter().any(|c| c.pull.is_some() || !c.settles.is_empty() || !c.untils.is_empty());
        if busy {
            t.push(now + CHECK_EVERY);
        }
        for c in &self.clients {
            for &(_, quiet, deadline, start) in &c.settles {
                t.push((self.last_change.max(start) + quiet).min(deadline));
            }
            for u in &c.untils {
                t.push(if u.asked { u.deadline } else { u.next.min(u.deadline) });
            }
        }
        if self.from_systemd
            && let Some(s) = self.alone_since
        {
            t.push(s + IDLE_EXIT);
        }
        t.into_iter().min().map(|at| at.saturating_duration_since(now))
    }

    fn deliver(&mut self, deliveries: Vec<engine_links::Delivery>) {
        for d in deliveries {
            if let Some(c) = self.client(d.token) {
                c.send(d.id, d.body);
            }
        }
    }

    fn drop_client(&mut self, c: Client) {
        self.engine_links.forget(c.token);
        self.release(&c.held, &[]);
        if self.controller.is_some_and(|(t, _)| t == c.token) {
            self.controller = None;
        }
        if self.mirror_owner == Some(c.token) {
            self.mirror_owner = None;
            hw::led(false);
            self.mirror_off_quietly();
        }
    }

    fn run(&mut self) -> io::Result<()> {
        loop {
            let now = Instant::now();
            self.service(now);
            if self.from_systemd && self.alone_since.is_some_and(|s| now >= s + IDLE_EXIT) {
                return Ok(());
            }
            let mut fds = vec![libc::pollfd { fd: self.listener.as_raw_fd(), events: libc::POLLIN, revents: 0 }];
            let clients_at = fds.len();
            for c in &self.clients {
                let events = libc::POLLIN | if c.out.is_empty() { 0 } else { libc::POLLOUT };
                fds.push(libc::pollfd { fd: c.stream.as_raw_fd(), events, revents: 0 });
            }
            let shell_at = fds.len();
            fds.push(libc::pollfd { fd: self.shell.as_ref().map_or(-1, |s| s.stream.as_raw_fd()), events: libc::POLLIN, revents: 0 });
            fds.push(libc::pollfd { fd: self.screen.inotify_fd().unwrap_or(-1), events: libc::POLLIN, revents: 0 });
            let engines_at = fds.len();
            fds.extend(self.engine_links.fds().into_iter().map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }));
            let ms = self.timeout(now).map_or(-1, |d| d.as_millis().min(i32::MAX as u128) as i32 + 1);
            // SAFETY: fds is a live slice of pollfd of the length we pass.
            let r = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, ms) };
            if r < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return Err(io::Error::last_os_error());
            }
            let now = Instant::now();
            if fds[engines_at..].iter().any(|f| f.revents != 0) {
                let answers = self.engine_links.receive();
                self.deliver(answers);
            }
            if fds[shell_at + 1].revents != 0 && self.screen.drain() {
                self.dirty = true;
                self.last_change = now;
            }
            let waiting = self.clients.iter().any(|c| c.pull.is_some() || !c.settles.is_empty() || !c.untils.is_empty());
            if waiting && self.screen.transfers_moved() {
                self.dirty = true;
                self.last_change = now;
            }
            if self.dirty {
                for u in self.clients.iter_mut().flat_map(|c| c.untils.iter_mut()) {
                    u.next = u.next.min(now);
                }
            }
            let mut msgs = Vec::new();
            for (i, c) in self.clients.iter_mut().enumerate() {
                let rev = fds[clients_at + i].revents;
                if rev & libc::POLLOUT != 0 {
                    c.flush();
                }
                if rev & (libc::POLLIN | libc::POLLHUP | libc::POLLERR) != 0 {
                    read_into(&mut c.stream, &mut c.reader, &mut c.dead);
                    loop {
                        match c.reader.next_message() {
                            Ok(Some(m)) => msgs.push((c.token, m)),
                            Ok(None) => break,
                            Err(_) => {
                                c.dead = true;
                                break;
                            }
                        }
                    }
                }
            }
            for (token, m) in msgs {
                self.request(token, m, now);
            }
            if fds[shell_at].revents != 0 && let Some(s) = self.shell.as_mut() {
                let mut dead = false;
                read_into(&mut s.stream, &mut s.reader, &mut dead);
                let mut msgs = Vec::new();
                loop {
                    match s.reader.next_message() {
                        Ok(Some(m)) => msgs.push(m),
                        Ok(None) => break,
                        Err(_) => {
                            dead = true;
                            break;
                        }
                    }
                }
                for m in msgs {
                    self.shell_message(m, now);
                }
                if dead {
                    self.shell_lost();
                }
            }
            if fds[0].revents != 0 {
                self.accept();
            }
            let gone: Vec<Client> = {
                let (dead, live): (Vec<Client>, Vec<Client>) = std::mem::take(&mut self.clients).into_iter().partition(|c| c.dead);
                self.clients = live;
                dead
            };
            for c in gone {
                self.drop_client(c);
            }
            self.screen.watch(!self.clients.is_empty());
            self.alone_since = if self.clients.is_empty() { Some(self.alone_since.unwrap_or(now)) } else { None };
        }
    }

    fn shell_lost(&mut self) {
        if self.mirror_owner.take().is_some() {
            hw::led(false);
        }
        let Some(s) = self.shell.take() else { return };
        for (_, p) in s.pending {
            match p {
                Pending::Forward { token, id, .. } => {
                    if let Some(c) = self.client(token) {
                        c.send(id, failure(FailureCode::Unsupported, "the home screen went away"));
                    }
                }
                Pending::Until { token, id } => {
                    if let Some(c) = self.client(token)
                        && let Some(i) = c.untils.iter().position(|u| u.id == id)
                    {
                        c.untils.remove(i);
                        c.send(id, failure(FailureCode::Unsupported, "the home screen went away"));
                    }
                }
                Pending::Silent => {}
            }
        }
    }

    /// Turns mirror mode off on the home screen without waiting for the answer.
    fn mirror_off_quietly(&mut self) {
        let failed = self.shell().map(|s| s.ask(Body::Mirror(Mirror { on: false }), Pending::Silent).is_err());
        if failed == Some(true) {
            self.shell_lost();
        }
    }

    fn accept(&mut self) {
        while let Ok((stream, _)) = self.listener.accept() {
            let me = unsafe { libc::getuid() };
            let ok = self.clients.len() < MAX_CLIENTS && peer_uid(&stream).is_some_and(|u| u == 0 || u == me) && stream.set_nonblocking(true).is_ok();
            if !ok {
                continue;
            }
            self.next_token += 1;
            self.clients.push(Client {
                token: self.next_token,
                stream,
                reader: Reader::new(),
                out: Vec::new(),
                hello: false,
                enc: Encoder::new(),
                pull: None,
                settles: Vec::new(),
                untils: Vec::new(),
                held: Vec::new(),
                dead: false,
            });
        }
    }
}

fn read_into(stream: &mut UnixStream, reader: &mut Reader, dead: &mut bool) {
    let mut chunk = [0u8; 16384];
    let mut taken = 0;
    while taken < READ_CAP {
        match stream.read(&mut chunk) {
            Ok(0) => {
                *dead = true;
                return;
            }
            Ok(n) => {
                reader.push(&chunk[..n]);
                taken += n;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(_) => {
                *dead = true;
                return;
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let mut fds = hw::listen_fds();
    let take = |fds: &mut Vec<(String, OwnedFd)>, name: &str| fds.iter().position(|(n, _)| n == name).map(|i| fds.remove(i).1);
    let stored = take(&mut fds, "uinput");
    let (listener, from_systemd) = match (take(&mut fds, "megalink").or_else(|| fds.pop().map(|f| f.1)), args.get(1).map(String::as_str), args.get(2)) {
        (Some(fd), _, _) => (UnixListener::from(fd), true),
        (None, Some("--listen"), Some(path)) => {
            let _ = std::fs::remove_file(path);
            let l = UnixListener::bind(path).unwrap_or_else(|e| fail(&format!("{path}: {e}")));
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
            (l, false)
        }
        _ => fail("usage: megalinkd --listen <socket>   (or started by megalinkd.socket)"),
    };
    let _ = listener.set_nonblocking(true);
    let screen = Screen::open().unwrap_or_else(|e| fail(&format!("framebuffer: {e}")));
    hw::led(false);
    let (mut keyboard, created) = Keyboard::adopt_or_create(stored).unwrap_or_else(|e| fail(&format!("uinput: {e}")));
    if !created {
        keyboard.release_all();
    }
    if created
        && from_systemd
        && let Err(e) = hw::fd_store(keyboard.fd(), "uinput")
    {
        eprintln!("megalinkd: keeping the keyboard: {e}");
    }
    let now = Instant::now();
    let mut d = Daemon {
        listener,
        from_systemd,
        clients: Vec::new(),
        next_token: 0,
        shell: None,
        engine_links: engine_links::EngineLinks::default(),
        screen,
        keyboard,
        controller: None,
        mirror_owner: None,
        last_change: now,
        dirty: false,
        want_frame: false,
        alone_since: Some(now),
    };
    if let Err(e) = d.run() {
        fail(&format!("{e}"));
    }
}

fn fail(msg: &str) -> ! {
    eprintln!("megalinkd: {msg}");
    std::process::exit(1)
}
