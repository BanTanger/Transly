//! The T31 F05 event surface: snapshot, ack, `EVENT_GAP` and resubscribe.
//!
//! The hub is the same one the Tauri `desktop_subscribe`/`desktop_ack`
//! commands drive; only the sink differs (a `Vec` instead of a `Channel`). That
//! keeps the 64-unacked cap, the ack deadline and the snapshot cursor testable
//! without a window.

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use transly_app::jobs::JobHostEvent;
use transly_app::ui_subscription::SubscriptionHub;
use transly_core::Id;

fn job_id() -> Id {
    Id::try_from(uuid::Uuid::now_v7().to_string()).expect("canonical job id")
}

fn event(seq: u64, generation: u32, job: &Id) -> JobHostEvent {
    JobHostEvent::Job(
        serde_json::from_value(json!({
            "schema_version": 1,
            "event": "job.state",
            "job_id": job.as_str(),
            "document_id": null,
            "generation": generation,
            "event_seq": seq,
            "state": "running",
            "stage": "ingest",
            "progress": { "completed": 0, "total": null, "unit": "step" },
            "warnings": [],
            "warnings_count": 0,
            "error": null,
            "updated_at": "2026-12-05T00:00:00.000Z",
        }))
        .expect("canonical JobEvent"),
    )
}

fn collector() -> (Arc<Mutex<Vec<Value>>>, Arc<dyn Fn(Value) + Send + Sync>) {
    let frames = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&frames);
    (
        frames,
        Arc::new(move |value| {
            sink.lock().unwrap_or_else(|poison| poison.into_inner()).push(value);
        }),
    )
}

fn wait_for(frames: &Arc<Mutex<Vec<Value>>>, count: usize, deadline: Duration) -> bool {
    let until = Instant::now() + deadline;
    while Instant::now() < until {
        if frames.lock().unwrap_or_else(|poison| poison.into_inner()).len() >= count {
            return true;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    false
}

fn seq_of(frame: &Value) -> Option<u64> {
    frame.get("event_seq").and_then(Value::as_u64)
}

#[test]
fn forwards_only_events_after_the_snapshot_for_this_job() {
    let hub = SubscriptionHub::new();
    let job = job_id();
    let other = job_id();
    let (frames, sink) = collector();
    let (sender, receiver) = mpsc::channel();
    let id = hub.open(job.clone(), 10, receiver, sink);

    // Covered by the snapshot, another job, then the first new event.
    sender.send(event(10, 1, &job)).expect("send");
    sender.send(event(11, 1, &other)).expect("other job");
    sender.send(event(12, 1, &job)).expect("send");

    assert!(wait_for(&frames, 1, Duration::from_secs(2)), "no frame");
    std::thread::sleep(Duration::from_millis(50));
    let frames = frames.lock().unwrap_or_else(|poison| poison.into_inner());
    assert_eq!(frames.len(), 1, "only the post-snapshot event is forwarded");
    assert_eq!(seq_of(&frames[0]), Some(12));
    drop(frames);

    hub.ack(&id, 12);
    drop(sender);
}

#[test]
fn sixty_five_unacked_events_emit_event_gap_and_close() {
    let hub = SubscriptionHub::new();
    let job = job_id();
    let (frames, sink) = collector();
    let (sender, receiver) = mpsc::channel();
    let _id = hub.open(job.clone(), 0, receiver, sink);

    for seq in 1..=65 {
        sender.send(event(seq, 1, &job)).expect("send");
    }

    assert!(wait_for(&frames, 66, Duration::from_secs(3)), "gap never fired");
    let frames = frames.lock().unwrap_or_else(|poison| poison.into_inner());
    assert_eq!(frames.len(), 66, "65 events plus one gap frame");
    assert_eq!(seq_of(&frames[64]), Some(65));
    let gap = frames.last().expect("gap frame");
    assert_eq!(gap["type"], "EVENT_GAP");
    assert_eq!(gap["reason"], "unacked");
    drop(frames);

    // The forwarding thread removes its subscription after the gap.
    let until = Instant::now() + Duration::from_secs(2);
    while hub.len() != 0 && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(hub.len(), 0, "closed subscription is not retained");
}

#[test]
fn acking_each_event_keeps_the_subscription_open() {
    let hub = SubscriptionHub::new();
    let job = job_id();
    let (frames, sink) = collector();
    let (sender, receiver) = mpsc::channel();
    let id = hub.open(job.clone(), 0, receiver, sink);

    for seq in 1..=80 {
        sender.send(event(seq, 1, &job)).expect("send");
        assert!(
            wait_for(&frames, seq as usize, Duration::from_secs(2)),
            "event {seq} not forwarded"
        );
        hub.ack(&id, seq);
    }

    std::thread::sleep(Duration::from_millis(50));
    let frames = frames.lock().unwrap_or_else(|poison| poison.into_inner());
    assert_eq!(frames.len(), 80, "no gap when every event is acked");
    assert!(frames.iter().all(|frame| frame["type"] != "EVENT_GAP"));
    drop(frames);

    assert_eq!(hub.len(), 1, "acked subscription stays open");
    drop(sender);
}

#[test]
fn an_ack_deadline_emits_event_gap() {
    let hub = SubscriptionHub::with_ack_timeout(Duration::from_millis(80));
    let job = job_id();
    let (frames, sink) = collector();
    let (sender, receiver) = mpsc::channel();
    let _id = hub.open(job.clone(), 0, receiver, sink);

    sender.send(event(1, 1, &job)).expect("send");
    assert!(wait_for(&frames, 2, Duration::from_secs(2)), "deadline never fired");
    let frames = frames.lock().unwrap_or_else(|poison| poison.into_inner());
    let gap = frames.last().expect("gap frame");
    assert_eq!(gap["type"], "EVENT_GAP");
    assert_eq!(gap["reason"], "ack_timeout");
    drop(frames);

    drop(sender);
}
