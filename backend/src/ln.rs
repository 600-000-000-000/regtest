//! Simulated Lightning: a custodial ledger that issues real, signed `lnbcrt`
//! BOLT11 invoices from a single fake node. Invoices from this node can be paid
//! by any account; foreign invoices fail with "no route".
//!
//! Accounts are anonymous: the browser derives a 32-byte token from the wallet
//! seed and sends it as `Authorization: Bearer <hex>`. The account id is
//! sha256(token), so the server never stores the token itself.

use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::{ConnectInfo, Path, State};
use axum::http::HeaderMap;
use bitcoin::hashes::{Hash, sha256};
use bitcoin::secp256k1::rand::{RngCore, thread_rng};
use bitcoin::secp256k1::{Message, PublicKey, Secp256k1, SecretKey};
use lightning_invoice::{
    Bolt11Invoice, Bolt11InvoiceDescriptionRef, Currency, InvoiceBuilder, PaymentSecret,
};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use crate::db::{Db, now};
use crate::error::{ApiError, AppResult};
use crate::events::{Bus, Event};
use crate::explorer::validate_address;
use crate::rpc::{btc_str, sats};
use crate::schema::{
    Bolt11Req, Decoded, DepositAddress, ErrorBody, FaucetCredit, Invoice, InvoiceReq,
    InvoiceStatus, NodeInfo, PaymentResult, TxidResponse, WithdrawReq,
};
use crate::{AppState, client_ip};

pub const INVOICE_EXPIRY: u64 = 3600;
pub const MAX_INVOICE_EXPIRY: u64 = 7 * 24 * 3600;
pub const MAX_INVOICE_SAT: u64 = 100_000_000; // 1 BTC
pub const NODE_ALIAS: &str = "600.wtf regtest sim";

pub struct Node {
    secret: SecretKey,
    pub pubkey: PublicKey,
}

impl Node {
    pub fn load(db: &Db) -> rusqlite::Result<Self> {
        let secp = Secp256k1::new();
        let secret = match db
            .meta_get("ln_node_key")?
            .and_then(|h| SecretKey::from_str(&h).ok())
        {
            Some(k) => k,
            None => {
                let k = SecretKey::new(&mut thread_rng());
                db.meta_set("ln_node_key", &k.display_secret().to_string())?;
                k
            }
        };
        Ok(Self {
            pubkey: secret.public_key(&secp),
            secret,
        })
    }

    fn sign_invoice(
        &self,
        amount_msat: u64,
        memo: &str,
        hash: sha256::Hash,
        expiry: u64,
    ) -> Result<Bolt11Invoice, String> {
        let secp = Secp256k1::new();
        let mut secret = [0u8; 32];
        thread_rng().fill_bytes(&mut secret);
        InvoiceBuilder::new(Currency::Regtest)
            .description(memo.to_string())
            .payment_hash(hash)
            .payment_secret(PaymentSecret(secret))
            .current_timestamp()
            .min_final_cltv_expiry_delta(144)
            .expiry_time(Duration::from_secs(expiry))
            .amount_milli_satoshis(amount_msat)
            .build_signed(|m: &Message| secp.sign_ecdsa_recoverable(m, &self.secret))
            .map_err(|e| e.to_string())
    }
}

pub fn account_id(headers: &HeaderMap) -> AppResult<String> {
    let token = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::new(401, "Missing bearer token"))?;
    account_from_token(token)
}

/// Account id for a raw 64-hex token (sha256 of the token bytes).
pub fn account_from_token(token: &str) -> AppResult<String> {
    let raw = hex::decode(token.trim()).map_err(|_| ApiError::new(401, "Invalid token"))?;
    if raw.len() != 32 {
        return Err(ApiError::new(401, "Invalid token"));
    }
    Ok(sha256::Hash::hash(&raw).to_string())
}

pub fn ensure_account(conn: &rusqlite::Connection, id: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT OR IGNORE INTO ln_accounts (id, balance_msat, created) VALUES (?1, 0, ?2)",
        params![id, now()],
    )?;
    Ok(())
}

/// Credit/debit an account and log the movement. Must run inside a transaction.
pub(crate) fn book(
    conn: &rusqlite::Connection,
    account: &str,
    msat: i64,
    kind: &str,
    memo: &str,
    reference: Option<&str>,
) -> rusqlite::Result<i64> {
    ensure_account(conn, account)?;
    conn.execute(
        "UPDATE ln_accounts SET balance_msat = balance_msat + ?1 WHERE id = ?2",
        params![msat, account],
    )?;
    conn.execute(
        "INSERT INTO ln_payments (account, amount_msat, kind, memo, ref, ts) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![account, msat, kind, memo, reference, now()],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn balance(conn: &rusqlite::Connection, account: &str) -> rusqlite::Result<i64> {
    Ok(conn
        .query_row(
            "SELECT balance_msat FROM ln_accounts WHERE id = ?1",
            [account],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// Node info
///
/// Only invoices signed by this node's pubkey are routable.
#[utoipa::path(get, path = "/v1/node", tag = "account", security(()),
    responses((status = 200, body = NodeInfo)))]
pub async fn node_info(State(st): State<Arc<AppState>>) -> Json<NodeInfo> {
    Json(NodeInfo {
        pubkey: st.node.pubkey.to_string(),
        alias: NODE_ALIAS,
        network: "regtest",
    })
}

pub async fn wallet(State(st): State<Arc<AppState>>, headers: HeaderMap) -> AppResult<Json<Value>> {
    let id = account_id(&headers)?;
    let conn = st.db.conn();
    ensure_account(&conn, &id)?;
    let bal = balance(&conn, &id)?;
    let mut stmt = conn.prepare(
        "SELECT amount_msat, kind, memo, ref, ts FROM ln_payments WHERE account = ?1 ORDER BY id DESC LIMIT 50",
    )?;
    let payments: Vec<Value> = stmt
        .query_map([&id], |r| {
            Ok(json!({
                "amount_msat": r.get::<_, i64>(0)?,
                "kind": r.get::<_, String>(1)?,
                "memo": r.get::<_, String>(2)?,
                "ref": r.get::<_, Option<String>>(3)?,
                "ts": r.get::<_, i64>(4)?,
            }))
        })?
        .collect::<Result<_, _>>()?;
    let mut stmt = conn.prepare(
        "SELECT payment_hash, bolt11, amount_msat, memo, created, expires FROM ln_invoices
         WHERE account = ?1 AND status = 'pending' AND expires > ?2 ORDER BY created DESC, rowid DESC LIMIT 10",
    )?;
    let pending: Vec<Value> = stmt
        .query_map(params![&id, now()], |r| {
            Ok(json!({
                "payment_hash": r.get::<_, String>(0)?,
                "bolt11": r.get::<_, String>(1)?,
                "amount_msat": r.get::<_, i64>(2)?,
                "memo": r.get::<_, String>(3)?,
                "created": r.get::<_, i64>(4)?,
                "expires": r.get::<_, i64>(5)?,
            }))
        })?
        .collect::<Result<_, _>>()?;
    Ok(Json(json!({
        "balance_msat": bal,
        "payments": payments,
        "pending_invoices": pending,
    })))
}

/// Create an invoice
#[utoipa::path(post, path = "/v1/invoices", tag = "invoices", security(("bearer" = [])),
    request_body = InvoiceReq,
    responses(
        (status = 200, body = Invoice),
        (status = 400, body = ErrorBody, description = "Invalid amount or expiry"),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
    ))]
pub async fn create_invoice(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<InvoiceReq>,
) -> AppResult<Json<Invoice>> {
    let id = account_id(&headers)?;
    if req.amount_sat == 0 || req.amount_sat > MAX_INVOICE_SAT {
        return Err(ApiError::bad_request(format!(
            "Amount must be 1..={MAX_INVOICE_SAT} sat"
        )));
    }
    let expiry = req.expiry.unwrap_or(INVOICE_EXPIRY);
    if !(60..=MAX_INVOICE_EXPIRY).contains(&expiry) {
        return Err(ApiError::bad_request(format!(
            "Expiry must be 60..={MAX_INVOICE_EXPIRY} seconds"
        )));
    }
    let memo: String = req.memo.chars().take(200).collect();
    let mut preimage = [0u8; 32];
    thread_rng().fill_bytes(&mut preimage);
    let hash = sha256::Hash::hash(&preimage);
    let amount_msat = req.amount_sat * 1000;
    let invoice = st
        .node
        .sign_invoice(amount_msat, &memo, hash, expiry)
        .map_err(ApiError::internal)?;
    let bolt11 = invoice.to_string();
    let created = now();
    let conn = st.db.conn();
    ensure_account(&conn, &id)?;
    conn.execute(
        "INSERT INTO ln_invoices (payment_hash, account, bolt11, preimage, amount_msat, memo, created, expires)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            hash.to_string(),
            id,
            bolt11,
            hex::encode(preimage),
            amount_msat as i64,
            memo,
            created,
            created + expiry as i64
        ],
    )?;
    Ok(Json(Invoice {
        payment_hash: hash.to_string(),
        bolt11,
        amount_msat: amount_msat as i64,
        memo,
        status: InvoiceStatus::Pending,
        created,
        expires: created + expiry as i64,
        paid_at: None,
        preimage: None,
    }))
}

pub async fn invoice_status(
    State(st): State<Arc<AppState>>,
    Path(hash): Path<String>,
) -> AppResult<Json<Value>> {
    let conn = st.db.conn();
    let row: Option<(String, i64, i64)> = conn
        .query_row(
            "SELECT status, amount_msat, expires FROM ln_invoices WHERE payment_hash = ?1",
            [hash.to_lowercase()],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?;
    let (status, amount_msat, expires) =
        row.ok_or_else(|| ApiError::not_found("Unknown invoice"))?;
    let status = if status == "pending" && expires <= now() {
        "expired".to_string()
    } else {
        status
    };
    Ok(Json(
        json!({ "status": status, "amount_msat": amount_msat }),
    ))
}

pub fn parse_invoice(s: &str) -> AppResult<Bolt11Invoice> {
    let s = s.trim();
    let s = s
        .strip_prefix("lightning:")
        .or_else(|| s.strip_prefix("LIGHTNING:"))
        .unwrap_or(s);
    Bolt11Invoice::from_str(s).map_err(|e| ApiError::bad_request(format!("Invalid invoice: {e}")))
}

/// Decode a BOLT11 invoice
#[utoipa::path(post, path = "/v1/invoices/decode", tag = "invoices", security(()),
    request_body = Bolt11Req,
    responses(
        (status = 200, body = Decoded),
        (status = 400, body = ErrorBody, description = "Not a valid BOLT11 invoice"),
    ))]
pub async fn decode(
    State(st): State<Arc<AppState>>,
    Json(req): Json<Bolt11Req>,
) -> AppResult<Json<Decoded>> {
    let inv = parse_invoice(&req.bolt11)?;
    let payee = inv.get_payee_pub_key();
    let memo = match inv.description() {
        Bolt11InvoiceDescriptionRef::Direct(d) => d.to_string(),
        Bolt11InvoiceDescriptionRef::Hash(h) => format!("hash:{}", h.0),
    };
    Ok(Json(Decoded {
        network: format!("{:?}", inv.currency()),
        amount_msat: inv.amount_milli_satoshis(),
        memo,
        payment_hash: inv.payment_hash().to_string(),
        payee: payee.to_string(),
        routable: payee == st.node.pubkey && inv.currency() == Currency::Regtest,
        expired: inv.is_expired(),
        expires_in: inv.duration_until_expiry().as_secs(),
    }))
}

/// Pay an invoice
///
/// Settles instantly or fails, so nothing stays in flight. Fees are always 0. Only invoices issued by
/// this node (see `GET /v1/node`) are routable.
#[utoipa::path(post, path = "/v1/payments", tag = "payments", security(("bearer" = [])),
    request_body = Bolt11Req,
    responses(
        (status = 200, body = PaymentResult),
        (status = 400, body = ErrorBody, description = "Insufficient balance, already paid, expired, own invoice, or no route"),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
    ))]
pub async fn pay(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<Bolt11Req>,
) -> AppResult<Json<PaymentResult>> {
    let payer = account_id(&headers)?;
    let inv = parse_invoice(&req.bolt11)?;
    if inv.currency() != Currency::Regtest {
        return Err(ApiError::bad_request(
            "Not a regtest invoice (expected lnbcrt…)",
        ));
    }
    if inv.get_payee_pub_key() != st.node.pubkey {
        return Err(ApiError::bad_request(
            "No route found. This is a simulated network: only invoices issued by this site are payable.",
        ));
    }
    let hash = inv.payment_hash().to_string();

    let mut conn = st.db.conn();
    let tx = conn.transaction()?;
    let row: Option<(String, String, i64, String, i64, String)> = tx
        .query_row(
            "SELECT account, status, amount_msat, preimage, expires, memo FROM ln_invoices WHERE payment_hash = ?1",
            [&hash],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?)),
        )
        .optional()?;
    let (payee, status, amount_msat, preimage, expires, memo) =
        row.ok_or_else(|| ApiError::bad_request("Unknown invoice"))?;
    if status != "pending" {
        return Err(ApiError::bad_request("Invoice already paid"));
    }
    if expires <= now() {
        return Err(ApiError::bad_request("Invoice expired"));
    }
    if payee == payer {
        return Err(ApiError::bad_request("Can't pay your own invoice"));
    }
    // amountless invoices aren't issued, but honour an explicit amount if ever needed
    let amount_msat = if amount_msat > 0 {
        amount_msat
    } else {
        req.amount_sat.unwrap_or(0) as i64 * 1000
    };
    ensure_account(&tx, &payer)?;
    if balance(&tx, &payer)? < amount_msat {
        return Err(ApiError::bad_request("Insufficient balance"));
    }
    let memo_out = if memo.is_empty() {
        "Lightning payment".to_string()
    } else {
        memo.clone()
    };
    book(&tx, &payer, -amount_msat, "invoice", &memo_out, Some(&hash))?;
    book(&tx, &payee, amount_msat, "invoice", &memo_out, Some(&hash))?;
    tx.execute(
        "UPDATE ln_invoices SET status = 'paid', paid_at = ?1 WHERE payment_hash = ?2",
        params![now(), hash],
    )?;
    let (payer_bal, payee_bal) = (balance(&tx, &payer)?, balance(&tx, &payee)?);
    tx.commit()?;
    drop(conn);
    st.events.publish(
        Event::new(&payee, "invoice.paid", amount_msat, &memo_out, payee_bal)
            .hash(&hash)
            .preimage(&preimage),
    );
    st.events.publish(
        Event::new(
            &payer,
            "payment.settled",
            -amount_msat,
            &memo_out,
            payer_bal,
        )
        .hash(&hash)
        .preimage(&preimage),
    );
    Ok(Json(PaymentResult {
        status: "paid",
        payment_hash: hash,
        preimage,
        amount_msat,
        fee_msat: 0,
    }))
}

/// Get free sats
///
/// Credits 100,000 sats (configurable). Allowed once per 10 minutes per IP and per account.
#[utoipa::path(post, path = "/v1/faucet", tag = "account", security(("bearer" = [])),
    responses(
        (status = 200, body = FaucetCredit),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
        (status = 429, body = ErrorBody, description = "Cooldown active"),
    ))]
pub async fn faucet(
    State(st): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
) -> AppResult<Json<FaucetCredit>> {
    let id = account_id(&headers)?;
    let ip = client_ip(&headers, peer);
    let amount = st.cfg.ln_faucet_sat;
    let claim = st.db.faucet_reserve(
        "lightning",
        &ip,
        &id,
        amount,
        st.cfg.faucet_cooldown,
        st.cfg.faucet_hourly_limit,
    )?;
    let claim_id = claim.map_err(crate::faucet::cooldown_error)?;
    let mut conn = st.db.conn();
    let tx = conn.transaction()?;
    book(
        &tx,
        &id,
        amount as i64 * 1000,
        "faucet",
        "Faucet drip ⚡",
        None,
    )?;
    let bal = balance(&tx, &id)?;
    tx.commit()?;
    drop(conn);
    st.db.faucet_confirm(claim_id, "ln")?;
    st.events.publish(Event::new(
        &id,
        "faucet.credited",
        amount as i64 * 1000,
        "Faucet drip ⚡",
        bal,
    ));
    Ok(Json(FaucetCredit { amount_sat: amount }))
}

/// Swap out (Lightning → on-chain)
///
/// Debits the balance and sends on-chain from the faucet wallet. Refunded automatically if the send fails.
#[utoipa::path(post, path = "/v1/withdraw", tag = "on-chain", security(("bearer" = [])),
    request_body = WithdrawReq,
    responses(
        (status = 200, body = TxidResponse),
        (status = 400, body = ErrorBody, description = "Invalid address/amount or insufficient balance"),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
    ))]
pub async fn withdraw(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<WithdrawReq>,
) -> AppResult<Json<TxidResponse>> {
    let id = account_id(&headers)?;
    if req.amount_sat < 1000 || req.amount_sat > MAX_INVOICE_SAT {
        return Err(ApiError::bad_request(
            "Amount must be between 1000 sat and 1 BTC",
        ));
    }
    validate_address(&st.rpc, req.address.trim()).await?;
    let msat = req.amount_sat as i64 * 1000;
    let memo = format!("Swap out to {}", req.address.trim());
    let (payment_id, bal_after) = {
        let mut conn = st.db.conn();
        let tx = conn.transaction()?;
        ensure_account(&tx, &id)?;
        if balance(&tx, &id)? < msat {
            return Err(ApiError::bad_request("Insufficient balance"));
        }
        let pid = book(&tx, &id, -msat, "withdraw", &memo, None)?;
        let bal = balance(&tx, &id)?;
        tx.commit()?;
        (pid, bal)
    };
    match st
        .rpc
        .wallet::<String>(
            "sendtoaddress",
            json!([req.address.trim(), btc_str(req.amount_sat)]),
        )
        .await
    {
        Ok(txid) => {
            st.db.conn().execute(
                "UPDATE ln_payments SET ref = ?1 WHERE id = ?2",
                params![txid, payment_id],
            )?;
            st.events
                .publish(Event::new(&id, "withdrawal.sent", -msat, &memo, bal_after).txid(&txid));
            Ok(Json(TxidResponse { txid }))
        }
        Err(e) => {
            let mut conn = st.db.conn();
            let tx = conn.transaction()?;
            book(&tx, &id, msat, "refund", "Swap out failed, refunded", None)?;
            let bal = balance(&tx, &id)?;
            tx.commit()?;
            drop(conn);
            st.events.publish(Event::new(
                &id,
                "withdrawal.refunded",
                msat,
                "Swap out failed, refunded",
                bal,
            ));
            Err(e.into())
        }
    }
}

/// Swap in (on-chain → Lightning)
///
/// Returns a deposit address. Coins sent to it are credited after 1 confirmation (a block every 10
/// minutes), and a `deposit.confirmed` event is pushed.
#[utoipa::path(post, path = "/v1/deposit", tag = "on-chain", security(("bearer" = [])),
    responses(
        (status = 200, body = DepositAddress),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
    ))]
pub async fn deposit_address(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Json<DepositAddress>> {
    let id = account_id(&headers)?;
    let existing: Option<String> = {
        let conn = st.db.conn();
        ensure_account(&conn, &id)?;
        conn.query_row(
            "SELECT address FROM ln_deposit_addrs WHERE account = ?1 ORDER BY rowid DESC LIMIT 1",
            [&id],
            |r| r.get(0),
        )
        .optional()?
    };
    let address = match existing {
        Some(a) => a,
        None => {
            let a: String = st
                .rpc
                .wallet(
                    "getnewaddress",
                    json!([format!("ln:{}", &id[..16]), "bech32"]),
                )
                .await?;
            st.db.conn().execute(
                "INSERT INTO ln_deposit_addrs (address, account) VALUES (?1, ?2)",
                params![a, id],
            )?;
            a
        }
    };
    Ok(Json(DepositAddress {
        address,
        min_conf: 1,
    }))
}

/// Poll the faucet wallet for confirmed receives to deposit addresses.
pub async fn deposit_watcher(st: Arc<AppState>, every: Duration) {
    let mut tick = tokio::time::interval(every);
    loop {
        tick.tick().await;
        let txs: Vec<Value> = match st
            .rpc
            .wallet("listtransactions", json!(["*", 500, 0, false]))
            .await
        {
            Ok(v) => v,
            Err(e) => {
                tracing::debug!("deposit watcher: {e}");
                continue;
            }
        };
        for t in txs {
            if t["category"] != "receive" || t["confirmations"].as_i64().unwrap_or(0) < 1 {
                continue;
            }
            let (Some(addr), Some(txid), Some(vout), Some(amount)) = (
                t["address"].as_str(),
                t["txid"].as_str(),
                t["vout"].as_u64(),
                sats(&t["amount"]),
            ) else {
                continue;
            };
            if let Err(e) = credit_deposit(
                &st.db,
                &st.events,
                addr,
                &format!("{txid}:{vout}"),
                amount,
                txid,
            ) {
                tracing::error!("credit deposit {txid}:{vout}: {e}");
            }
        }
    }
}

fn credit_deposit(
    db: &Db,
    events: &Bus,
    addr: &str,
    outpoint: &str,
    amount: i64,
    txid: &str,
) -> rusqlite::Result<()> {
    const MEMO: &str = "Swap in (on-chain → ⚡)";
    let mut conn = db.conn();
    let Some(account): Option<String> = conn
        .query_row(
            "SELECT account FROM ln_deposit_addrs WHERE address = ?1",
            [addr],
            |r| r.get(0),
        )
        .optional()?
    else {
        return Ok(());
    };
    let tx = conn.transaction()?;
    let inserted = tx.execute(
        "INSERT OR IGNORE INTO ln_deposits (outpoint, account, amount, ts) VALUES (?1, ?2, ?3, ?4)",
        params![outpoint, account, amount, now()],
    )?;
    if inserted == 0 {
        return Ok(());
    }
    book(&tx, &account, amount * 1000, "deposit", MEMO, Some(txid))?;
    let bal = balance(&tx, &account)?;
    tx.commit()?;
    tracing::info!("credited deposit {outpoint} ({amount} sat)");
    events.publish(Event::new(&account, "deposit.confirmed", amount * 1000, MEMO, bal).txid(txid));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn invoice_roundtrip() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let node = Node::load(&db).unwrap();
        // key is persisted
        assert_eq!(Node::load(&db).unwrap().pubkey, node.pubkey);
        let hash = sha256::Hash::hash(&[7u8; 32]);
        let inv = node.sign_invoice(21_000, "beer", hash, 3600).unwrap();
        let s = inv.to_string();
        assert!(s.starts_with("lnbcrt210n1"), "{s}");
        let parsed = parse_invoice(&format!("lightning:{s}")).unwrap();
        assert_eq!(parsed.get_payee_pub_key(), node.pubkey);
        assert_eq!(parsed.amount_milli_satoshis(), Some(21_000));
        assert_eq!(parsed.currency(), Currency::Regtest);
        assert_eq!(*parsed.payment_hash(), hash);
    }

    #[test]
    fn ledger_never_negative() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let mut conn = db.conn();
        let tx = conn.transaction().unwrap();
        book(&tx, "a", 5_000, "faucet", "", None).unwrap();
        assert!(book(&tx, "a", -6_000, "invoice", "", None).is_err());
        book(&tx, "a", -5_000, "invoice", "", None).unwrap();
        assert_eq!(balance(&tx, "a").unwrap(), 0);
    }

    #[test]
    fn faucet_cooldown() {
        let db = Db::open(Path::new(":memory:")).unwrap();
        let id = db
            .faucet_reserve("onchain", "1.2.3.4", "addr1", 1, 600, 10)
            .unwrap()
            .unwrap();
        // same ip, other address -> wait
        assert!(
            db.faucet_reserve("onchain", "1.2.3.4", "addr2", 1, 600, 10)
                .unwrap()
                .is_err()
        );
        // other ip, same address -> wait
        assert!(
            db.faucet_reserve("onchain", "5.6.7.8", "addr1", 1, 600, 10)
                .unwrap()
                .is_err()
        );
        // lightning has its own bucket
        assert!(
            db.faucet_reserve("lightning", "1.2.3.4", "acct", 1, 600, 10)
                .unwrap()
                .is_ok()
        );
        // failed sends release the slot
        db.faucet_cancel(id).unwrap();
        assert!(
            db.faucet_reserve("onchain", "1.2.3.4", "addr2", 1, 600, 10)
                .unwrap()
                .is_ok()
        );
        // global limit
        assert_eq!(
            db.faucet_reserve("onchain", "9.9.9.9", "x", 1, 600, 2)
                .unwrap(),
            Err(-1)
        );
    }

    #[test]
    fn amounts() {
        assert_eq!(btc_str(10_000_000), "0.10000000");
        assert_eq!(btc_str(2_100_000_000_000_000), "21000000.00000000");
        assert_eq!(sats(&json!(0.1)), Some(10_000_000));
        assert_eq!(sats(&json!(20999999.99999999)), Some(2_099_999_999_999_999));
    }
}
