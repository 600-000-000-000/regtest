//! Block explorer endpoints backed by bitcoind RPC (bitcoind needs `txindex=1`).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use futures::future::try_join_all;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::AppState;
use crate::error::{ApiError, AppResult};
use crate::rpc::{Rpc, RpcError, sats};

fn is_hex64(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub async fn info(State(st): State<Arc<AppState>>) -> AppResult<Json<Value>> {
    let (chain, mempool, balances) = tokio::join!(
        st.rpc.call::<Value>("getblockchaininfo", json!([])),
        st.rpc.call::<Value>("getmempoolinfo", json!([])),
        st.rpc.wallet::<Value>("getbalances", json!([])),
    );
    let chain = chain?;
    let mempool = mempool?;
    let tip_hash = chain["bestblockhash"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let tip: Value = st.rpc.call("getblockheader", json!([tip_hash])).await?;
    let faucet = balances
        .ok()
        .map(|b| {
            json!({
                "trusted": sats(&b["mine"]["trusted"]),
                "pending": sats(&b["mine"]["untrusted_pending"]),
                "immature": sats(&b["mine"]["immature"]),
            })
        })
        .unwrap_or(Value::Null);
    Ok(Json(json!({
        "chain": chain["chain"],
        "height": chain["blocks"],
        "tip_hash": tip_hash,
        "tip_time": tip["time"],
        "mempool_txs": mempool["size"],
        "mempool_vbytes": mempool["bytes"],
        "mempool_fees": sats(&mempool["total_fee"]),
        "faucet": faucet,
    })))
}

async fn block_summary(rpc: &Rpc, height: u64) -> Result<Value, RpcError> {
    let hash: String = rpc.call("getblockhash", json!([height])).await?;
    let b: Value = rpc.call("getblock", json!([hash, 1])).await?;
    Ok(json!({
        "height": b["height"],
        "hash": b["hash"],
        "time": b["time"],
        "tx_count": b["nTx"],
        "size": b["size"],
        "weight": b["weight"],
    }))
}

#[derive(Deserialize)]
pub struct BlocksQuery {
    start: Option<u64>,
    limit: Option<u64>,
}

/// Blocks in descending height order, starting at `start` (default: tip).
pub async fn blocks(
    State(st): State<Arc<AppState>>,
    Query(q): Query<BlocksQuery>,
) -> AppResult<Json<Value>> {
    let tip: u64 = st.rpc.call("getblockcount", json!([])).await?;
    let start = q.start.unwrap_or(tip).min(tip);
    let limit = q.limit.unwrap_or(15).clamp(1, 50);
    let heights: Vec<u64> = (start.saturating_sub(limit - 1)..=start).rev().collect();
    let list = try_join_all(heights.iter().map(|h| block_summary(&st.rpc, *h))).await?;
    Ok(Json(json!({ "tip": tip, "blocks": list })))
}

fn tx_brief(tx: &Value) -> Value {
    let coinbase = tx["vin"][0].get("coinbase").is_some();
    let value_out: i64 = tx["vout"]
        .as_array()
        .map(|v| v.iter().filter_map(|o| sats(&o["value"])).sum())
        .unwrap_or(0);
    json!({
        "txid": tx["txid"],
        "vsize": tx["vsize"],
        "fee": sats(&tx["fee"]),
        "value_out": value_out,
        "coinbase": coinbase,
        "inputs": tx["vin"].as_array().map(Vec::len),
        "outputs": tx["vout"].as_array().map(Vec::len),
    })
}

pub async fn block(
    State(st): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> AppResult<Json<Value>> {
    let hash = if is_hex64(&id) {
        id
    } else {
        let h: u64 = id
            .parse()
            .map_err(|_| ApiError::bad_request("Expected block height or hash"))?;
        st.rpc.call("getblockhash", json!([h])).await?
    };
    let b: Value = st.rpc.call("getblock", json!([hash, 2])).await?;
    let txs: Vec<Value> = b["tx"]
        .as_array()
        .map(|t| t.iter().take(1000).map(tx_brief).collect())
        .unwrap_or_default();
    let reward: i64 = txs
        .first()
        .and_then(|t| t["value_out"].as_i64())
        .unwrap_or(0);
    Ok(Json(json!({
        "hash": b["hash"],
        "height": b["height"],
        "confirmations": b["confirmations"],
        "time": b["time"],
        "mediantime": b["mediantime"],
        "version": b["version"],
        "merkleroot": b["merkleroot"],
        "bits": b["bits"],
        "nonce": b["nonce"],
        "difficulty": b["difficulty"],
        "size": b["size"],
        "weight": b["weight"],
        "tx_count": b["nTx"],
        "previousblockhash": b["previousblockhash"],
        "nextblockhash": b["nextblockhash"],
        "reward": reward,
        "txs": txs,
    })))
}

fn script_addr(spk: &Value) -> Value {
    spk.get("address").cloned().unwrap_or(Value::Null)
}

pub async fn tx(
    State(st): State<Arc<AppState>>,
    Path(txid): Path<String>,
) -> AppResult<Json<Value>> {
    if !is_hex64(&txid) {
        return Err(ApiError::bad_request("Invalid txid"));
    }
    // verbosity 2 includes prevouts and fee (bitcoind >= 25)
    let t: Value = st.rpc.call("getrawtransaction", json!([txid, 2])).await?;
    let mut height = Value::Null;
    if let Some(bh) = t["blockhash"].as_str() {
        let hdr: Value = st.rpc.call("getblockheader", json!([bh])).await?;
        height = hdr["height"].clone();
    }
    let vin: Vec<Value> = t["vin"]
        .as_array()
        .map(|v| {
            v.iter()
                .map(|i| {
                    if i.get("coinbase").is_some() {
                        json!({
                            "coinbase": true,
                            "text": i["coinbase"].as_str().and_then(|h| crate::manifest::hex_script_text(h, 1)),
                        })
                    } else {
                        json!({
                            "txid": i["txid"],
                            "vout": i["vout"],
                            "address": script_addr(&i["prevout"]["scriptPubKey"]),
                            "value": sats(&i["prevout"]["value"]),
                        })
                    }
                })
                .collect()
        })
        .unwrap_or_default();
    let vout: Vec<Value> = t["vout"]
        .as_array()
        .map(|v| {
            v.iter()
                .map(|o| {
                    json!({
                        "n": o["n"],
                        "value": sats(&o["value"]),
                        "address": script_addr(&o["scriptPubKey"]),
                        "type": o["scriptPubKey"]["type"],
                        "asm": if o["scriptPubKey"]["type"] == "nulldata" { o["scriptPubKey"]["asm"].clone() } else { Value::Null },
                        "text": if o["scriptPubKey"]["type"] == "nulldata" {
                            o["scriptPubKey"]["hex"].as_str().and_then(|h| crate::manifest::hex_script_text(h, 0))
                        } else {
                            None
                        },
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(Json(json!({
        "txid": t["txid"],
        "wtxid": t["hash"],
        "version": t["version"],
        "locktime": t["locktime"],
        "size": t["size"],
        "vsize": t["vsize"],
        "weight": t["weight"],
        "fee": sats(&t["fee"]),
        "confirmations": t.get("confirmations").cloned().unwrap_or(json!(0)),
        "blockhash": t["blockhash"],
        "height": height,
        "time": t["blocktime"],
        "vin": vin,
        "vout": vout,
        "hex": t["hex"],
    })))
}

pub async fn mempool(State(st): State<Arc<AppState>>) -> AppResult<Json<Value>> {
    let m: Value = st.rpc.call("getrawmempool", json!([true])).await?;
    let mut list: Vec<Value> = m
        .as_object()
        .map(|o| {
            o.iter()
                .map(|(txid, e)| {
                    json!({
                        "txid": txid,
                        "vsize": e["vsize"],
                        "fee": sats(&e["fees"]["base"]),
                        "time": e["time"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    list.sort_by_key(|e| std::cmp::Reverse(e["time"].as_i64().unwrap_or(0)));
    let total = list.len();
    list.truncate(50);
    Ok(Json(json!({ "count": total, "txs": list })))
}

/// Resolve a search query to a block, tx or address route.
pub async fn search(
    State(st): State<Arc<AppState>>,
    Path(q): Path<String>,
) -> AppResult<Json<Value>> {
    let q = q.trim().to_string();
    if !q.is_empty() && q.len() < 10 && q.bytes().all(|b| b.is_ascii_digit()) {
        let h: u64 = q.parse().map_err(|_| ApiError::bad_request("bad height"))?;
        let _: String = st.rpc.call("getblockhash", json!([h])).await?;
        return Ok(Json(json!({ "type": "block", "id": q })));
    }
    if is_hex64(&q) {
        let q = q.to_lowercase();
        if st
            .rpc
            .call::<Value>("getblockheader", json!([q]))
            .await
            .is_ok()
        {
            return Ok(Json(json!({ "type": "block", "id": q })));
        }
        let _: Value = st.rpc.call("getrawtransaction", json!([q, 0])).await?;
        return Ok(Json(json!({ "type": "tx", "id": q })));
    }
    let v: Value = st.rpc.call("validateaddress", json!([q])).await?;
    if v["isvalid"].as_bool() == Some(true) {
        return Ok(Json(json!({ "type": "address", "id": q })));
    }
    Err(ApiError::not_found("Nothing found"))
}

pub async fn validate_address(rpc: &Rpc, addr: &str) -> AppResult<()> {
    if addr.len() > 100 {
        return Err(ApiError::bad_request("Invalid regtest address"));
    }
    let v: Value = rpc.call("validateaddress", json!([addr])).await?;
    if v["isvalid"].as_bool() != Some(true) {
        return Err(ApiError::bad_request(
            "Invalid regtest address (expected bcrt1…)",
        ));
    }
    Ok(())
}
