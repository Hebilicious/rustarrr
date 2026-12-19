use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use acid_cat_core::{Defect, Emitted};
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, BoxStream, StreamExt};
use tokio::sync::{broadcast, watch};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::schema::{
    DownloadCompletedPayload, DownloadFailedPayload, DownloadProgressedPayload,
    EpisodeAiredPayload, HealthChangedPayload, LibraryImportedPayload, LibraryReadyPayload,
    ReleaseGrabbedPayload,
};

const DEFAULT_CHANNEL_CAPACITY: usize = 256;
const DEFAULT_HISTORY_CAPACITY: usize = 512;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DomainEvent {
    ReleaseGrabbed(ReleaseGrabbedPayload),
    DownloadProgressed(DownloadProgressedPayload),
    DownloadCompleted(DownloadCompletedPayload),
    DownloadFailed(DownloadFailedPayload),
    LibraryImported(LibraryImportedPayload),
    LibraryReady(LibraryReadyPayload),
    EpisodeAired(EpisodeAiredPayload),
    HealthChanged(HealthChangedPayload),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventEnvelope {
    pub sequence: u64,
    pub event_id: String,
    pub timestamp: DateTime<Utc>,
    pub event: DomainEvent,
}

impl EventEnvelope {
    pub fn cursor(&self) -> String {
        self.sequence.to_string()
    }

    pub fn timestamp_rfc3339(&self) -> String {
        self.timestamp.to_rfc3339_opts(SecondsFormat::Millis, true)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BusRecord {
    pub envelope: EventEnvelope,
    pub truncated: bool,
}

pub type BusStream = BoxStream<'static, Result<BusRecord, Defect>>;

pub trait EventBus: Send + Sync {
    fn publish(&self, event: DomainEvent) -> EventEnvelope;
    fn subscribe(&self, cursor: Option<&str>, max_age_ms: Option<u64>) -> BusStream;
}

struct HistoryState {
    last_sequence: u64,
    entries: VecDeque<EventEnvelope>,
}

struct SubscriberGuard {
    count: Arc<watch::Sender<usize>>,
}

impl SubscriberGuard {
    fn acquire(count: Arc<watch::Sender<usize>>) -> Self {
        count.send_modify(|value| *value += 1);
        Self { count }
    }
}

impl Drop for SubscriberGuard {
    fn drop(&mut self) {
        self.count
            .send_modify(|value| *value = value.saturating_sub(1));
    }
}

pub struct InMemoryEventBus {
    history_limit: usize,
    history: Mutex<HistoryState>,
    sender: broadcast::Sender<EventEnvelope>,
    subscribers: Arc<watch::Sender<usize>>,
}

impl Default for InMemoryEventBus {
    fn default() -> Self {
        Self::new(DEFAULT_CHANNEL_CAPACITY, DEFAULT_HISTORY_CAPACITY)
    }
}

impl InMemoryEventBus {
    pub fn new(channel_capacity: usize, history_limit: usize) -> Self {
        let (sender, _) = broadcast::channel(channel_capacity.max(1));
        let (subscribers, _) = watch::channel(0);
        Self {
            history_limit: history_limit.max(1),
            history: Mutex::new(HistoryState {
                last_sequence: 0,
                entries: VecDeque::new(),
            }),
            sender,
            subscribers: Arc::new(subscribers),
        }
    }

    pub fn publish_at(&self, event: DomainEvent, timestamp: DateTime<Utc>) -> EventEnvelope {
        let mut state = self
            .history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.last_sequence += 1;
        let sequence = state.last_sequence;
        let envelope = EventEnvelope {
            sequence,
            event_id: format!("evt-{sequence}"),
            timestamp,
            event,
        };
        if state.entries.len() >= self.history_limit {
            state.entries.pop_front();
        }
        state.entries.push_back(envelope.clone());
        let _ = self.sender.send(envelope.clone());
        envelope
    }

    pub async fn wait_for_subscribers(&self, min_count: usize) {
        let mut rx = self.subscribers.subscribe();
        let _ = rx.wait_for(|count| *count >= min_count).await;
    }
}

impl EventBus for InMemoryEventBus {
    fn publish(&self, event: DomainEvent) -> EventEnvelope {
        self.publish_at(event, Utc::now())
    }

    fn subscribe(&self, cursor: Option<&str>, max_age_ms: Option<u64>) -> BusStream {
        let now = Utc::now();
        let cutoff = max_age_ms.map(|ms| now - chrono::Duration::milliseconds(ms as i64));

        let (replay, current_seq, pending_live_truncated, receiver, guard) = {
            let state = self
                .history
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let receiver = self.sender.subscribe();
            let guard = SubscriberGuard::acquire(self.subscribers.clone());
            let current_seq = state.last_sequence;
            let mut records = Vec::new();
            let mut pending_truncated = false;

            if let Some(raw_cursor) = cursor {
                match raw_cursor.parse::<u64>() {
                    Ok(parsed) if parsed > current_seq => {
                        pending_truncated = true;
                    }
                    Ok(parsed) => {
                        if state
                            .entries
                            .front()
                            .is_some_and(|oldest| parsed + 1 < oldest.sequence)
                        {
                            pending_truncated = true;
                        }
                        for item in state.entries.iter().filter(|item| item.sequence > parsed) {
                            if cutoff.is_some_and(|limit| item.timestamp < limit) {
                                pending_truncated = true;
                                continue;
                            }
                            let truncated = std::mem::take(&mut pending_truncated);
                            records.push(BusRecord {
                                envelope: item.clone(),
                                truncated,
                            });
                        }
                    }
                    Err(_) => {
                        pending_truncated = true;
                    }
                }
            }

            (records, current_seq, pending_truncated, receiver, guard)
        };

        let replay_stream = stream::iter(replay.into_iter().map(Ok));
        let mut pending_truncated = pending_live_truncated;
        let live_stream = BroadcastStream::new(receiver).filter_map(move |item| {
            let _keep_guard = &guard;
            let output = match item {
                Ok(envelope) if envelope.sequence > current_seq => {
                    if cutoff.is_some_and(|limit| envelope.timestamp < limit) {
                        pending_truncated = true;
                        None
                    } else {
                        let truncated = std::mem::take(&mut pending_truncated);
                        Some(Ok(BusRecord {
                            envelope,
                            truncated,
                        }))
                    }
                }
                Ok(_) => None,
                Err(BroadcastStreamRecvError::Lagged(_)) => {
                    pending_truncated = true;
                    None
                }
            };
            std::future::ready(output)
        });

        Pin::from(Box::new(replay_stream.chain(live_stream)))
    }
}

pub fn subscribe_filtered<P, F>(
    bus: &dyn EventBus,
    cursor: Option<&str>,
    max_age_ms: Option<u64>,
    mut map: F,
) -> BoxStream<'static, Result<Emitted<P>, Defect>>
where
    P: Send + 'static,
    F: FnMut(&DomainEvent) -> Option<P> + Send + 'static,
{
    let mut pending_truncated = false;
    bus.subscribe(cursor, max_age_ms)
        .filter_map(move |item| {
            let mapped = match item {
                Ok(record) => {
                    pending_truncated |= record.truncated;
                    map(&record.envelope.event).map(|payload| {
                        let mut emitted = Emitted::new(payload)
                            .event_id(record.envelope.event_id.clone())
                            .timestamp(record.envelope.timestamp_rfc3339())
                            .cursor(record.envelope.cursor());
                        if std::mem::take(&mut pending_truncated) {
                            emitted = emitted.truncated();
                        }
                        Ok(emitted)
                    })
                }
                Err(defect) => Some(Err(defect)),
            };
            std::future::ready(mapped)
        })
        .boxed()
}
