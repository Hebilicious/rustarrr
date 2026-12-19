use std::collections::{BTreeMap, VecDeque};

use futures::StreamExt;
use surrealdb::engine::any::Any;
use surrealdb::method::QueryStream;
use surrealdb::types::Action;
use surrealdb::{Notification, Surreal};

use crate::codec::EventLogRow;
use crate::error::StoreResult;
use crate::types::EventRecord;

enum SubscriptionPhase {
    Replaying {
        replay: VecDeque<EventRecord>,
        live: QueryStream<Notification<EventLogRow>>,
    },
    Live {
        pending: BTreeMap<u64, EventRecord>,
        live: QueryStream<Notification<EventLogRow>>,
    },
    Closed,
}

pub struct EventSubscription {
    db: Surreal<Any>,
    last_seq: u64,
    phase: SubscriptionPhase,
}

impl EventSubscription {
    pub(crate) async fn open(db: Surreal<Any>, after_seq: u64) -> StoreResult<Self> {
        let mut live_response = db.query("LIVE SELECT * FROM event_log").await?.check()?;
        let live = live_response.stream::<Notification<EventLogRow>>(0)?;
        let replay = query_events_range(&db, after_seq, None).await?;
        Ok(Self {
            db,
            last_seq: after_seq,
            phase: SubscriptionPhase::Replaying {
                replay: VecDeque::from(replay),
                live,
            },
        })
    }

    pub fn last_seq(&self) -> u64 {
        self.last_seq
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.phase, SubscriptionPhase::Closed)
    }

    pub fn close(&mut self) {
        self.phase = SubscriptionPhase::Closed;
    }

    pub async fn next_event(&mut self) -> StoreResult<Option<EventRecord>> {
        loop {
            match &mut self.phase {
                SubscriptionPhase::Closed => return Ok(None),
                SubscriptionPhase::Replaying { replay, .. } => {
                    while let Some(event) = replay.pop_front() {
                        if event.seq > self.last_seq {
                            self.last_seq = event.seq;
                            return Ok(Some(event));
                        }
                    }
                    let old = std::mem::replace(&mut self.phase, SubscriptionPhase::Closed);
                    if let SubscriptionPhase::Replaying { live, .. } = old {
                        self.phase = SubscriptionPhase::Live {
                            pending: BTreeMap::new(),
                            live,
                        };
                    }
                }
                SubscriptionPhase::Live { pending, live } => {
                    while let Some((&seq, _)) = pending.first_key_value() {
                        if seq <= self.last_seq {
                            pending.pop_first();
                            continue;
                        }
                        if seq > self.last_seq + 1 {
                            let missed =
                                query_events_range(&self.db, self.last_seq, Some(seq)).await?;
                            for event in missed {
                                if event.seq > self.last_seq {
                                    pending.entry(event.seq).or_insert(event);
                                }
                            }
                        }
                        if pending
                            .first_key_value()
                            .is_some_and(|(&next_seq, _)| next_seq == self.last_seq + 1)
                        {
                            let (next_seq, event) = pending.pop_first().unwrap();
                            self.last_seq = next_seq;
                            return Ok(Some(event));
                        }
                        break;
                    }

                    match live.next().await {
                        None => {
                            self.phase = SubscriptionPhase::Closed;
                            return Ok(None);
                        }
                        Some(Err(err)) => {
                            self.phase = SubscriptionPhase::Closed;
                            return Err(err.into());
                        }
                        Some(Ok(notification)) => {
                            if !matches!(notification.action, Action::Create) {
                                continue;
                            }
                            let event = notification.data.into_record()?;
                            if event.seq <= self.last_seq {
                                continue;
                            }
                            pending.insert(event.seq, event);
                        }
                    }
                }
            }
        }
    }
}

pub(crate) async fn query_events_range(
    db: &Surreal<Any>,
    after_seq: u64,
    before_seq: Option<u64>,
) -> StoreResult<Vec<EventRecord>> {
    let after = i64::try_from(after_seq).unwrap_or(i64::MAX);
    let mut response = match before_seq {
        Some(ceil) => {
            let ceil = i64::try_from(ceil).unwrap_or(i64::MAX);
            db.query(
                "SELECT seq, event_type, entity_id, payload, occurred_at \
                 FROM event_log \
                 WHERE seq > $after AND seq < $ceil \
                 ORDER BY seq ASC",
            )
            .bind(("after", after))
            .bind(("ceil", ceil))
            .await?
            .check()?
        }
        None => db
            .query(
                "SELECT seq, event_type, entity_id, payload, occurred_at \
                 FROM event_log \
                 WHERE seq > $after \
                 ORDER BY seq ASC",
            )
            .bind(("after", after))
            .await?
            .check()?,
    };
    let rows: Vec<EventLogRow> = response.take(0)?;
    rows.into_iter().map(EventLogRow::into_record).collect()
}
