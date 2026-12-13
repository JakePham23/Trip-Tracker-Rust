use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use axum::response::sse::Event;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::postgres::PgListener;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

use crate::state::AppState;

pub const PG_REALTIME_CHANNEL: &str = "tt_realtime";
pub const MAX_PG_NOTIFY_BYTES: usize = 7500;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RealtimeEnvelope {
    pub channel: String,
    pub event: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trip_id: Option<String>,
    pub data: Value,
    pub at: String,
}

impl RealtimeEnvelope {
    pub fn new(channel: impl Into<String>, event: impl Into<String>, data: Value) -> Self {
        Self {
            channel: channel.into(),
            event: event.into(),
            id: None,
            trip_id: None,
            data,
            at: Utc::now().to_rfc3339(),
        }
    }

    pub fn with_id(mut self, id: i64) -> Self {
        self.id = Some(id);
        self
    }

    pub fn with_trip_id(mut self, trip_id: impl Into<String>) -> Self {
        self.trip_id = Some(trip_id.into());
        self
    }
}

/// Publishes an envelope onto the in-process broadcast channel.
pub fn publish(state: &AppState, envelope: RealtimeEnvelope) {
    if let Ok(raw) = serde_json::to_string(&envelope) {
        let _ = state.realtime_tx.send(raw);
    }
}

/// Trims oversized `data.body` fields so serialized envelopes stay within Postgres NOTIFY's 8000B limit.
pub fn encode_pg_notify_payload(mut envelope: RealtimeEnvelope) -> Result<String, serde_json::Error> {
    let raw = serde_json::to_string(&envelope)?;
    if raw.len() <= MAX_PG_NOTIFY_BYTES {
        return Ok(raw);
    }

    if let Some(obj) = envelope.data.as_object_mut() {
        if let Some(body) = obj.get("body").and_then(Value::as_str) {
            let trimmed: String = body.chars().take(240).collect();
            obj.insert("body".to_string(), Value::String(format!("{trimmed}...")));
        }
        obj.insert("truncated".to_string(), Value::Bool(true));
    }

    let trimmed_raw = serde_json::to_string(&envelope)?;
    if trimmed_raw.len() <= MAX_PG_NOTIFY_BYTES {
        return Ok(trimmed_raw);
    }

    let notif_id = envelope
        .data
        .get("id")
        .cloned()
        .unwrap_or(Value::Null);
    envelope.data = json!({
        "id": notif_id,
        "truncated": true,
    });
    serde_json::to_string(&envelope)
}

/// Publishes an envelope from `worker` to `serve-web` via Postgres `pg_notify`.
pub async fn publish_cross_process(state: &AppState, envelope: RealtimeEnvelope) {
    let Ok(payload) = encode_pg_notify_payload(envelope) else {
        return;
    };
    if let Err(err) = sqlx::query("SELECT pg_notify($1, $2)")
        .bind(PG_REALTIME_CHANNEL)
        .bind(&payload)
        .execute(state.pool())
        .await
    {
        tracing::warn!(error = %err, "pg_notify failed on tt_realtime");
    }
}

/// Maps a `BroadcastStream` item into an Axum SSE `Event`, filtering by `target_channel`
/// and emitting an explicit `resync` event on `BroadcastStreamRecvError::Lagged`.
pub fn sse_event_from_broadcast(
    msg: Result<String, BroadcastStreamRecvError>,
    target_channel: &str,
) -> Option<Result<Event, Infallible>> {
    match msg {
        Ok(raw) => {
            let env: RealtimeEnvelope = serde_json::from_str(&raw).ok()?;
            if env.channel == "system:resync" {
                return Some(Ok(Event::default()
                    .event("resync")
                    .data(env.data.to_string())));
            }
            if env.channel != target_channel {
                return None;
            }
            let mut ev = Event::default().event(env.event).data(env.data.to_string());
            if let Some(id_num) = env.id {
                ev = ev.id(id_num.to_string());
            }
            Some(Ok(ev))
        }
        Err(BroadcastStreamRecvError::Lagged(skipped)) => Some(Ok(Event::default()
            .event("resync")
            .data(json!({ "skipped": skipped }).to_string()))),
    }
}

/// Spawns a supervised Postgres `LISTEN tt_realtime` loop inside `serve-web`
/// that forwards cross-process worker events into `state.realtime_tx`.
pub fn spawn_pg_listener(state: Arc<AppState>) {
    tokio::spawn(async move {
        let mut backoff_secs = 1_u64;
        let mut has_connected_once = false;

        loop {
            match PgListener::connect_with(state.pool()).await {
                Ok(mut listener) => {
                    if let Err(err) = listener.listen(PG_REALTIME_CHANNEL).await {
                        tracing::warn!(
                            error = %err,
                            backoff_secs,
                            "PgListener failed to LISTEN tt_realtime"
                        );
                    } else {
                        tracing::info!("PgListener listening on {}", PG_REALTIME_CHANNEL);
                        if has_connected_once {
                            publish(
                                &state,
                                RealtimeEnvelope::new(
                                    "system:resync",
                                    "resync",
                                    json!({ "reason": "pg_listener_reconnected" }),
                                ),
                            );
                        }
                        has_connected_once = true;
                        backoff_secs = 1;

                        loop {
                            match listener.recv().await {
                                Ok(notification) => {
                                    let payload = notification.payload();
                                    if serde_json::from_str::<RealtimeEnvelope>(payload).is_ok() {
                                        let _ = state.realtime_tx.send(payload.to_string());
                                    }
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        error = %err,
                                        "PgListener recv error, reconnecting"
                                    );
                                    break;
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        backoff_secs,
                        "PgListener connect failed, retrying"
                    );
                }
            }

            tokio::time::sleep(Duration::from_secs(backoff_secs)).await;
            backoff_secs = (backoff_secs * 2).min(30);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encode_pg_notify_payload_guards_7500_bytes() {
        let huge_body = "a".repeat(12_000);
        let env = RealtimeEnvelope::new(
            "user:u1",
            "notification",
            json!({
                "id": "n1",
                "title": "Big notification",
                "body": huge_body,
            }),
        );
        let encoded = encode_pg_notify_payload(env).expect("encode");
        assert!(encoded.len() <= MAX_PG_NOTIFY_BYTES);
        let parsed: RealtimeEnvelope = serde_json::from_str(&encoded).expect("parse");
        assert_eq!(parsed.data["truncated"], Value::Bool(true));
    }

    #[test]
    fn sse_event_from_broadcast_handles_lagged_resync() {
        let ev = sse_event_from_broadcast(
            Err(BroadcastStreamRecvError::Lagged(7)),
            "trip:t1",
        );
        assert!(ev.is_some());
    }

    #[test]
    fn sse_event_from_broadcast_filters_channels() {
        let env = RealtimeEnvelope::new("trip:t1", "activity", json!({ "seq": 1 })).with_id(1);
        let raw = serde_json::to_string(&env).unwrap();
        assert!(sse_event_from_broadcast(Ok(raw.clone()), "trip:t1").is_some());
        assert!(sse_event_from_broadcast(Ok(raw), "trip:t2").is_none());
    }
}
