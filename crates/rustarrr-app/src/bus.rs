use std::collections::VecDeque;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use acid_cat_core::{Defect, Emitted};
use chrono::{DateTime, SecondsFormat, Utc};
use futures::stream::{self, BoxStream, StreamExt};
use rustarrr_store::{EventRecord, MediaTarget, Store, StoreError, StoreResult};
use serde_json::{Value, json};
use tokio::sync::{broadcast, watch};
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_util::sync::CancellationToken;

use crate::schema::{
    DownloadCompletedPayload, DownloadFailedPayload, DownloadProgressedPayload, DownloadProtocol,
    DownloadState, EpisodeAiredPayload, HealthChangedPayload, LibraryImportedPayload,
    LibraryReadyPayload, PolicyDecisionSummary, ReleaseGrabbedPayload, RuleScore,
};

const DEFAULT_CHANNEL_CAPACITY: usize = 256;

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

impl DomainEvent {
    pub fn event_type(&self) -> &'static str {
        match self {
            Self::ReleaseGrabbed(_) => "release.grabbed",
            Self::DownloadProgressed(_) => "download.progressed",
            Self::DownloadCompleted(_) => "download.completed",
            Self::DownloadFailed(_) => "download.failed",
            Self::LibraryImported(_) => "library.imported",
            Self::LibraryReady(_) => "library.ready",
            Self::EpisodeAired(_) => "episode.aired",
            Self::HealthChanged(_) => "health.changed",
        }
    }

    pub fn entity_id(&self) -> Option<&str> {
        match self {
            Self::ReleaseGrabbed(p) => Some(p.download_id.as_str()),
            Self::DownloadProgressed(p) => Some(p.download_id.as_str()),
            Self::DownloadCompleted(p) => Some(p.download_id.as_str()),
            Self::DownloadFailed(p) => Some(p.download_id.as_str()),
            Self::LibraryImported(p) => Some(p.media_file_id.as_str()),
            Self::LibraryReady(p) => Some(p.media_file_id.as_str()),
            Self::EpisodeAired(p) => Some(p.episode_id.as_str()),
            Self::HealthChanged(p) => Some(p.issue.component.as_str()),
        }
    }

    pub fn to_payload_json(&self) -> Result<Value, serde_json::Error> {
        match self {
            Self::ReleaseGrabbed(p) => serde_json::to_value(p),
            Self::DownloadProgressed(p) => serde_json::to_value(p),
            Self::DownloadCompleted(p) => serde_json::to_value(p),
            Self::DownloadFailed(p) => serde_json::to_value(p),
            Self::LibraryImported(p) => serde_json::to_value(p),
            Self::LibraryReady(p) => serde_json::to_value(p),
            Self::EpisodeAired(p) => serde_json::to_value(p),
            Self::HealthChanged(p) => serde_json::to_value(p),
        }
    }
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
    fn subscribe(&self, cursor: Option<&str>, max_age_ms: Option<u64>) -> BusStream;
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

struct PumpShutdownGuard {
    cancel: CancellationToken,
}

impl Drop for PumpShutdownGuard {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct PumpExitGuard {
    pump_alive: Arc<AtomicBool>,
    pump_closed: CancellationToken,
}

impl Drop for PumpExitGuard {
    fn drop(&mut self) {
        self.pump_alive.store(false, Ordering::Release);
        self.pump_closed.cancel();
    }
}

pub struct StoreEventBus {
    store: Arc<Store>,
    sender: broadcast::Sender<EventEnvelope>,
    subscribers: Arc<watch::Sender<usize>>,
    latest_seq: Arc<AtomicU64>,
    pumped_seq: Arc<watch::Sender<u64>>,
    pump_alive: Arc<AtomicBool>,
    pump_closed: CancellationToken,
    pump_handle: tokio::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    shutdown: PumpShutdownGuard,
}

impl StoreEventBus {
    pub async fn start(store: Arc<Store>) -> StoreResult<Self> {
        Self::start_with_capacity(store, DEFAULT_CHANNEL_CAPACITY).await
    }

    pub async fn start_with_capacity(
        store: Arc<Store>,
        channel_capacity: usize,
    ) -> StoreResult<Self> {
        let bounds = store.event_log_bounds().await?;
        let mut live_sub = store.subscribe_events(bounds.latest_seq).await?;

        let (sender, _) = broadcast::channel(channel_capacity.max(1));
        let (subscribers, _) = watch::channel(0);
        let (pumped_seq, _) = watch::channel(bounds.latest_seq);
        let pumped_seq = Arc::new(pumped_seq);
        let latest_seq = Arc::new(AtomicU64::new(bounds.latest_seq));
        let pump_alive = Arc::new(AtomicBool::new(true));
        let cancel = CancellationToken::new();
        let pump_closed = CancellationToken::new();

        let pump_store = Arc::clone(&store);
        let pump_sender = sender.clone();
        let pump_latest = Arc::clone(&latest_seq);
        let pump_pumped = Arc::clone(&pumped_seq);
        let pump_flag = Arc::clone(&pump_alive);
        let pump_cancel = cancel.clone();
        let pump_closed_signal = pump_closed.clone();

        let handle = tokio::spawn(async move {
            let _exit_guard = PumpExitGuard {
                pump_alive: pump_flag,
                pump_closed: pump_closed_signal,
            };
            loop {
                let next = tokio::select! {
                    biased;
                    _ = pump_cancel.cancelled() => {
                        live_sub.close();
                        return;
                    }
                    event = live_sub.next_event() => event,
                };
                match next {
                    Ok(Some(record)) => {
                        let seq = record.seq;
                        pump_latest.fetch_max(seq, Ordering::AcqRel);
                        if let Some(envelope) = hydrate_event_record(&pump_store, record).await {
                            let _ = pump_sender.send(envelope);
                        }
                        pump_pumped.send_modify(|cur| {
                            if seq > *cur {
                                *cur = seq;
                            }
                        });
                    }
                    Ok(None) | Err(_) => {
                        return;
                    }
                }
            }
        });

        Ok(Self {
            store,
            sender,
            subscribers: Arc::new(subscribers),
            latest_seq,
            pumped_seq,
            pump_alive,
            pump_closed,
            pump_handle: tokio::sync::Mutex::new(Some(handle)),
            shutdown: PumpShutdownGuard { cancel },
        })
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel.cancel();
        let handle = self.pump_handle.lock().await.take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    pub fn is_healthy(&self) -> bool {
        self.pump_alive.load(Ordering::Acquire)
    }

    pub fn observe_committed_seq(&self, seq: u64) {
        self.latest_seq.fetch_max(seq, Ordering::AcqRel);
    }

    pub async fn wait_for_pump_seq(&self, target_seq: u64) {
        let mut rx = self.pumped_seq.subscribe();
        let _ = rx.wait_for(|seq| *seq >= target_seq).await;
    }

    pub async fn publish(&self, event: DomainEvent) -> StoreResult<EventEnvelope> {
        self.publish_at(event, Utc::now()).await
    }

    pub async fn publish_at(
        &self,
        event: DomainEvent,
        timestamp: DateTime<Utc>,
    ) -> StoreResult<EventEnvelope> {
        let payload = event
            .to_payload_json()
            .map_err(|err| StoreError::Serialization(err.to_string()))?;
        let record = self
            .store
            .append_event(
                event.event_type(),
                event.entity_id(),
                payload,
                Some(timestamp),
            )
            .await?;
        self.observe_committed_seq(record.seq);
        Ok(EventEnvelope {
            sequence: record.seq,
            event_id: format!("evt-{}", record.seq),
            timestamp: record.occurred_at,
            event,
        })
    }

    pub async fn wait_for_subscribers(&self, min_count: usize) {
        let mut rx = self.subscribers.subscribe();
        let _ = rx.wait_for(|count| *count >= min_count).await;
    }
}

enum StoreStreamState {
    Init {
        store: Arc<Store>,
        cursor: Option<String>,
        cutoff: Option<DateTime<Utc>>,
        min_live_seq: u64,
        live_rx: BroadcastStream<EventEnvelope>,
        pump_closed: CancellationToken,
        guard: SubscriberGuard,
    },
    Replaying {
        replay: VecDeque<EventEnvelope>,
        last_seq: u64,
        pending_truncated: bool,
        cutoff: Option<DateTime<Utc>>,
        live_rx: BroadcastStream<EventEnvelope>,
        pump_closed: CancellationToken,
        guard: SubscriberGuard,
    },
    Live {
        last_seq: u64,
        pending_truncated: bool,
        cutoff: Option<DateTime<Utc>>,
        live_rx: BroadcastStream<EventEnvelope>,
        pump_closed: CancellationToken,
        guard: SubscriberGuard,
    },
    Closed,
}

impl EventBus for StoreEventBus {
    fn subscribe(&self, cursor: Option<&str>, max_age_ms: Option<u64>) -> BusStream {
        let cutoff = max_age_ms.map(|ms| Utc::now() - chrono::Duration::milliseconds(ms as i64));
        let live_rx = BroadcastStream::new(self.sender.subscribe());
        let guard = SubscriberGuard::acquire(Arc::clone(&self.subscribers));
        let min_live_seq = self.latest_seq.load(Ordering::Acquire);

        let initial = StoreStreamState::Init {
            store: Arc::clone(&self.store),
            cursor: cursor.map(str::to_owned),
            cutoff,
            min_live_seq,
            live_rx,
            pump_closed: self.pump_closed.clone(),
            guard,
        };

        let stream = stream::unfold(initial, |mut state| async move {
            loop {
                match state {
                    StoreStreamState::Closed => return None,
                    StoreStreamState::Init {
                        store,
                        cursor,
                        cutoff,
                        min_live_seq,
                        live_rx,
                        pump_closed,
                        guard,
                    } => match cursor {
                        None => {
                            state = StoreStreamState::Live {
                                last_seq: min_live_seq,
                                pending_truncated: false,
                                cutoff,
                                live_rx,
                                pump_closed,
                                guard,
                            };
                        }
                        Some(raw_cursor) => {
                            let bounds = match store.event_log_bounds().await {
                                Ok(b) => b,
                                Err(err) => {
                                    return Some((
                                        Err(Defect::new(format!(
                                            "event_log bounds query failed: {err}"
                                        ))),
                                        StoreStreamState::Closed,
                                    ));
                                }
                            };
                            match raw_cursor.parse::<u64>() {
                                Ok(parsed) if parsed <= bounds.latest_seq => {
                                    let mut pending_truncated = match bounds.oldest_seq {
                                        Some(oldest) => parsed + 1 < oldest,
                                        None => parsed < bounds.latest_seq,
                                    };
                                    let records = match store.events_after(parsed).await {
                                        Ok(r) => r,
                                        Err(err) => {
                                            return Some((
                                                Err(Defect::new(format!(
                                                    "event_log replay failed: {err}"
                                                ))),
                                                StoreStreamState::Closed,
                                            ));
                                        }
                                    };
                                    let mut replay = VecDeque::with_capacity(records.len());
                                    for rec in records {
                                        let is_known_acidcat =
                                            is_acidcat_event_type(&rec.event_type);
                                        if let Some(env) = hydrate_event_record(&store, rec).await {
                                            replay.push_back(env);
                                        } else if is_known_acidcat {
                                            pending_truncated = true;
                                        }
                                    }
                                    state = StoreStreamState::Replaying {
                                        replay,
                                        last_seq: parsed,
                                        pending_truncated,
                                        cutoff,
                                        live_rx,
                                        pump_closed,
                                        guard,
                                    };
                                }
                                _ => {
                                    state = StoreStreamState::Live {
                                        last_seq: min_live_seq,
                                        pending_truncated: true,
                                        cutoff,
                                        live_rx,
                                        pump_closed,
                                        guard,
                                    };
                                }
                            }
                        }
                    },
                    StoreStreamState::Replaying {
                        mut replay,
                        mut last_seq,
                        mut pending_truncated,
                        cutoff,
                        live_rx,
                        pump_closed,
                        guard,
                    } => {
                        if let Some(envelope) = replay.pop_front() {
                            if envelope.sequence <= last_seq {
                                state = StoreStreamState::Replaying {
                                    replay,
                                    last_seq,
                                    pending_truncated,
                                    cutoff,
                                    live_rx,
                                    pump_closed,
                                    guard,
                                };
                                continue;
                            }
                            last_seq = envelope.sequence;
                            if cutoff.is_some_and(|limit| envelope.timestamp < limit) {
                                pending_truncated = true;
                                state = StoreStreamState::Replaying {
                                    replay,
                                    last_seq,
                                    pending_truncated,
                                    cutoff,
                                    live_rx,
                                    pump_closed,
                                    guard,
                                };
                                continue;
                            }
                            let truncated = std::mem::take(&mut pending_truncated);
                            let next_state = StoreStreamState::Replaying {
                                replay,
                                last_seq,
                                pending_truncated,
                                cutoff,
                                live_rx,
                                pump_closed,
                                guard,
                            };
                            return Some((
                                Ok(BusRecord {
                                    envelope,
                                    truncated,
                                }),
                                next_state,
                            ));
                        }
                        state = StoreStreamState::Live {
                            last_seq,
                            pending_truncated,
                            cutoff,
                            live_rx,
                            pump_closed,
                            guard,
                        };
                    }
                    StoreStreamState::Live {
                        mut last_seq,
                        mut pending_truncated,
                        cutoff,
                        mut live_rx,
                        pump_closed,
                        guard,
                    } => {
                        let next_item = tokio::select! {
                            biased;
                            item = live_rx.next() => Some(item),
                            _ = pump_closed.cancelled() => None,
                        };
                        match next_item {
                            None => return None,
                            Some(Some(Ok(envelope))) => {
                                if envelope.sequence <= last_seq {
                                    state = StoreStreamState::Live {
                                        last_seq,
                                        pending_truncated,
                                        cutoff,
                                        live_rx,
                                        pump_closed,
                                        guard,
                                    };
                                    continue;
                                }
                                last_seq = envelope.sequence;
                                if cutoff.is_some_and(|limit| envelope.timestamp < limit) {
                                    pending_truncated = true;
                                    state = StoreStreamState::Live {
                                        last_seq,
                                        pending_truncated,
                                        cutoff,
                                        live_rx,
                                        pump_closed,
                                        guard,
                                    };
                                    continue;
                                }
                                let truncated = std::mem::take(&mut pending_truncated);
                                let next_state = StoreStreamState::Live {
                                    last_seq,
                                    pending_truncated,
                                    cutoff,
                                    live_rx,
                                    pump_closed,
                                    guard,
                                };
                                return Some((
                                    Ok(BusRecord {
                                        envelope,
                                        truncated,
                                    }),
                                    next_state,
                                ));
                            }
                            Some(Some(Err(BroadcastStreamRecvError::Lagged(_)))) => {
                                pending_truncated = true;
                                state = StoreStreamState::Live {
                                    last_seq,
                                    pending_truncated,
                                    cutoff,
                                    live_rx,
                                    pump_closed,
                                    guard,
                                };
                            }
                            Some(None) => return None,
                        }
                    }
                }
            }
        });

        Pin::from(Box::new(stream))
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

fn is_acidcat_event_type(event_type: &str) -> bool {
    matches!(
        event_type,
        "release.grabbed"
            | "download.progressed"
            | "download.completed"
            | "download.failed"
            | "library.imported"
            | "library.ready"
            | "episode.aired"
            | "health.changed"
    )
}

pub async fn hydrate_event_record(store: &Store, record: EventRecord) -> Option<EventEnvelope> {
    let event = match record.event_type.as_str() {
        "release.grabbed" => hydrate_release_grabbed(store, &record).await?,
        "download.progressed" => hydrate_download_progressed(store, &record).await?,
        "download.completed" => hydrate_download_completed(store, &record).await?,
        "download.failed" => hydrate_download_failed(store, &record).await?,
        "library.imported" => hydrate_library_imported(store, &record).await?,
        "library.ready" => hydrate_library_ready(store, &record).await?,
        "episode.aired" => serde_json::from_value::<EpisodeAiredPayload>(record.payload)
            .ok()
            .map(DomainEvent::EpisodeAired)?,
        "health.changed" => serde_json::from_value::<HealthChangedPayload>(record.payload)
            .ok()
            .map(DomainEvent::HealthChanged)?,
        _ => return None,
    };

    Some(EventEnvelope {
        sequence: record.seq,
        event_id: format!("evt-{}", record.seq),
        timestamp: record.occurred_at,
        event,
    })
}

async fn hydrate_release_grabbed(store: &Store, record: &EventRecord) -> Option<DomainEvent> {
    if let Ok(payload) = serde_json::from_value::<ReleaseGrabbedPayload>(record.payload.clone()) {
        return Some(DomainEvent::ReleaseGrabbed(payload));
    }

    let download_id = record
        .payload
        .get("download_id")
        .and_then(Value::as_str)
        .or(record.entity_id.as_deref())?
        .to_owned();
    let dl = store
        .get_download_with_target(&download_id)
        .await
        .ok()
        .flatten();
    let title_id = record
        .payload
        .get("title_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| dl.as_ref().and_then(|d| d.title_id.clone()))
        .unwrap_or_default();
    let protocol = record
        .payload
        .get("protocol")
        .cloned()
        .and_then(|v| serde_json::from_value::<DownloadProtocol>(v).ok())
        .or_else(|| dl.as_ref().map(|d| map_protocol(d.item.protocol)))
        .unwrap_or(DownloadProtocol::RealDebrid);
    let release_title = record
        .payload
        .get("title")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| dl.as_ref().map(|d| d.item.name.clone()))
        .unwrap_or_default();

    let mut release_guid = String::new();
    let mut indexer_id = String::new();
    let mut decision = PolicyDecisionSummary {
        accepted: true,
        total_score: 0,
        matched_rules: Vec::new(),
        rejections: Vec::new(),
    };

    let prov_target = dl
        .as_ref()
        .and_then(|d| d.episode_id.clone().map(|id| MediaTarget::Episode { id }))
        .or_else(|| {
            (!title_id.is_empty()).then(|| MediaTarget::Title {
                id: title_id.clone(),
            })
        });
    if let Some(target) = prov_target
        && let Ok(prov) = store.grab_provenance(&target).await
        && let Some(matched) = prov
            .candidates
            .into_iter()
            .find(|c| c.attempts.iter().any(|a| a.download_id == download_id))
            .or(prov.winner)
    {
        release_guid = store
            .get_release(&matched.release_id)
            .await
            .ok()
            .flatten()
            .map(|r| r.guid)
            .unwrap_or(matched.release_id);
        indexer_id = matched.indexer_id;
        decision = PolicyDecisionSummary {
            accepted: matched.accepted,
            total_score: matched.score,
            matched_rules: matched
                .matched_rules
                .into_iter()
                .map(|r| RuleScore {
                    rule_name: r.rule_name,
                    score: r.score,
                })
                .collect(),
            rejections: matched.rejections,
        };
    }

    Some(DomainEvent::ReleaseGrabbed(ReleaseGrabbedPayload {
        download_id,
        title_id,
        release_guid,
        release_title,
        indexer_id,
        protocol,
        decision,
        reason: "Grabbed release".to_owned(),
    }))
}

fn parse_historical_download_state(value: &Value) -> Option<DownloadState> {
    if let Ok(state) = serde_json::from_value::<DownloadState>(value.clone()) {
        return Some(state);
    }
    let raw = value.as_str()?;
    match raw {
        "queued" | "submitting" => Some(DownloadState::Queued),
        "waiting_cache" | "resolving" => Some(DownloadState::Resolving),
        "active" | "downloading" => Some(DownloadState::Downloading),
        "completed" | "imported" => Some(DownloadState::Completed),
        "seeding" => Some(DownloadState::Seeding),
        "paused" => Some(DownloadState::Paused),
        "failed" | "cancelled" => Some(DownloadState::Failed),
        "rerouted" | "rerouted_to_bit_torrent" => Some(DownloadState::ReroutedToBitTorrent),
        _ => None,
    }
}

async fn hydrate_download_progressed(store: &Store, record: &EventRecord) -> Option<DomainEvent> {
    if let Ok(payload) = serde_json::from_value::<DownloadProgressedPayload>(record.payload.clone())
    {
        return Some(DomainEvent::DownloadProgressed(payload));
    }

    let download_id = record
        .payload
        .get("download_id")
        .and_then(Value::as_str)
        .or(record.entity_id.as_deref())?
        .to_owned();
    let dl = store
        .get_download_with_target(&download_id)
        .await
        .ok()
        .flatten();
    let title_id = record
        .payload
        .get("title_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| dl.as_ref().and_then(|d| d.title_id.clone()));
    let protocol = record
        .payload
        .get("protocol")
        .cloned()
        .and_then(|v| serde_json::from_value::<DownloadProtocol>(v).ok())
        .or_else(|| dl.as_ref().map(|d| map_protocol(d.item.protocol)))
        .unwrap_or(DownloadProtocol::RealDebrid);
    let state = record
        .payload
        .get("state")
        .and_then(parse_historical_download_state)
        .or_else(|| dl.as_ref().map(|d| map_state(d.item.state)))
        .unwrap_or(DownloadState::Downloading);
    let progress_bps = record
        .payload
        .get("progress_bps")
        .and_then(Value::as_u64)
        .map(|n| n.min(10_000) as u16)
        .unwrap_or(0);
    let downloaded_bytes = record
        .payload
        .get("downloaded_bytes")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_bytes = record
        .payload
        .get("total_bytes")
        .and_then(Value::as_u64)
        .or_else(|| dl.as_ref().map(|d| d.item.total_bytes))
        .unwrap_or(0);

    Some(DomainEvent::DownloadProgressed(DownloadProgressedPayload {
        download_id,
        title_id,
        protocol,
        state,
        progress_bps,
        downloaded_bytes,
        total_bytes,
    }))
}

async fn hydrate_download_completed(store: &Store, record: &EventRecord) -> Option<DomainEvent> {
    if let Ok(payload) = serde_json::from_value::<DownloadCompletedPayload>(record.payload.clone())
    {
        return Some(DomainEvent::DownloadCompleted(payload));
    }

    let download_id = record
        .payload
        .get("download_id")
        .and_then(Value::as_str)
        .or(record.entity_id.as_deref())?
        .to_owned();
    let dl = store
        .get_download_with_target(&download_id)
        .await
        .ok()
        .flatten();
    let protocol = record
        .payload
        .get("protocol")
        .cloned()
        .and_then(|v| serde_json::from_value::<DownloadProtocol>(v).ok())
        .or_else(|| dl.as_ref().map(|d| map_protocol(d.item.protocol)))
        .unwrap_or(DownloadProtocol::RealDebrid);
    let output_path = record
        .payload
        .get("output_path")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| dl.as_ref().and_then(|d| d.item.output_path.clone()))
        .unwrap_or_default();
    let total_bytes = record
        .payload
        .get("total_bytes")
        .and_then(Value::as_u64)
        .or_else(|| dl.as_ref().map(|d| d.item.total_bytes))
        .unwrap_or(0);
    Some(DomainEvent::DownloadCompleted(DownloadCompletedPayload {
        download_id,
        title_id: dl.and_then(|d| d.title_id),
        protocol,
        output_path,
        total_bytes,
    }))
}

async fn hydrate_download_failed(store: &Store, record: &EventRecord) -> Option<DomainEvent> {
    if let Ok(payload) = serde_json::from_value::<DownloadFailedPayload>(record.payload.clone()) {
        return Some(DomainEvent::DownloadFailed(payload));
    }

    let download_id = record
        .payload
        .get("download_id")
        .and_then(Value::as_str)
        .or(record.entity_id.as_deref())?
        .to_owned();
    let dl = store
        .get_download_with_target(&download_id)
        .await
        .ok()
        .flatten();
    let rerouted = record
        .payload
        .get("rerouted")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let protocol = record
        .payload
        .get("rerouted_from")
        .filter(|_| rerouted)
        .or_else(|| record.payload.get("protocol"))
        .cloned()
        .and_then(|v| serde_json::from_value::<DownloadProtocol>(v).ok())
        .or_else(|| dl.as_ref().map(|d| map_protocol(d.item.protocol)))
        .unwrap_or(DownloadProtocol::RealDebrid);
    let cause = if record.payload.get("cancelled").and_then(Value::as_bool) == Some(true) {
        "Cancelled by client".to_owned()
    } else if let Some(s) = record.payload.get("cause").and_then(Value::as_str) {
        s.to_owned()
    } else if let Some(cause_val) = record.payload.get("cause") {
        cause_val
            .get("detail")
            .and_then(Value::as_str)
            .or_else(|| cause_val.get("_tag").and_then(Value::as_str))
            .map(str::to_owned)
            .unwrap_or_else(|| cause_val.to_string())
    } else {
        dl.as_ref()
            .and_then(|d| d.item.error.clone())
            .unwrap_or_else(|| "Download failed".to_owned())
    };

    Some(DomainEvent::DownloadFailed(DownloadFailedPayload {
        download_id,
        title_id: dl.and_then(|d| d.title_id),
        protocol,
        cause,
        rerouted_to_bit_torrent: rerouted,
    }))
}

async fn hydrate_library_imported(store: &Store, record: &EventRecord) -> Option<DomainEvent> {
    if let Ok(payload) = serde_json::from_value::<LibraryImportedPayload>(record.payload.clone()) {
        return Some(DomainEvent::LibraryImported(payload));
    }

    let media_file_id = record
        .payload
        .get("media_file_id")
        .and_then(Value::as_str)
        .or(record.entity_id.as_deref())?
        .to_owned();
    let mf = store
        .get_media_file_record(&media_file_id)
        .await
        .ok()
        .flatten();
    let title_id = mf
        .as_ref()
        .and_then(|r| r.title_id.clone())
        .or_else(|| {
            (record.payload.get("target_table").and_then(Value::as_str) == Some("title"))
                .then(|| {
                    record
                        .payload
                        .get("target_id")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                })
                .flatten()
        })
        .unwrap_or_default();
    let path = record
        .payload
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| mf.as_ref().map(|r| r.file.path.clone()))
        .unwrap_or_default();
    let size_bytes = mf.as_ref().map(|r| r.file.size_bytes).unwrap_or(0);
    let crc32 = mf.as_ref().and_then(|r| r.file.crc32);
    let jellyfin_item_id = record
        .payload
        .get("jellyfin_item_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| mf.and_then(|r| r.file.jellyfin_item_id));

    Some(DomainEvent::LibraryImported(LibraryImportedPayload {
        media_file_id,
        title_id,
        path,
        size_bytes,
        crc32,
        jellyfin_item_id,
    }))
}

async fn hydrate_library_ready(store: &Store, record: &EventRecord) -> Option<DomainEvent> {
    if let Ok(payload) = serde_json::from_value::<LibraryReadyPayload>(record.payload.clone()) {
        return Some(DomainEvent::LibraryReady(payload));
    }

    let media_file_id = record
        .payload
        .get("media_file_id")
        .and_then(Value::as_str)
        .or(record.entity_id.as_deref())?
        .to_owned();
    let mf = store
        .get_media_file_record(&media_file_id)
        .await
        .ok()
        .flatten();
    let title_id = record
        .payload
        .get("title_id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| mf.as_ref().and_then(|r| r.title_id.clone()))
        .unwrap_or_default();
    let path = record
        .payload
        .get("path")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or_else(|| mf.as_ref().map(|r| r.file.path.clone()))
        .unwrap_or_default();
    let verified_languages = record
        .payload
        .get("languages")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    Some(DomainEvent::LibraryReady(LibraryReadyPayload {
        media_file_id,
        title_id,
        path,
        verified_languages,
    }))
}

fn map_protocol(p: rustarrr_domain::DownloadProtocol) -> DownloadProtocol {
    match p {
        rustarrr_domain::DownloadProtocol::RealDebrid => DownloadProtocol::RealDebrid,
        rustarrr_domain::DownloadProtocol::BitTorrent => DownloadProtocol::BitTorrent,
        rustarrr_domain::DownloadProtocol::QBittorrent => DownloadProtocol::QBittorrent,
    }
}

fn map_state(s: rustarrr_domain::DownloadState) -> DownloadState {
    match s {
        rustarrr_domain::DownloadState::Queued => DownloadState::Queued,
        rustarrr_domain::DownloadState::Resolving => DownloadState::Resolving,
        rustarrr_domain::DownloadState::Downloading => DownloadState::Downloading,
        rustarrr_domain::DownloadState::Completed => DownloadState::Completed,
        rustarrr_domain::DownloadState::Seeding => DownloadState::Seeding,
        rustarrr_domain::DownloadState::Paused => DownloadState::Paused,
        rustarrr_domain::DownloadState::Failed => DownloadState::Failed,
        rustarrr_domain::DownloadState::ReroutedToBitTorrent => DownloadState::ReroutedToBitTorrent,
    }
}

pub fn domain_event_to_json(event: &DomainEvent) -> Value {
    event.to_payload_json().unwrap_or_else(|_| json!({}))
}
