use pumpkin_core::net::management::handlers::dispatch;
use pumpkin_core::net::management::rpc::RpcRequest;
use pumpkin_core::server::Server;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

#[derive(Deserialize)]
pub struct PanelRpcCall {
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

/// Invokes Pumpkin's built-in MSMP JSON-RPC handlers in-process without opening an external
/// management socket.
pub async fn call_msmp(server: &Arc<Server>, call: PanelRpcCall) -> Value {
    let req = RpcRequest {
        jsonrpc: Some("2.0".to_string()),
        method: Some(call.method),
        params: call.params,
        id: Some(Value::Number(1.into())),
    };
    dispatch(req, server).await.map_or_else(
        || json!({ "result": null }),
        |resp| {
            serde_json::to_value(resp).unwrap_or_else(|e| {
                json!({
                    "error": { "code": -32603, "message": format!("Failed to serialize RPC response: {e}") }
                })
            })
        },
    )
}
