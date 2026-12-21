//! What the daemon remembers and announces: the activity log, the event
//! stream, and transfers waiting for the user's decision.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use qd_ipc::{ActivityEntry, Channel, PendingItem, PendingRequest};
use tokio::sync::{broadcast, oneshot};

/// Entries kept in the activity log.
const ACTIVITY_CAPACITY: usize = 200;
/// Events buffered per subscriber before the slowest one starts losing some.
const EVENT_BUFFER: usize = 256;
/// Requests that may wait for a decision at once; more are declined.
const MAX_PENDING: usize = 32;

pub(crate) type ConsentFuture = Pin<Box<dyn Future<Output = bool> + Send>>;

/// Optional details of an activity entry.
#[derive(Default)]
pub(crate) struct Details {
    pub peer: Option<String>,
    pub path: Option<PathBuf>,
    pub request: Option<u64>,
    pub drop: Option<u64>,
}

struct PendingSlot {
    info: PendingRequest,
    created: Instant,
    reply: oneshot::Sender<bool>,
}

#[derive(Default)]
struct PendingTable {
    next_id: u64,
    slots: BTreeMap<u64, PendingSlot>,
}

pub(crate) struct Hub {
    seq: AtomicU64,
    activity: Mutex<VecDeque<ActivityEntry>>,
    events: broadcast::Sender<ActivityEntry>,
    pending: Mutex<PendingTable>,
}

impl Hub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            seq: AtomicU64::new(0),
            activity: Mutex::new(VecDeque::new()),
            events: broadcast::channel(EVENT_BUFFER).0,
            pending: Mutex::new(PendingTable::default()),
        })
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ActivityEntry> {
        self.events.subscribe()
    }

    /// Records something that happened and tells subscribers. Progress
    /// updates are announced but not kept in the log.
    pub fn emit(&self, channel: Channel, kind: &str, message: String, details: Details) {
        let entry = ActivityEntry {
            seq: self.seq.fetch_add(1, Ordering::Relaxed) + 1,
            unix_time: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            channel,
            kind: kind.to_string(),
            message,
            peer: details.peer,
            path: details.path,
            request: details.request,
            drop: details.drop,
        };
        if kind != "progress" {
            let mut activity = self.activity.lock().expect("activity lock");
            if activity.len() >= ACTIVITY_CAPACITY {
                activity.pop_front();
            }
            activity.push_back(entry.clone());
        }
        // No subscribers is fine.
        let _ = self.events.send(entry);
    }

    /// The most recent `limit` entries, oldest first.
    pub fn recent(&self, limit: usize) -> Vec<ActivityEntry> {
        let activity = self.activity.lock().expect("activity lock");
        let skip = activity.len().saturating_sub(limit);
        activity.iter().skip(skip).cloned().collect()
    }

    pub fn pending_count(&self) -> usize {
        self.pending.lock().expect("pending lock").slots.len()
    }

    pub fn pending(&self) -> Vec<PendingRequest> {
        self.pending
            .lock()
            .expect("pending lock")
            .slots
            .values()
            .map(|slot| PendingRequest {
                age_seconds: slot.created.elapsed().as_secs(),
                ..slot.info.clone()
            })
            .collect()
    }

    /// Registers a transfer that needs the user's decision. The returned
    /// future resolves to that decision; if the caller drops it first (its
    /// own timeout), the request disappears from the pending list.
    pub fn ask(
        self: &Arc<Self>,
        channel: Channel,
        from: String,
        items: Vec<PendingItem>,
        pin: Option<String>,
    ) -> ConsentFuture {
        let (reply, answer) = oneshot::channel();
        let id = {
            let mut table = self.pending.lock().expect("pending lock");
            if table.slots.len() >= MAX_PENDING {
                drop(table);
                self.emit(
                    channel,
                    "declined",
                    format!(
                        "permintaan dari \"{from}\" ditolak: terlalu banyak permintaan menunggu"
                    ),
                    Details::default(),
                );
                return Box::pin(async { false });
            }
            table.next_id += 1;
            let id = table.next_id;
            table.slots.insert(
                id,
                PendingSlot {
                    info: PendingRequest {
                        id,
                        channel,
                        from: from.clone(),
                        items: items.clone(),
                        pin: pin.clone(),
                        age_seconds: 0,
                    },
                    created: Instant::now(),
                    reply,
                },
            );
            id
        };

        let listed: Vec<String> = items
            .iter()
            .take(5)
            .map(|item| match item.size {
                Some(size) => format!("{} ({})", item.name, crate::human_size(size)),
                None => item.name.clone(),
            })
            .collect();
        let more = items.len().saturating_sub(listed.len());
        let mut message = format!("permintaan #{id} dari \"{from}\"");
        if let Some(pin) = &pin {
            message.push_str(&format!(", PIN {pin}"));
        }
        message.push_str(&format!(": {}", listed.join(", ")));
        if more > 0 {
            message.push_str(&format!(" dan {more} lainnya"));
        }
        if items.iter().any(|item| item.dangerous) {
            message.push_str(" [!] ada file yang bisa menjalankan program");
        }
        self.emit(
            channel,
            "request",
            message,
            Details {
                request: Some(id),
                ..Details::default()
            },
        );

        let guard = PendingGuard {
            hub: self.clone(),
            id,
            channel,
        };
        Box::pin(async move {
            let _guard = guard;
            answer.await.unwrap_or(false)
        })
    }

    /// Applies the user's decision. `false` if there is no such request.
    pub fn resolve(&self, id: u64, accept: bool) -> bool {
        let slot = self.pending.lock().expect("pending lock").slots.remove(&id);
        let Some(slot) = slot else {
            return false;
        };
        let channel = slot.info.channel;
        // The asker may have given up in this very moment; that is fine.
        let _ = slot.reply.send(accept);
        let (kind, verb) = if accept {
            ("request-accepted", "diterima")
        } else {
            ("request-rejected", "ditolak")
        };
        self.emit(
            channel,
            kind,
            format!("permintaan #{id} {verb}"),
            Details {
                request: Some(id),
                ..Details::default()
            },
        );
        true
    }
}

/// Removes a request nobody answered when its asker stops waiting.
struct PendingGuard {
    hub: Arc<Hub>,
    id: u64,
    channel: Channel,
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        let unanswered = self
            .hub
            .pending
            .lock()
            .expect("pending lock")
            .slots
            .remove(&self.id)
            .is_some();
        if unanswered {
            self.hub.emit(
                self.channel,
                "request-expired",
                format!("permintaan #{} kedaluwarsa tanpa jawaban", self.id),
                Details {
                    request: Some(self.id),
                    ..Details::default()
                },
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str) -> PendingItem {
        PendingItem {
            name: name.into(),
            size: Some(2048),
            dangerous: false,
        }
    }

    #[tokio::test]
    async fn decisions_reach_the_asker() {
        let hub = Hub::new();
        let first = hub.ask(
            Channel::QuickShare,
            "Pixel".into(),
            vec![item("a.jpg")],
            Some("1234".into()),
        );
        let second = hub.ask(Channel::Iphone, "iPhone".into(), vec![item("b.jpg")], None);
        let pending = hub.pending();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].pin.as_deref(), Some("1234"));

        assert!(hub.resolve(pending[0].id, true));
        assert!(hub.resolve(pending[1].id, false));
        assert!(!hub.resolve(pending[0].id, true), "already answered");
        assert!(first.await);
        assert!(!second.await);
        assert_eq!(hub.pending_count(), 0);

        let kinds: Vec<String> = hub.recent(10).into_iter().map(|e| e.kind).collect();
        assert_eq!(
            kinds,
            vec!["request", "request", "request-accepted", "request-rejected"]
        );
        let first_message = &hub.recent(10)[0].message;
        assert!(first_message.contains("PIN 1234") && first_message.contains("a.jpg (2.0 KB)"));
    }

    #[tokio::test]
    async fn abandoned_requests_are_cleaned_up() {
        let hub = Hub::new();
        let future = hub.ask(
            Channel::QuickShare,
            "Pixel".into(),
            vec![item("a.jpg")],
            None,
        );
        assert_eq!(hub.pending_count(), 1);
        drop(future);
        assert_eq!(hub.pending_count(), 0);
        assert_eq!(hub.recent(10).last().unwrap().kind, "request-expired");
    }

    #[tokio::test]
    async fn too_many_waiting_requests_are_declined() {
        let hub = Hub::new();
        let waiting: Vec<_> = (0..MAX_PENDING)
            .map(|i| hub.ask(Channel::Iphone, format!("hp {i}"), vec![item("x")], None))
            .collect();
        assert!(
            !hub.ask(Channel::Iphone, "satu lagi".into(), vec![item("x")], None)
                .await
        );
        assert_eq!(hub.pending_count(), MAX_PENDING);
        drop(waiting);
    }

    #[test]
    fn log_is_bounded_and_progress_is_not_kept() {
        let hub = Hub::new();
        let mut events = hub.subscribe();
        hub.emit(
            Channel::Daemon,
            "progress",
            "50%".into(),
            Details::default(),
        );
        assert!(hub.recent(10).is_empty());
        assert_eq!(events.try_recv().unwrap().kind, "progress");

        for i in 0..ACTIVITY_CAPACITY + 10 {
            hub.emit(Channel::Daemon, "x", format!("{i}"), Details::default());
        }
        let recent = hub.recent(1000);
        assert_eq!(recent.len(), ACTIVITY_CAPACITY);
        assert_eq!(
            recent.last().unwrap().message,
            format!("{}", ACTIVITY_CAPACITY + 9)
        );
        assert_eq!(hub.recent(3).len(), 3);
    }
}
