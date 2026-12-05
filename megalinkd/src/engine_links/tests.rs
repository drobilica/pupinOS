use super::{Delivery, EngineLinks};
use megalink_proto::{Body, EngineCall, FailureCode};
use prost::Message;
use pupin_engine::Host;
use pupin_engine::api::test::{self, Event, Op, Ping, Reply, Set};
use pupin_engine::test_engine::TestEngine;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

fn engine_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("megalinkd-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn serve_test_engine(dir: &std::path::Path) -> JoinHandle<()> {
    let listener = UnixListener::bind(pupin_engine::socket_in(dir, "test")).unwrap();
    std::thread::spawn(move || {
        let mut host = Host::new();
        host.exit_when_idle(Duration::from_millis(100));
        host.serve(listener, Box::new(TestEngine::default())).unwrap();
        host.run().unwrap();
    })
}

fn call(op: Op, control: bool) -> EngineCall {
    EngineCall { engine: "test".into(), data: test::call(op), control }
}

/// Everything the links deliver until `count` deliveries arrived.
fn receive(links: &mut EngineLinks, count: usize) -> Vec<Delivery> {
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut got = Vec::new();
    while got.len() < count && Instant::now() < deadline {
        got.extend(links.receive());
        std::thread::sleep(Duration::from_millis(5));
    }
    got
}

fn failure_code(d: &Delivery) -> Option<FailureCode> {
    match &d.body {
        Body::Failure(f) => FailureCode::try_from(f.code).ok(),
        _ => None,
    }
}

#[test]
fn calls_reach_the_engine_and_events_reach_every_watcher() {
    let dir = engine_dir("forward");
    let host = serve_test_engine(&dir);
    let mut links = EngineLinks::in_dir(&dir);
    assert_eq!(links.names(), ["test"]);

    assert!(links.watch(1, 10, "test").is_empty(), "the first watch waits for the engine");
    let done = receive(&mut links, 1);
    assert!(matches!(done[..], [Delivery { token: 1, id: 10, body: Body::Done(_) }]));
    let second = links.watch(2, 20, "test");
    assert!(matches!(second[..], [Delivery { token: 2, id: 20, body: Body::Done(_) }]), "later watchers are added at once");

    assert!(links.call(3, 30, call(Op::Ping(Ping {}), false)).is_empty());
    let pong = receive(&mut links, 1);
    match &pong[..] {
        [Delivery { token: 3, id: 30, body: Body::EngineReply(r) }] => assert_eq!(Reply::decode(r.data.as_slice()).unwrap().pong, "pong"),
        other => panic!("{other:?}"),
    }

    links.call(3, 31, call(Op::Set(Set { value: 4 }), true));
    let got = receive(&mut links, 3);
    let mut heard: Vec<u64> = got.iter().filter(|d| d.id == 0).map(|d| d.token).collect();
    heard.sort();
    assert_eq!(heard, [1, 2]);
    let event = got.iter().find_map(|d| match &d.body {
        Body::EngineEvent(e) => Some(Event::decode(e.data.as_slice()).unwrap()),
        _ => None,
    });
    assert_eq!(event.unwrap().value, 4);

    for token in [1, 2, 3] {
        links.forget(token);
    }
    assert!(links.fds().is_empty(), "no user left, no link");
    host.join().unwrap();
}

#[test]
fn refusals_come_back_to_the_caller() {
    let dir = engine_dir("refuse");
    let mut links = EngineLinks::in_dir(&dir);
    let missing = links.call(1, 5, call(Op::Ping(Ping {}), false));
    assert_eq!(missing.iter().map(failure_code).collect::<Vec<_>>(), [Some(FailureCode::NotFound)]);
    let bad = links.watch(1, 6, "../etc");
    assert_eq!(bad.iter().map(failure_code).collect::<Vec<_>>(), [Some(FailureCode::BadRequest)]);
}

#[test]
fn a_vanished_engine_answers_what_was_waiting() {
    let dir = engine_dir("vanish");
    let listener = UnixListener::bind(pupin_engine::socket_in(&dir, "test")).unwrap();
    let mut links = EngineLinks::in_dir(&dir);
    assert!(links.call(1, 7, call(Op::Ping(Ping {}), false)).is_empty());
    drop(listener.accept().unwrap());
    let got = receive(&mut links, 1);
    assert!(matches!(got[..], [Delivery { token: 1, id: 7, .. }]));
    assert_eq!(failure_code(&got[0]), Some(FailureCode::Unknown));
    assert!(links.fds().is_empty());
}
