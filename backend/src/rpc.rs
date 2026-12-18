//! Minimal bitcoind JSON-RPC client.

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

#[derive(Debug)]
pub enum RpcError {
    Transport(String),
    Rpc { code: i64, message: String },
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RpcError::Transport(e) => write!(f, "transport: {e}"),
            RpcError::Rpc { code, message } => write!(f, "rpc error {code}: {message}"),
        }
    }
}

#[derive(Clone)]
pub struct Rpc {
    client: reqwest::Client,
    url: String,
    user: String,
    pass: String,
    wallet: String,
}

impl Rpc {
    pub fn new(url: String, user: String, pass: String, wallet: String) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .expect("reqwest client"),
            url: url.trim_end_matches('/').to_string(),
            user,
            pass,
            wallet,
        }
    }

    pub fn wallet_name(&self) -> &str {
        &self.wallet
    }

    /// Node-level call (no wallet).
    pub async fn call<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, RpcError> {
        self.post(&self.url, method, params).await
    }

    /// Call against the faucet wallet.
    pub async fn wallet<T: DeserializeOwned>(
        &self,
        method: &str,
        params: Value,
    ) -> Result<T, RpcError> {
        let url = format!("{}/wallet/{}", self.url, self.wallet);
        self.post(&url, method, params).await
    }

    async fn post<T: DeserializeOwned>(
        &self,
        url: &str,
        method: &str,
        params: Value,
    ) -> Result<T, RpcError> {
        let body = json!({ "jsonrpc": "1.0", "id": "regtest", "method": method, "params": params });
        let resp = self
            .client
            .post(url)
            .basic_auth(&self.user, Some(&self.pass))
            .json(&body)
            .send()
            .await
            .map_err(|e| RpcError::Transport(e.to_string()))?;
        let status = resp.status();
        let text = resp
            .text()
            .await
            .map_err(|e| RpcError::Transport(e.to_string()))?;
        // bitcoind answers RPC errors with HTTP 500/404 and a JSON body.
        let v: Value = serde_json::from_str(&text).map_err(|_| {
            RpcError::Transport(format!(
                "HTTP {status}: {}",
                text.chars().take(200).collect::<String>()
            ))
        })?;
        if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
            return Err(RpcError::Rpc {
                code: err.get("code").and_then(Value::as_i64).unwrap_or(0),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            });
        }
        serde_json::from_value(v.get("result").cloned().unwrap_or(Value::Null))
            .map_err(|e| RpcError::Transport(format!("decode {method}: {e}")))
    }
}

/// BTC float (as returned by bitcoind) to satoshis.
pub fn sats(v: &Value) -> Option<i64> {
    v.as_f64().map(|b| (b * 1e8).round() as i64)
}

/// Satoshis to a BTC amount string bitcoind accepts without float rounding issues.
pub fn btc_str(sat: u64) -> String {
    format!("{}.{:08}", sat / 100_000_000, sat % 100_000_000)
}
