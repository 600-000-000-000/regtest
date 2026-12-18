//! The 600.wtf manifest, mined into block 1 of a fresh chain.
//!
//! Regtest's genesis block is fixed by consensus (and wallets check its hash),
//! so like Satoshi's headline in block 0 we put ours in the first block we
//! mine: a short headline in the coinbase scriptSig (max 100 bytes) and the
//! full text in a zero-value OP_RETURN output of the coinbase. The block is
//! built and ground by hand, then handed to bitcoind with `submitblock`.

use std::str::FromStr;
use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use bitcoin::address::NetworkUnchecked;
use bitcoin::block::{Header, Version as BlockVersion};
use bitcoin::script::{Builder, Instruction, PushBytesBuf};
use bitcoin::{
    Address, Amount, Block, BlockHash, CompactTarget, Network, OutPoint, Script, ScriptBuf,
    Sequence, Transaction, TxIn, TxMerkleNode, TxOut, Witness, absolute, transaction,
};
use serde_json::{Value, json};

use crate::AppState;
use crate::error::{ApiError, AppResult};
use crate::rpc::{Rpc, RpcError};

pub const HEADLINE: &str =
    "600.wtf 18/Dec/2026 Free sats, simulated lightning, a real block every ten minutes";
pub const TEXT: &str = include_str!("manifest.txt");

fn rpc_err(message: impl Into<String>) -> RpcError {
    RpcError::Rpc {
        code: -1,
        message: message.into(),
    }
}

fn push(data: &[u8]) -> PushBytesBuf {
    PushBytesBuf::try_from(data.to_vec()).expect("manifest fits in a push")
}

/// The coinbase for block `height`, paying `reward` to `payout`.
pub fn coinbase(height: i64, reward: Amount, payout: ScriptBuf) -> Transaction {
    // BIP34: the scriptSig starts with the height (OP_1 for block 1).
    let script_sig = Builder::new()
        .push_int(height)
        .push_slice(push(HEADLINE.as_bytes()))
        .into_script();
    Transaction {
        version: transaction::Version::ONE,
        lock_time: absolute::LockTime::ZERO,
        input: vec![TxIn {
            previous_output: OutPoint::null(),
            script_sig,
            sequence: Sequence::MAX,
            witness: Witness::new(),
        }],
        output: vec![
            TxOut {
                value: reward,
                script_pubkey: payout,
            },
            TxOut {
                value: Amount::ZERO,
                script_pubkey: ScriptBuf::new_op_return(push(TEXT.as_bytes())),
            },
        ],
    }
}

/// Builds a coinbase-only block on top of `prev` and grinds the nonce.
pub fn build_block(
    prev: BlockHash,
    height: i64,
    time: u32,
    bits: CompactTarget,
    version: i32,
    reward: Amount,
    payout: ScriptBuf,
) -> Block {
    let cb = coinbase(height, reward, payout);
    let mut header = Header {
        version: BlockVersion::from_consensus(version),
        prev_blockhash: prev,
        merkle_root: TxMerkleNode::from_raw_hash(cb.compute_txid().to_raw_hash()),
        time,
        bits,
        nonce: 0,
    };
    // regtest's target is ~half the hash space: a couple of tries
    while header.validate_pow(header.target()).is_err() {
        header.nonce = header.nonce.checked_add(1).expect("nonce space exhausted");
    }
    Block {
        header,
        txdata: vec![cb],
    }
}

/// Mines block 1 with the manifest if the chain is still at genesis.
/// Returns the block hash if it did.
pub async fn mine_if_fresh(rpc: &Rpc, payout: &str) -> Result<Option<String>, RpcError> {
    let height: u64 = rpc.call("getblockcount", json!([])).await?;
    if height != 0 {
        return Ok(None);
    }
    let t: Value = rpc
        .call("getblocktemplate", json!([{ "rules": ["segwit"] }]))
        .await?;
    if t["height"] != 1 || t["transactions"].as_array().is_some_and(|v| !v.is_empty()) {
        return Ok(None); // not a clean block 1; leave it to generatetoaddress
    }
    let field = |k: &str| t[k].clone();
    let prev = BlockHash::from_str(field("previousblockhash").as_str().unwrap_or_default())
        .map_err(|e| rpc_err(format!("template prev hash: {e}")))?;
    let bits = u32::from_str_radix(field("bits").as_str().unwrap_or_default(), 16)
        .map_err(|e| rpc_err(format!("template bits: {e}")))?;
    let payout = payout
        .parse::<Address<NetworkUnchecked>>()
        .ok()
        .and_then(|a| a.require_network(Network::Regtest).ok())
        .ok_or_else(|| rpc_err(format!("bad payout address {payout}")))?
        .script_pubkey();
    let block = build_block(
        prev,
        1,
        field("curtime").as_u64().unwrap_or_default() as u32,
        CompactTarget::from_consensus(bits),
        field("version").as_i64().unwrap_or(0x2000_0000) as i32,
        Amount::from_sat(field("coinbasevalue").as_u64().unwrap_or_default()),
        payout,
    );
    let hex = bitcoin::consensus::encode::serialize_hex(&block);
    let res: Value = rpc.call("submitblock", json!([hex])).await?;
    if !res.is_null() {
        return Err(rpc_err(format!(
            "submitblock rejected the manifest block: {res}"
        )));
    }
    Ok(Some(block.block_hash().to_string()))
}

/// Text carried by a script's data pushes, if it is readable UTF-8.
/// `skip` drops leading pushes (the BIP34 height in a coinbase scriptSig).
pub fn script_text(script: &Script, skip: usize) -> Option<String> {
    let mut data = Vec::new();
    for ins in script.instructions().skip(skip) {
        if let Ok(Instruction::PushBytes(b)) = ins {
            data.extend_from_slice(b.as_bytes());
        }
    }
    let s = String::from_utf8(data).ok()?;
    let printable = s.chars().all(|c| !c.is_control() || c == '\n' || c == '\t');
    (printable && s.chars().any(char::is_alphanumeric)).then_some(s)
}

pub fn hex_script_text(hex: &str, skip: usize) -> Option<String> {
    ScriptBuf::from_hex(hex)
        .ok()
        .and_then(|s| script_text(&s, skip))
}

/// GET /api/manifest: the manifest as it is actually recorded in block 1.
pub async fn get(State(st): State<Arc<AppState>>) -> AppResult<Json<Value>> {
    let hash: String = st.rpc.call("getblockhash", json!([1])).await?;
    let b: Value = st.rpc.call("getblock", json!([hash, 2])).await?;
    let cb = &b["tx"][0];
    let headline = cb["vin"][0]["coinbase"]
        .as_str()
        .and_then(|h| hex_script_text(h, 1));
    let text = cb["vout"].as_array().and_then(|outs| {
        outs.iter()
            .filter(|o| o["scriptPubKey"]["type"] == "nulldata")
            .find_map(|o| {
                o["scriptPubKey"]["hex"]
                    .as_str()
                    .and_then(|h| hex_script_text(h, 0))
            })
    });
    match (headline, text) {
        (Some(headline), Some(text)) => Ok(Json(json!({
            "height": 1,
            "hash": hash,
            "txid": cb["txid"],
            "time": b["time"],
            "headline": headline,
            "text": text,
        }))),
        _ => Err(ApiError::not_found("This chain has no manifest in block 1")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bitcoin::hashes::Hash;

    #[test]
    fn manifest_block_is_valid() {
        let payout = "bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk"
            .parse::<Address<NetworkUnchecked>>()
            .unwrap()
            .assume_checked()
            .script_pubkey();
        // regtest genesis
        let prev =
            BlockHash::from_str("0f9188f13cb7b2c71f2a335e3a4fc328bf5beb436012afca590b1a11466e2206")
                .unwrap();
        let reward = Amount::from_sat(5_000_000_000);
        let block = build_block(
            prev,
            1,
            1_797_627_844,
            CompactTarget::from_consensus(0x207f_ffff),
            0x2000_0000,
            reward,
            payout.clone(),
        );

        assert!(block.header.validate_pow(block.header.target()).is_ok());
        assert!(block.check_merkle_root());
        let cb = &block.txdata[0];
        // BIP34 as Bitcoin Core checks it: scriptSig starts with `CScript() << 1`,
        // i.e. OP_1 (rust-bitcoin's bip34_block_height only reads data pushes)
        assert_eq!(cb.input[0].script_sig.as_bytes()[0], 0x51);
        assert!(cb.is_coinbase());
        // consensus: coinbase scriptSig is 2..=100 bytes
        assert!((2..=100).contains(&cb.input[0].script_sig.len()));
        assert_eq!(cb.output[0].value, reward);
        assert_eq!(cb.output[0].script_pubkey, payout);
        assert!(cb.output[1].script_pubkey.is_op_return());
        assert_eq!(script_text(&cb.input[0].script_sig, 1).unwrap(), HEADLINE);
        assert_eq!(script_text(&cb.output[1].script_pubkey, 0).unwrap(), TEXT);
        assert_ne!(block.block_hash(), BlockHash::all_zeros());
    }

    #[test]
    fn script_text_ignores_binary() {
        let bin = Builder::new().push_slice([0u8, 1, 2, 0xff]).into_script();
        assert_eq!(script_text(&bin, 0), None);
        let num = Builder::new().push_int(500).into_script();
        assert_eq!(script_text(&num, 0), None);
    }
}
