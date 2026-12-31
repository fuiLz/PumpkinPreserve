use crate::PanelState;
use axum::extract::ws::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc, watch};
use tracing::warn;

pub const OUTBOUND_CHANNEL_CAPACITY: usize = 128;
pub const WS_SEND_TIMEOUT: Duration = Duration::from_secs(10);
pub const WS_PING_INTERVAL: Duration = Duration::from_secs(30);
pub const CONSOLE_COMMAND_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_CONSOLE_COMMAND_BYTES: usize = 4096;

#[must_use]
fn format_log_payload(line: &str) -> String {
    json!({ "type": "log", "line": line }).to_string()
}

#[must_use]
fn format_lagged_payload(skipped: u64) -> String {
    json!({ "type": "lagged", "skipped": skipped }).to_string()
}

#[must_use]
fn format_error_payload(message: &str) -> String {
    json!({ "type": "error", "message": message }).to_string()
}

/// Parses and validates an incoming WebSocket console text frame.
///
/// Accepts either a JSON object `{"command": "..."}` or plain command text.
/// Returns `Ok(None)` for empty/whitespace-only inputs, and `Err` for malformed or oversized inputs.
pub fn parse_console_command(raw: &str) -> Result<Option<String>, &'static str> {
    if raw.len() > MAX_CONSOLE_COMMAND_BYTES.saturating_mul(2) {
        return Err("Console payload exceeds maximum allowed size");
    }
    let parsed = serde_json::from_str::<serde_json::Value>(raw);
    let candidate = match &parsed {
        Ok(serde_json::Value::Object(map)) => match map.get("command") {
            Some(serde_json::Value::String(cmd)) => cmd.as_str(),
            Some(_) => return Err("Field 'command' must be a string"),
            None => return Err("JSON console payload is missing 'command' field"),
        },
        Ok(_) | Err(_) => raw,
    };

    if candidate.len() > MAX_CONSOLE_COMMAND_BYTES {
        return Err("Console command exceeds 4096 byte limit");
    }
    if candidate.contains(['\0', '\r', '\n']) {
        return Err("Console command contains forbidden control characters");
    }
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(trimmed.to_string()))
}

/// Forwards live broadcast log lines into a bounded outbound channel without blocking slow clients.
///
/// When the broadcast receiver lags or the bounded outbound queue is full, dropped lines are
/// counted and reported via a `{ "type": "lagged", "skipped": N }` notice as soon as queue
/// capacity frees up, allowing the client to recover cleanly without disconnecting.
async fn forward_logs_with_backpressure(
    mut rx: broadcast::Receiver<String>,
    outbound: mpsc::Sender<Message>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut pending_skipped: u64 = 0;

    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            () = pumpkin_core::STOP_INTERRUPT.cancelled() => {
                break;
            }
            permit = outbound.reserve(), if pending_skipped > 0 => {
                match permit {
                    Ok(permit) => {
                        let notice = format_lagged_payload(pending_skipped);
                        pending_skipped = 0;
                        permit.send(Message::Text(notice.into()));
                    }
                    Err(_) => break,
                }
            }
            msg = rx.recv() => {
                match msg {
                    Ok(line) => {
                        if pending_skipped > 0 {
                            match outbound.try_send(Message::Text(format_lagged_payload(pending_skipped).into())) {
                                Ok(()) => pending_skipped = 0,
                                Err(mpsc::error::TrySendError::Full(_)) => {
                                    pending_skipped = pending_skipped.saturating_add(1);
                                    continue;
                                }
                                Err(mpsc::error::TrySendError::Closed(_)) => break,
                            }
                        }
                        match outbound.try_send(Message::Text(format_log_payload(&line).into())) {
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                pending_skipped = pending_skipped.saturating_add(1);
                            }
                            Err(mpsc::error::TrySendError::Closed(_)) => break,
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(skipped)) => {
                        pending_skipped = pending_skipped.saturating_add(skipped);
                        match outbound.try_send(Message::Text(format_lagged_payload(pending_skipped).into())) {
                            Ok(()) => pending_skipped = 0,
                            Err(mpsc::error::TrySendError::Full(_)) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => break,
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn run_console_writer(
    mut sender: futures::stream::SplitSink<WebSocket, Message>,
    mut outbound_rx: mpsc::Receiver<Message>,
    shutdown_tx: watch::Sender<bool>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut ping_interval = tokio::time::interval(WS_PING_INTERVAL);
    ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    ping_interval.tick().await;

    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            () = pumpkin_core::STOP_INTERRUPT.cancelled() => {
                break;
            }
            maybe_msg = outbound_rx.recv() => {
                let Some(msg) = maybe_msg else {
                    break;
                };
                if !matches!(
                    tokio::time::timeout(WS_SEND_TIMEOUT, sender.send(msg)).await,
                    Ok(Ok(()))
                ) {
                    let _ = shutdown_tx.send(true);
                    return;
                }
            }
            _ = ping_interval.tick() => {
                if !matches!(
                    tokio::time::timeout(
                        WS_SEND_TIMEOUT,
                        sender.send(Message::Ping(Vec::new().into())),
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    let _ = shutdown_tx.send(true);
                    return;
                }
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), sender.send(Message::Close(None))).await;
}

pub async fn handle_console_socket(socket: WebSocket, state: Arc<PanelState>) {
    let (mut sender, mut receiver) = socket.split();

    // Subscribe before taking the snapshot so no log lines emitted in between are lost.
    // Neither call holds a lock across any `.await` point.
    let rx = state.logs.subscribe();
    let history = state.logs.snapshot();
    let init_payload = json!({
        "type": "history",
        "lines": history,
    });
    if !matches!(
        tokio::time::timeout(
            WS_SEND_TIMEOUT,
            sender.send(Message::Text(init_payload.to_string().into())),
        )
        .await,
        Ok(Ok(()))
    ) {
        return;
    }

    let (outbound_tx, outbound_rx) = mpsc::channel::<Message>(OUTBOUND_CHANNEL_CAPACITY);
    let (shutdown_tx, mut reader_shutdown_rx) = watch::channel(false);
    let writer_task = tokio::spawn(run_console_writer(
        sender,
        outbound_rx,
        shutdown_tx.clone(),
        shutdown_tx.subscribe(),
    ));
    let forward_task = tokio::spawn(forward_logs_with_backpressure(
        rx,
        outbound_tx.clone(),
        shutdown_tx.subscribe(),
    ));

    loop {
        tokio::select! {
            biased;
            changed = reader_shutdown_rx.changed() => {
                if changed.is_err() || *reader_shutdown_rx.borrow() {
                    break;
                }
            }
            () = pumpkin_core::STOP_INTERRUPT.cancelled() => {
                break;
            }
            next = receiver.next() => {
                match next {
                    Some(Ok(Message::Text(text))) => {
                        match parse_console_command(text.as_str()) {
                            Ok(Some(cmd)) => {
                                let server = Arc::clone(&state.server);
                                if tokio::time::timeout(
                                    CONSOLE_COMMAND_TIMEOUT,
                                    pumpkin_core::execute_console_command(&server, cmd),
                                )
                                .await
                                .is_err()
                                {
                                    warn!("Console command timed out after {}s", CONSOLE_COMMAND_TIMEOUT.as_secs());
                                    let _ = outbound_tx.try_send(Message::Text(
                                        format_error_payload("Console command timed out").into(),
                                    ));
                                }
                            }
                            Ok(None) => {}
                            Err(err_msg) => {
                                let _ = outbound_tx.try_send(Message::Text(
                                    format_error_payload(err_msg).into(),
                                ));
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        let _ = outbound_tx.try_send(Message::Pong(payload));
                    }
                    Some(Ok(Message::Pong(_) | Message::Binary(_))) => {}
                    Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                }
            }
        }
    }

    let _ = shutdown_tx.send(true);
    drop(outbound_tx);

    if tokio::time::timeout(Duration::from_secs(2), forward_task)
        .await
        .is_err()
    {
        warn!("Timed out waiting for console log forwarder task to exit");
    }
    if tokio::time::timeout(Duration::from_secs(2), writer_task)
        .await
        .is_err()
    {
        warn!("Timed out waiting for console socket writer task to exit");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::logs::LogBuffer;

    #[test]
    fn subscribe_before_snapshot_captures_interleaved_logs() {
        let logs = LogBuffer::new(64);
        logs.push_line("before");

        let mut rx = logs.subscribe();
        let snap = logs.snapshot();
        logs.push_line("during");

        assert_eq!(snap, vec!["before".to_string()]);
        assert_eq!(rx.try_recv().unwrap(), "during");
    }

    #[test]
    fn parse_console_command_handles_valid_and_malformed_inputs() {
        assert_eq!(
            parse_console_command(r#"{"command": "  say hi  "}"#),
            Ok(Some("say hi".to_string()))
        );
        assert_eq!(
            parse_console_command("list"),
            Ok(Some("list".to_string()))
        );
        assert_eq!(parse_console_command("   "), Ok(None));
        assert_eq!(parse_console_command(r#"{"command": "   "}"#), Ok(None));

        assert!(parse_console_command(r#"{"command": 123}"#).is_err());
        assert!(parse_console_command(r#"{"other": "list"}"#).is_err());
        assert!(parse_console_command("say hi\nstop").is_err());
        assert!(parse_console_command("say hi\0").is_err());
        let huge = "a".repeat(MAX_CONSOLE_COMMAND_BYTES + 1);
        assert!(parse_console_command(&huge).is_err());
    }

    #[tokio::test]
    async fn forwarder_recovers_from_broadcast_lag_and_slow_client_backpressure() {
        let (btx, brx) = broadcast::channel::<String>(4);
        let (mtx, mut mrx) = mpsc::channel::<Message>(2);
        let (shutdown_tx, shutdown_rx) = watch::channel(false);

        // Overflow broadcast channel before forwarder starts polling so RecvError::Lagged fires.
        for i in 0..10 {
            let _ = btx.send(format!("burst-{i}"));
        }

        let handle = tokio::spawn(forward_logs_with_backpressure(brx, mtx, shutdown_rx));

        // Receive lagged notice and remaining lines.
        let mut saw_lagged = false;
        let mut received_lines = Vec::new();
        for _ in 0..6 {
            let Ok(Some(Message::Text(txt))) =
                tokio::time::timeout(Duration::from_secs(2), mrx.recv()).await
            else {
                break;
            };
            let v: serde_json::Value = serde_json::from_str(txt.as_str()).unwrap();
            if v["type"] == "lagged" {
                assert!(v["skipped"].as_u64().unwrap_or(0) > 0);
                saw_lagged = true;
            } else if v["type"] == "log" {
                received_lines.push(v["line"].as_str().unwrap().to_string());
            }
        }
        assert!(saw_lagged, "expected lagged notice after broadcast overflow");
        assert!(
            !received_lines.is_empty(),
            "expected remaining buffered lines after lagged notice"
        );

        // Now send a fresh line and verify clean recovery.
        let _ = btx.send("after-recovery".to_string());
        let next = tokio::time::timeout(Duration::from_secs(2), mrx.recv())
            .await
            .unwrap()
            .unwrap();
        if let Message::Text(txt) = next {
            let v: serde_json::Value = serde_json::from_str(txt.as_str()).unwrap();
            assert_eq!(v["type"], "log");
            assert_eq!(v["line"], "after-recovery");
        } else {
            panic!("expected text frame");
        }

        // Now simulate a slow client: fill bounded mpsc (cap=2) without reading, send 4 lines.
        for i in 0..4 {
            let _ = btx.send(format!("slow-{i}"));
            tokio::task::yield_now().await;
        }
        tokio::time::sleep(Duration::from_millis(30)).await;

        let mut saw_backpressure_notice = false;
        for _ in 0..6 {
            let Ok(Some(Message::Text(txt))) =
                tokio::time::timeout(Duration::from_millis(200), mrx.recv()).await
            else {
                break;
            };
            let v: serde_json::Value = serde_json::from_str(txt.as_str()).unwrap();
            if v["type"] == "lagged" {
                saw_backpressure_notice = true;
                break;
            }
        }
        assert!(
            saw_backpressure_notice,
            "expected lagged notice after bounded outbound queue filled"
        );

        let _ = shutdown_tx.send(true);
        tokio::time::timeout(Duration::from_secs(2), handle)
            .await
            .unwrap()
            .unwrap();
    }
}
