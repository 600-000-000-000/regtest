use std::sync::Arc;

use axum::Json;
use axum::extract::{ConnectInfo, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{ApiError, AppResult};
use crate::explorer::validate_address;
use crate::rpc::btc_str;
use crate::{AppState, client_ip};

#[derive(Deserialize)]
pub struct FaucetReq {
    address: String,
}

pub fn cooldown_error(wait: i64) -> ApiError {
    if wait < 0 {
        ApiError::new(429, "Faucet is busy, try again later")
    } else {
        ApiError::new(
            429,
            format!(
                "Slow down, you can claim again in {}m {}s",
                wait / 60,
                wait % 60
            ),
        )
    }
}

pub async fn claim(
    State(st): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    Json(req): Json<FaucetReq>,
) -> AppResult<Json<Value>> {
    let address = req.address.trim();
    validate_address(&st.rpc, address).await?;
    let ip = client_ip(&headers, peer);
    let amount = st.cfg.faucet_sat;
    let claim_id = st
        .db
        .faucet_reserve(
            "onchain",
            &ip,
            address,
            amount,
            st.cfg.faucet_cooldown,
            st.cfg.faucet_hourly_limit,
        )?
        .map_err(cooldown_error)?;
    match st
        .rpc
        .wallet::<String>("sendtoaddress", json!([address, btc_str(amount)]))
        .await
    {
        Ok(txid) => {
            st.db.faucet_confirm(claim_id, &txid)?;
            tracing::info!("faucet: {amount} sat -> {address} ({txid})");
            Ok(Json(json!({ "txid": txid, "amount_sat": amount })))
        }
        Err(e) => {
            st.db.faucet_cancel(claim_id)?;
            Err(e.into())
        }
    }
}
