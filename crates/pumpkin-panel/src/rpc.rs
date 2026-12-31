use pumpkin_core::net::management::handlers::dispatch;
use pumpkin_core::net::management::rpc::{JSON_RPC_VERSION, RpcError, RpcRequest, RpcResponse};
use pumpkin_core::server::Server;
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;
use std::time::Duration;

pub const MAX_RPC_METHOD_LEN: usize = 128;
pub const MAX_RPC_PARAMS_DEPTH: usize = 32;
pub const MAX_RPC_PARAMS_NODES: usize = 4_096;
pub const RPC_DISPATCH_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Deserialize)]
pub struct PanelRpcCall {
    pub method: String,
    #[serde(default)]
    pub params: Option<Value>,
}

fn rpc_error_value(error: RpcError) -> Value {
    let resp = RpcResponse::error(Value::Number(1.into()), error);
    serde_json::to_value(resp).unwrap_or_else(|e| {
        json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": 1,
            "error": {
                "code": -32603,
                "message": "Internal error",
                "data": format!("Failed to serialize RPC error response: {e}")
            }
        })
    })
}

fn validate_params_tree(root: &Value) -> Result<(), String> {
    let mut stack: Vec<(&Value, usize)> = vec![(root, 1)];
    let mut visited: usize = 0;

    while let Some((node, depth)) = stack.pop() {
        if depth > MAX_RPC_PARAMS_DEPTH {
            return Err(format!(
                "RPC params nesting depth exceeds limit ({MAX_RPC_PARAMS_DEPTH})"
            ));
        }
        visited = visited.saturating_add(1);
        if visited > MAX_RPC_PARAMS_NODES {
            return Err(format!(
                "RPC params complexity exceeds limit ({MAX_RPC_PARAMS_NODES} nodes)"
            ));
        }
        match node {
            Value::Array(items) => {
                for item in items {
                    stack.push((item, depth + 1));
                }
            }
            Value::Object(map) => {
                for value in map.values() {
                    stack.push((value, depth + 1));
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
        }
    }
    Ok(())
}

/// Validates a `PanelRpcCall` and converts it into a well-formed JSON-RPC 2.0 `RpcRequest`.
///
/// Rejects empty, oversized, or control-character method names as well as non-structured or
/// excessively nested `params` values with clean JSON-RPC 2.0 error objects.
pub fn validate_rpc_call(call: &PanelRpcCall) -> Result<RpcRequest, Value> {
    if call.method.chars().any(char::is_control) {
        return Err(rpc_error_value(RpcError::invalid_request(Some(
            "RPC method cannot contain control characters".to_string(),
        ))));
    }
    let trimmed = call.method.trim();
    if trimmed.is_empty() {
        return Err(rpc_error_value(RpcError::invalid_request(Some(
            "RPC method cannot be empty".to_string(),
        ))));
    }
    if trimmed.len() > MAX_RPC_METHOD_LEN {
        return Err(rpc_error_value(RpcError::invalid_request(Some(format!(
            "RPC method exceeds maximum length ({MAX_RPC_METHOD_LEN} bytes)"
        )))));
    }
    if !trimmed.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(rpc_error_value(RpcError::invalid_request(Some(
            "RPC method must contain only printable ASCII characters without whitespace"
                .to_string(),
        ))));
    }

    let normalized_params = match &call.params {
        None | Some(Value::Null) => None,
        Some(v @ (Value::Array(_) | Value::Object(_))) => {
            if let Err(reason) = validate_params_tree(v) {
                return Err(rpc_error_value(RpcError::invalid_params(Some(reason))));
            }
            Some(v.clone())
        }
        Some(_) => {
            return Err(rpc_error_value(RpcError::invalid_params(Some(
                "RPC params must be an array, object, or null".to_string(),
            ))));
        }
    };

    Ok(RpcRequest {
        jsonrpc: Some(JSON_RPC_VERSION.to_string()),
        method: Some(trimmed.to_string()),
        params: normalized_params,
        id: Some(Value::Number(1.into())),
    })
}

/// Invokes Pumpkin's built-in MSMP JSON-RPC handlers in-process without opening an external
/// management socket.
pub async fn call_msmp(server: &Arc<Server>, call: PanelRpcCall) -> Value {
    let req = match validate_rpc_call(&call) {
        Ok(req) => req,
        Err(err_value) => return err_value,
    };

    match tokio::time::timeout(RPC_DISPATCH_TIMEOUT, dispatch(req, server)).await {
        Ok(Some(resp)) => serde_json::to_value(resp).unwrap_or_else(|e| {
            rpc_error_value(RpcError::internal_error(Some(format!(
                "Failed to serialize RPC response: {e}"
            ))))
        }),
        Ok(None) => json!({
            "jsonrpc": JSON_RPC_VERSION,
            "id": 1,
            "result": null
        }),
        Err(_) => rpc_error_value(RpcError::internal_error(Some(format!(
            "RPC call timed out after {}s",
            RPC_DISPATCH_TIMEOUT.as_secs()
        )))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_rpc_call_accepts_well_formed_requests() {
        let no_params = PanelRpcCall {
            method: "minecraft:players".to_string(),
            params: None,
        };
        let req = validate_rpc_call(&no_params).unwrap();
        assert_eq!(req.method.as_deref(), Some("minecraft:players"));
        assert!(req.params.is_none());

        let with_obj = PanelRpcCall {
            method: "  minecraft:server/status  ".to_string(),
            params: Some(json!({ "verbose": true })),
        };
        let req = validate_rpc_call(&with_obj).unwrap();
        assert_eq!(req.method.as_deref(), Some("minecraft:server/status"));
        assert!(req.params.is_some());

        let with_null = PanelRpcCall {
            method: "rpc.discover".to_string(),
            params: Some(Value::Null),
        };
        let req = validate_rpc_call(&with_null).unwrap();
        assert!(req.params.is_none());
    }

    #[test]
    fn validate_rpc_call_rejects_malformed_methods_with_structured_error() {
        let cases = [
            "",
            "   ",
            "minecraft:players\n",
            "minecraft:players\0",
            "minecraft: bad method",
            "minecraft:中文",
        ];
        for bad in cases {
            let call = PanelRpcCall {
                method: bad.to_string(),
                params: None,
            };
            let err = validate_rpc_call(&call).unwrap_err();
            assert_eq!(err["jsonrpc"], "2.0");
            assert_eq!(err["error"]["code"], -32600);
        }

        let too_long = PanelRpcCall {
            method: "a".repeat(MAX_RPC_METHOD_LEN + 1),
            params: None,
        };
        let err = validate_rpc_call(&too_long).unwrap_err();
        assert_eq!(err["error"]["code"], -32600);
    }

    #[test]
    fn validate_rpc_call_rejects_primitive_and_deeply_nested_params() {
        for bad_params in [json!(42), json!("raw-string"), json!(true)] {
            let call = PanelRpcCall {
                method: "minecraft:players".to_string(),
                params: Some(bad_params),
            };
            let err = validate_rpc_call(&call).unwrap_err();
            assert_eq!(err["error"]["code"], -32602);
        }

        // Build nesting deeper than MAX_RPC_PARAMS_DEPTH.
        let mut nested = json!([]);
        for _ in 0..=MAX_RPC_PARAMS_DEPTH {
            nested = json!([nested]);
        }
        let deep_call = PanelRpcCall {
            method: "minecraft:players".to_string(),
            params: Some(nested),
        };
        let err = validate_rpc_call(&deep_call).unwrap_err();
        assert_eq!(err["error"]["code"], -32602);

        // Build oversized node fanout exceeding MAX_RPC_PARAMS_NODES.
        let wide = Value::Array(vec![Value::Null; MAX_RPC_PARAMS_NODES + 5]);
        let wide_call = PanelRpcCall {
            method: "minecraft:players".to_string(),
            params: Some(wide),
        };
        let err = validate_rpc_call(&wide_call).unwrap_err();
        assert_eq!(err["error"]["code"], -32602);
    }
}
