use crate::PanelState;
use axum::extract::ws::{Message, WebSocket};
use futures::{SinkExt, StreamExt};
use serde_json::json;
use std::sync::Arc;

pub async fn handle_console_socket(socket: WebSocket, state: Arc<PanelState>) {
    let (mut sender, mut receiver) = socket.split();

    // Subscribe before taking the snapshot so no log lines emitted in between are lost.
    let mut rx = state.logs.subscribe();
    let history = state.logs.snapshot();
    let init_payload = json!({
        "type": "history",
        "lines": history,
    });
    if sender
        .send(Message::Text(init_payload.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let send_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                msg = rx.recv() => {
                    match msg {
                        Ok(line) => {
                            let payload = json!({ "type": "log", "line": line });
                            if sender.send(Message::Text(payload.to_string().into())).await.is_err() {
                                break;
                            }
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                    }
                }
                () = pumpkin_core::STOP_INTERRUPT.cancelled() => {
                    break;
                }
            }
        }
    });

    loop {
        tokio::select! {
            next = receiver.next() => {
                match next {
                    Some(Ok(Message::Text(text))) => {
                        let cmd = serde_json::from_str::<serde_json::Value>(&text)
                            .ok()
                            .and_then(|v| {
                                v.get("command")
                                    .and_then(|c| c.as_str())
                                    .map(str::to_string)
                            })
                            .unwrap_or_else(|| text.to_string());
                        let trimmed = cmd.trim();
                        if !trimmed.is_empty() {
                            let server = Arc::clone(&state.server);
                            pumpkin_core::execute_console_command(&server, trimmed.to_string()).await;
                        }
                    }
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(_)) => {}
                }
            }
            () = pumpkin_core::STOP_INTERRUPT.cancelled() => {
                break;
            }
        }
    }

    send_task.abort();
}

#[cfg(test)]
mod tests {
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
}
