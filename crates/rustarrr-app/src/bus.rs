use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use acid_cat_core::{Defect, Emitted};
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, BoxStream, StreamExt};
use tokio::sync::broadcast;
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

pub struct InMemoryEventBus {
    next_sequence: AtomicU64,
    history_limit: usize,
    history: Mutex<VecDeque<EventEnvelope>>,
    sender: broadcast::Sender<EventEnvelope>,
}

impl Default for InMemoryEventBus {
    fn default() -> Self {
        Self::new(DEFAULT_CHANNEL_CAPACITY, DEFAULT_HISTORY_CAPACITY)
    }
}

impl InMemoryEventBus {
    pub fn new(channel_capacity: usize, history_limit: usize) -> Self {
        let (sender, _) = broadcast::channel(channel_capacity.max(16));
        Self {
            next_sequence: AtomicU64::new(1),
            history_limit: history_limit.max(1),
            history: Mutex::new(VecDeque::new()),
            sender,
        }
    }
}

impl EventBus for InMemoryEventBus {
    fn publish(&self, event: DomainEvent) -> EventEnvelope {
        let mut history = self
            .history
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let sequence = self.next_sequence.fetch_add(1, Ordering::Relaxed);
        let envelope = EventEnvelope {
            sequence,
            event_id: format!("evt-{sequence}"),
            timestamp: Utc::now(),
            event,
        };
        if history.len() >= self.history_limit {
            history.pop_front();
        }
        history.push_back(envelope.clone());
        let _ = self.sender.send(envelope.clone());
        envelope
    }

    fn subscribe(&self, cursor: Option<&str>, max_age_ms: Option<u64>) -> BusStream {
        let now = Utc::now();
        let cutoff = max_age_ms.map(|ms| now - chrono::Duration::milliseconds(ms as i64));

        let (replay, last_replayed_seq, receiver) = {
            let history = self
                .history
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let receiver = self.sender.subscribe();
            let mut records = Vec::new();
            let mut last_seq = history.back().map_or(0, |item| item.sequence);

            if let Some(raw_cursor) = cursor
                && let Ok(parsed) = raw_cursor.parse::<u64>()
            {
                let oldest_seq = history.front().map(|item| item.sequence);
                let mut truncated = oldest_seq.is_some_and(|oldest| parsed + 1 < oldest);
                for item in history.iter().filter(|item| item.sequence > parsed) {
                    if cutoff.is_some_and(|limit| item.timestamp < limit) {
                        continue;
                    }
                    records.push(BusRecord {
                        envelope: item.clone(),
                        truncated,
                    });
                    truncated = false;
                    last_seq = item.sequence;
                }
                last_seq = last_seq.max(parsed);
            }
            (records, last_seq, receiver)
        };

        let replay_stream = stream::iter(replay.into_iter().map(Ok));
        let mut lagged = false;
        let live_stream = BroadcastStream::new(receiver).filter_map(move |item| {
            let output = match item {
                Ok(envelope) if envelope.sequence > last_replayed_seq => {
                    let was_lagged = std::mem::take(&mut lagged);
                    if cutoff.is_some_and(|limit| envelope.timestamp < limit) {
                        None
                    } else {
                        Some(Ok(BusRecord {
                            envelope,
                            truncated: was_lagged,
                        }))
                    }
                }
                Ok(_) => None,
                Err(BroadcastStreamRecvError::Lagged(_)) => {
                    lagged = true;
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
    bus.subscribe(cursor, max_age_ms)
        .filter_map(move |item| {
            let mapped = match item {
                Ok(record) => map(&record.envelope.event).map(|payload| {
                    let mut emitted = Emitted::new(payload)
                        .event_id(record.envelope.event_id.clone())
                        .timestamp(record.envelope.timestamp_rfc3339())
                        .cursor(record.envelope.cursor());
                    if record.truncated {
                        emitted = emitted.truncated();
                    }
                    Ok(emitted)
                }),
                Err(defect) => Some(Err(defect)),
            };
            std::future::ready(mapped)
        })
        .boxed()
}
