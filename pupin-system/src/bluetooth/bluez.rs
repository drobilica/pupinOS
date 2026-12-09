//! BlueZ over D-Bus on its own thread: a snapshot when the link opens, then its signals; one
//! job at a time; and the pairing agent. The host's thread never waits on the bus.

use super::props::{self, Adapter, Props};
use super::trackers::Adv;
use pupin_engine::{Ringer, Wake};
use futures_lite::{StreamExt, future};
use pupin_engine::api::bluetooth::{Device, Prompt, PromptKind};
use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};
use zbus::message::Type;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, Value};
use zbus::{Connection, MatchRule, Message, MessageStream, interface};

const AGENT_PATH: &str = "/org/pupin/bluetooth/agent";
const PAIR_LIMIT: Duration = Duration::from_secs(30);
const CONNECT_LIMIT: Duration = Duration::from_secs(15);
const CALL_LIMIT: Duration = Duration::from_secs(10);
/// How long a pairing looks for a device BlueZ does not know yet.
const LOOKUP_LIMIT: Duration = Duration::from_secs(5);
const LOOKUP_STEP: Duration = Duration::from_millis(500);
const NO_ANSWER: &str = "no answer";
/// Connected here rather than by zbus: its own connect starts a `blocking` pool thread that,
/// in blocking 1.7.0, never exits and wakes twice a second.
const SYSTEM_BUS: &str = "/run/dbus/system_bus_socket";

#[derive(Debug, PartialEq)]
pub enum Cmd {
    /// Connect to the bus and send a snapshot; then signals follow until `Close`.
    Open,
    Close,
    Scan(bool),
    /// Watching for trackers: every advert, Bluetooth LE only unless a scan runs too.
    Watch(bool),
    Run(Task),
    /// Answers the open prompt; dropped when none is open.
    Answer(Reply),
}

#[derive(Debug, PartialEq)]
pub enum Task {
    Radio(bool),
    Pair(String),
    TrackerSound(String, Instant),
    Connect(String),
    Disconnect(String),
    Forget(String),
    /// Forgets every paired device.
    Reset,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Yes,
    No,
    Code(String),
}

#[derive(Debug, PartialEq)]
pub enum News {
    /// What BlueZ has now; `None` without an adapter or BlueZ.
    Snapshot(Option<Adapter>, Vec<Device>),
    Adapter(Adapter),
    /// A device changed; `heard` when an advert came, not only BlueZ's cache.
    Device { device: Device, heard: bool, separation_at: Option<Instant> },
    Removed(String),
    Prompt(Prompt),
    PromptGone,
    /// The running task finished.
    Done(Result<(), String>),
    /// A scan could not start.
    ScanFailed(String),
    /// The bus link failed; `Open` tries again.
    Lost(String),
}

/// The engine's side of the BlueZ thread; tests put a scripted one in its place.
pub trait Bluez {
    fn send(&mut self, cmd: Cmd);
    fn news(&mut self) -> Vec<News>;
    fn fd(&self) -> RawFd;
}

pub struct BluezThread {
    cmds: async_channel::Sender<Cmd>,
    news: mpsc::Receiver<News>,
    wake: Wake,
}

impl BluezThread {
    pub fn start() -> io::Result<BluezThread> {
        let wake = Wake::new()?;
        let (tx, news) = mpsc::channel();
        let out = Out { tx, ring: Arc::new(wake.ringer()?) };
        let (cmds, todo) = async_channel::unbounded();
        std::thread::Builder::new().name("bluez".into()).spawn(move || async_io::block_on(run(todo, out)))?;
        Ok(BluezThread { cmds, news, wake })
    }
}

impl Bluez for BluezThread {
    fn send(&mut self, cmd: Cmd) {
        let _ = self.cmds.try_send(cmd);
    }

    fn news(&mut self) -> Vec<News> {
        self.wake.drain();
        self.news.try_iter().collect()
    }

    fn fd(&self) -> RawFd {
        self.wake.as_raw_fd()
    }
}

#[derive(Clone)]
struct Out {
    tx: mpsc::Sender<News>,
    ring: Arc<Ringer>,
}

impl Out {
    fn post(&self, news: News) {
        if self.tx.send(news).is_ok() {
            self.ring.ring();
        }
    }
}

async fn run(cmds: async_channel::Receiver<Cmd>, out: Out) {
    while let Ok(cmd) = cmds.recv().await {
        match cmd {
            Cmd::Open => match session(&cmds, &out).await {
                Ok(()) => {}
                Err(e) => out.post(News::Lost(e.to_string())),
            },
            Cmd::Run(_) => out.post(News::Done(Err("Bluetooth is not open".into()))),
            Cmd::Close | Cmd::Scan(_) | Cmd::Watch(_) | Cmd::Answer(_) => {}
        }
    }
}

/// What the session knows, so a change can be sent as a whole device.
#[derive(Default)]
struct Known {
    adapter: Option<(String, Adapter)>,
    devices: HashMap<String, (Device, Adv)>,
}

impl Known {
    /// Only the first adapter is used; its devices sit under its path.
    fn on_adapter(&self, path: &str) -> bool {
        self.adapter.as_ref().is_some_and(|(a, _)| path.strip_prefix(a.as_str()).is_some_and(|rest| rest.starts_with('/')))
    }
}

type Objects = HashMap<OwnedObjectPath, HashMap<String, Props>>;
/// Where the open prompt waits for its answer. A new prompt, BlueZ's Cancel or the end of the
/// job empties it, which ends the waiting prompt as refused.
type AnswerSlot = Arc<Mutex<Option<async_channel::Sender<Reply>>>>;
type Job = Pin<Box<dyn Future<Output = Result<(), String>>>>;

enum Woke {
    Signal(Option<zbus::Result<Message>>),
    Cmd(Option<Cmd>),
    Job(Result<(), String>),
}

async fn session(cmds: &async_channel::Receiver<Cmd>, out: &Out) -> zbus::Result<()> {
    let slot = AnswerSlot::default();
    let stream = UnixStream::connect(SYSTEM_BUS).map_err(|e| zbus::Error::InputOutput(Arc::new(e)))?;
    let agent = Agent { out: out.clone(), slot: slot.clone() };
    let conn = zbus::connection::Builder::async_io_unix_stream(stream).method_timeout(CALL_LIMIT).serve_at(AGENT_PATH, agent)?.build().await?;
    let bluez = MatchRule::builder().msg_type(Type::Signal).sender("org.bluez")?.build();
    let owner = MatchRule::builder().msg_type(Type::Signal).interface("org.freedesktop.DBus")?.member("NameOwnerChanged")?.arg(0, "org.bluez")?.build();
    // zbus cannot match a well-known sender itself, so the first stream also gets NameOwnerChanged.
    let from_bluez = MessageStream::for_match_rule(bluez, &conn, Some(256)).await?.filter(|m| !m.as_ref().is_ok_and(|m| m.header().member().is_some_and(|n| n == "NameOwnerChanged")));
    let mut signals = from_bluez.or(MessageStream::for_match_rule(owner, &conn, Some(8)).await?);
    let mut known = Known::default();
    snapshot(&conn, &mut known, out).await;
    let mut job: Option<Job> = None;
    let mut listening = Listening::default();
    loop {
        let running = async {
            match job.as_mut() {
                Some(j) => Woke::Job(j.await),
                None => future::pending().await,
            }
        };
        let woke = future::race(future::race(async { Woke::Signal(signals.next().await) }, async { Woke::Cmd(cmds.recv().await.ok()) }), running).await;
        match woke {
            Woke::Signal(Some(Ok(msg))) => signal(&conn, &msg, &mut known, out).await,
            Woke::Signal(_) => return Err(zbus::Error::Failure("the bus closed".into())),
            Woke::Cmd(None | Some(Cmd::Close)) => {
                listening.set(&conn, &known, out, false, false).await;
                return Ok(());
            }
            Woke::Cmd(Some(Cmd::Open)) => snapshot(&conn, &mut known, out).await,
            Woke::Cmd(Some(Cmd::Scan(on))) => listening.set(&conn, &known, out, on, listening.watch).await,
            Woke::Cmd(Some(Cmd::Watch(on))) => listening.set(&conn, &known, out, listening.scan, on).await,
            Woke::Cmd(Some(Cmd::Run(task))) => {
                if let Task::TrackerSound(address, deadline) = &task
                    && (Instant::now() >= *deadline || !known.devices.get(address).is_some_and(|(d, _)| d.separated == Some(true) && !d.paired && !d.connected))
                {
                    out.post(News::Done(Err("tracker observation expired or changed".into())));
                    continue;
                }
                let adapter = known.adapter.as_ref().map(|(p, _)| p.clone());
                let paired = known.devices.values().filter(|(d, _)| d.paired).map(|(d, _)| d.address.clone()).collect();
                job = Some(Box::pin(run_task(conn.clone(), adapter, paired, task)));
            }
            Woke::Cmd(Some(Cmd::Answer(reply))) => {
                if let Some(answer) = slot.lock().unwrap_or_else(PoisonError::into_inner).take() {
                    let _ = answer.try_send(reply);
                }
            }
            Woke::Job(result) => {
                job = None;
                slot.lock().unwrap_or_else(PoisonError::into_inner).take();
                out.post(News::Done(result));
            }
        }
    }
}

async fn snapshot(conn: &Connection, known: &mut Known, out: &Out) {
    *known = Known::default();
    let objects: Option<Objects> = match conn.call_method(Some("org.bluez"), "/", Some("org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &()).await {
        Ok(reply) => reply.body().deserialize().ok(),
        Err(_) => None,
    };
    let mut paths: Vec<(&OwnedObjectPath, &HashMap<String, Props>)> = objects.iter().flatten().collect();
    paths.sort_by(|a, b| a.0.as_str().cmp(b.0.as_str()));
    for (path, ifaces) in paths {
        if let Some(p) = ifaces.get("org.bluez.Adapter1")
            && known.adapter.is_none()
        {
            let mut a = Adapter::default();
            props::apply_adapter(&mut a, p);
            known.adapter = Some((path.to_string(), a));
        }
        if let (Some(p), Some(address)) = (ifaces.get("org.bluez.Device1"), props::device_address(path.as_str()))
            && known.on_adapter(path.as_str())
        {
            let (mut d, mut adv) = (Device { address: address.clone(), ..Device::default() }, Adv::default());
            props::apply_device(&mut d, &mut adv, p, &[]);
            known.devices.insert(address, (d, adv));
        }
    }
    let adapter = known.adapter.as_ref().map(|(_, a)| a.clone());
    out.post(News::Snapshot(adapter, known.devices.values().map(|(d, _)| d.clone()).collect()));
}

async fn signal(conn: &Connection, msg: &Message, known: &mut Known, out: &Out) {
    let header = msg.header();
    let (Some(member), Some(path)) = (header.member(), header.path()) else { return };
    match member.as_str() {
        "NameOwnerChanged" => {
            let Ok((_, _, new)) = msg.body().deserialize::<(String, String, String)>() else { return };
            if new.is_empty() {
                *known = Known::default();
                out.post(News::Snapshot(None, Vec::new()));
            } else {
                snapshot(conn, known, out).await;
            }
        }
        "InterfacesAdded" => {
            let Ok((path, ifaces)) = msg.body().deserialize::<(OwnedObjectPath, HashMap<String, Props>)>() else { return };
            if ifaces.contains_key("org.bluez.Adapter1") && known.adapter.is_none() {
                snapshot(conn, known, out).await;
            } else if let (Some(p), Some(address)) = (ifaces.get("org.bluez.Device1"), props::device_address(path.as_str()))
                && known.on_adapter(path.as_str())
            {
                let (d, adv) = known.devices.entry(address.clone()).or_insert_with(|| (Device { address, ..Device::default() }, Adv::default()));
                props::apply_device(d, adv, p, &[]);
                out.post(News::Device { device: d.clone(), heard: props::heard(p), separation_at: props::separation_reported(d, p).then(Instant::now) });
            }
        }
        "InterfacesRemoved" => {
            let Ok((path, ifaces)) = msg.body().deserialize::<(OwnedObjectPath, Vec<String>)>() else { return };
            if known.adapter.as_ref().is_some_and(|(p, _)| *p == path.as_str()) {
                snapshot(conn, known, out).await;
            } else if ifaces.iter().any(|i| i == "org.bluez.Device1")
                && let Some(address) = props::device_address(path.as_str())
            {
                known.devices.remove(&address);
                out.post(News::Removed(address));
            }
        }
        "PropertiesChanged" => {
            let Ok((iface, changed, gone)) = msg.body().deserialize::<(String, Props, Vec<String>)>() else { return };
            match iface.as_str() {
                "org.bluez.Adapter1" => {
                    if let Some((_, a)) = known.adapter.as_mut().filter(|(p, _)| *p == path.as_str()) {
                        props::apply_adapter(a, &changed);
                        out.post(News::Adapter(a.clone()));
                    }
                }
                "org.bluez.Device1" => {
                    if let Some((d, adv)) = props::device_address(path.as_str()).and_then(|a| known.devices.get_mut(&a)) {
                        props::apply_device(d, adv, &changed, &gone);
                        out.post(News::Device { device: d.clone(), heard: props::heard(&changed), separation_at: props::separation_reported(d, &changed).then(Instant::now) });
                    }
                }
                _ => {}
            }
        }
        _ => {}
    }
}

/// What discovery is on for.
#[derive(Default)]
struct Listening {
    scan: bool,
    watch: bool,
    /// What BlueZ was last told.
    filter: Option<Filter>,
    discovering: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct Filter {
    every_advert: bool,
    le_only: bool,
}

impl Listening {
    /// Discovery for a scan, a watch, both or neither; when it fails, for neither.
    async fn set(&mut self, conn: &Connection, known: &Known, out: &Out, scan: bool, watch: bool) {
        (self.scan, self.watch) = (scan, watch);
        if let Err(e) = self.apply(conn, known).await {
            (self.scan, self.watch) = (false, false);
            let _ = self.apply(conn, known).await;
            out.post(News::ScanFailed(e));
        }
    }

    /// Sets BlueZ's discovery filter and starts or stops discovery to match.
    async fn apply(&mut self, conn: &Connection, known: &Known) -> Result<(), String> {
        let filter = Filter { every_advert: self.watch, le_only: self.watch && !self.scan };
        if (self.scan || self.watch) && self.filter != Some(filter) {
            let Some((adapter, _)) = &known.adapter else { return Err("no Bluetooth adapter".into()) };
            let mut f: HashMap<&str, Value> = HashMap::new();
            if filter.every_advert {
                f.insert("DuplicateData", Value::from(true));
            }
            if filter.le_only {
                f.insert("Transport", Value::from("le"));
            }
            within(CALL_LIMIT, call(conn, adapter, "org.bluez.Adapter1", "SetDiscoveryFilter", &(f,))).await?;
            self.filter = Some(filter);
        }
        let on = self.scan || self.watch;
        if on != self.discovering {
            discovery(conn, known, on).await?;
            self.discovering = on;
            if !on {
                self.filter = None;
            }
        }
        Ok(())
    }
}

async fn discovery(conn: &Connection, known: &Known, on: bool) -> Result<(), String> {
    let Some((adapter, _)) = &known.adapter else { return Err("no Bluetooth adapter".into()) };
    let method = if on { "StartDiscovery" } else { "StopDiscovery" };
    match within(CALL_LIMIT, call(conn, adapter, "org.bluez.Adapter1", method, &())).await {
        Err(e) if !on => {
            eprintln!("pupin-system: bluetooth: stop discovery: {e}");
            Ok(())
        }
        r => r,
    }
}

async fn call<B>(conn: &Connection, path: &str, iface: &str, method: &str, body: &B) -> Result<(), String>
where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
{
    conn.call_method(Some("org.bluez"), path, Some(iface), method, body).await.map(drop).map_err(|e| error_text(&e))
}

async fn set(conn: &Connection, path: &str, iface: &str, name: &str, value: Value<'_>) -> Result<(), String> {
    call(conn, path, "org.freedesktop.DBus.Properties", "Set", &(iface, name, value)).await
}

/// `f`, or "no answer" once `limit` passes.
async fn within(limit: Duration, f: impl Future<Output = Result<(), String>>) -> Result<(), String> {
    future::race(f, async {
        async_io::Timer::after(limit).await;
        Err(NO_ANSWER.to_string())
    })
    .await
}

/// Short words for BlueZ's errors.
fn error_text(e: &zbus::Error) -> String {
    let zbus::Error::MethodError(name, message, _) = e else { return e.to_string() };
    match name.as_str().rsplit('.').next().unwrap_or("") {
        "AuthenticationFailed" => "wrong code".into(),
        "AuthenticationRejected" | "AuthenticationCanceled" => "refused".into(),
        "ConnectionAttemptFailed" | "PageTimeout" | "AuthenticationTimeout" => "not in range".into(),
        "NotReady" => "Bluetooth is off".into(),
        "DoesNotExist" | "UnknownObject" => "not found".into(),
        "InProgress" => "busy".into(),
        _ => message.clone().unwrap_or_else(|| name.to_string()),
    }
}

/// `paired` is BlueZ's list when the task starts, for Reset.
async fn run_task(conn: Connection, adapter: Option<String>, paired: Vec<String>, task: Task) -> Result<(), String> {
    let adapter = adapter.ok_or("no Bluetooth adapter")?;
    let dev = |address: &str| props::device_path(&adapter, address);
    match task {
        Task::Radio(on) => within(CALL_LIMIT, set(&conn, &adapter, "org.bluez.Adapter1", "Powered", Value::from(on))).await,
        Task::Pair(address) => pair(&conn, &adapter, &dev(&address)).await,
        Task::TrackerSound(address, deadline) => super::tracker_sound::play(&conn, &dev(&address), deadline).await,
        Task::Connect(address) => connect(&conn, &dev(&address)).await,
        Task::Disconnect(address) => within(CALL_LIMIT, call(&conn, &dev(&address), "org.bluez.Device1", "Disconnect", &())).await,
        Task::Forget(address) => forget(&conn, &adapter, &dev(&address)).await,
        Task::Reset => {
            let mut first_error = Ok(());
            for address in paired {
                let r = forget(&conn, &adapter, &dev(&address)).await;
                first_error = first_error.and(r);
            }
            first_error
        }
    }
}

async fn forget(conn: &Connection, adapter: &str, dev: &str) -> Result<(), String> {
    let path = ObjectPath::try_from(dev).map_err(|e| e.to_string())?;
    within(CALL_LIMIT, call(conn, adapter, "org.bluez.Adapter1", "RemoveDevice", &(path,))).await
}

async fn connect(conn: &Connection, dev: &str) -> Result<(), String> {
    let r = within(CONNECT_LIMIT, call(conn, dev, "org.bluez.Device1", "Connect", &())).await;
    if r.as_ref().is_err_and(|e| e == NO_ANSWER) {
        let _ = within(CALL_LIMIT, call(conn, dev, "org.bluez.Device1", "Disconnect", &())).await;
    }
    r
}

async fn known_to_bluez(conn: &Connection, dev: &str) -> bool {
    call(conn, dev, "org.freedesktop.DBus.Properties", "Get", &("org.bluez.Device1", "Address")).await.is_ok()
}

/// Today's sequence: find the device (a short scan if BlueZ does not know it), pair with our
/// agent answering, trust, connect. A connect failure leaves it paired.
async fn pair(conn: &Connection, adapter: &str, dev: &str) -> Result<(), String> {
    if !known_to_bluez(conn, dev).await {
        call(conn, adapter, "org.bluez.Adapter1", "StartDiscovery", &()).await?;
        let mut waited = Duration::ZERO;
        while waited < LOOKUP_LIMIT && !known_to_bluez(conn, dev).await {
            async_io::Timer::after(LOOKUP_STEP).await;
            waited += LOOKUP_STEP;
        }
        let _ = call(conn, adapter, "org.bluez.Adapter1", "StopDiscovery", &()).await;
        if !known_to_bluez(conn, dev).await {
            return Err("not in range".into());
        }
    }
    let agent = ObjectPath::try_from(AGENT_PATH).map_err(|e| e.to_string())?;
    call(conn, "/org/bluez", "org.bluez.AgentManager1", "RegisterAgent", &(&agent, "KeyboardDisplay")).await?;
    let paired = within(PAIR_LIMIT, call(conn, dev, "org.bluez.Device1", "Pair", &())).await;
    if paired.as_ref().is_err_and(|e| e == NO_ANSWER) {
        let _ = call(conn, dev, "org.bluez.Device1", "CancelPairing", &()).await;
    }
    let _ = call(conn, "/org/bluez", "org.bluez.AgentManager1", "UnregisterAgent", &(&agent,)).await;
    paired?;
    set(conn, dev, "org.bluez.Device1", "Trusted", Value::from(true)).await?;
    connect(conn, dev).await
}

#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.bluez.Error")]
enum AgentError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Rejected(String),
}

/// Answers BlueZ's pairing questions by asking the engine's clients.
struct Agent {
    out: Out,
    slot: AnswerSlot,
}

impl Agent {
    async fn ask(&self, device: &OwnedObjectPath, kind: PromptKind, code: String) -> Result<Reply, AgentError> {
        let (answer, answered) = async_channel::bounded(1);
        *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(answer);
        let address = props::device_address(device.as_str()).unwrap_or_default();
        self.out.post(News::Prompt(Prompt { address, name: String::new(), kind: kind as i32, code }));
        let reply = answered.recv().await.map_err(|_| AgentError::Rejected("no answer".into()));
        self.out.post(News::PromptGone);
        match reply? {
            Reply::No => Err(AgentError::Rejected("refused".into())),
            r => Ok(r),
        }
    }

    fn show(&self, device: &OwnedObjectPath, code: String) {
        let address = props::device_address(device.as_str()).unwrap_or_default();
        self.out.post(News::Prompt(Prompt { address, name: String::new(), kind: PromptKind::Show as i32, code }));
    }
}

#[interface(name = "org.bluez.Agent1")]
impl Agent {
    async fn request_pin_code(&self, device: OwnedObjectPath) -> Result<String, AgentError> {
        match self.ask(&device, PromptKind::EnterPin, String::new()).await? {
            Reply::Code(code) => Ok(code),
            _ => Err(AgentError::Rejected("no code".into())),
        }
    }

    async fn request_passkey(&self, device: OwnedObjectPath) -> Result<u32, AgentError> {
        match self.ask(&device, PromptKind::EnterPasskey, String::new()).await? {
            Reply::Code(code) => code.trim().parse().map_err(|_| AgentError::Rejected("not a number".into())),
            _ => Err(AgentError::Rejected("no code".into())),
        }
    }

    async fn request_confirmation(&self, device: OwnedObjectPath, passkey: u32) -> Result<(), AgentError> {
        self.ask(&device, PromptKind::Confirm, format!("{passkey:06}")).await.map(drop)
    }

    fn display_pin_code(&self, device: OwnedObjectPath, pincode: String) {
        self.show(&device, pincode);
    }

    fn display_passkey(&self, device: OwnedObjectPath, passkey: u32, _entered: u16) {
        self.show(&device, format!("{passkey:06}"));
    }

    fn request_authorization(&self, _device: OwnedObjectPath) {}

    fn authorize_service(&self, _device: OwnedObjectPath, _uuid: String) {}

    fn cancel(&self) {
        self.slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        self.out.post(News::PromptGone);
    }

    fn release(&self) {}
}
