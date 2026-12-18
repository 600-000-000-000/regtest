//! Integration tests: the real router on a random port, talking to an
//! in-process mock bitcoind. No network, no real node, no Docker, so they run
//! in CI with plain `cargo test`.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::http::StatusCode;
use axum::routing::post;
use bitcoin::hashes::{Hash, sha256};
use bitcoin::secp256k1::rand::thread_rng;
use bitcoin::secp256k1::{Message, Secp256k1, SecretKey};
use futures::{SinkExt, StreamExt};
use lightning_invoice::{Currency, InvoiceBuilder, PaymentSecret};
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::{self, client::IntoClientRequest};

use crate::db::{Db, now};
use crate::rpc::Rpc;
use crate::{AppState, Config, client_ip, events, ln, router};

// =============================================================================
// mock bitcoind
// =============================================================================

const TIP: u64 = 200;
const KNOWN_TX: &str = "aa00000000000000000000000000000000000000000000000000000000000001";
const VALID_ADDR: &str = "bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk";

fn block_hash(h: u64) -> String {
    format!("{:064x}", 0xb10c_0000_u64 + h)
}

#[derive(Default)]
struct MockBtc {
    calls: Mutex<Vec<(String, Value)>>,
    /// entries returned by `listtransactions` (deposit watcher)
    wallet_txs: Mutex<Vec<Value>>,
    /// make `sendtoaddress` fail with "Insufficient funds" (-6)
    broke: AtomicBool,
    counter: AtomicU64,
}

impl MockBtc {
    fn calls(&self, method: &str) -> Vec<Value> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .filter(|(m, _)| m == method)
            .map(|(_, p)| p.clone())
            .collect()
    }

    fn respond(&self, method: &str, p: &Value) -> Result<Value, (i64, &'static str)> {
        let n = || self.counter.fetch_add(1, Ordering::SeqCst);
        Ok(match method {
            "loadwallet" => return Err((-35, "Wallet already loaded")),
            "getbalances" => {
                json!({ "mine": { "trusted": 7500.0, "untrusted_pending": 0.0, "immature": 50.0 } })
            }
            "getnewaddress" => json!(format!("bcrt1qmock{:08}", n())),
            "validateaddress" => {
                json!({ "isvalid": p[0].as_str().is_some_and(|a| a.starts_with("bcrt1")) })
            }
            "sendtoaddress" => {
                if self.broke.load(Ordering::SeqCst) {
                    return Err((-6, "Insufficient funds"));
                }
                json!(format!("{:064x}", 0x5e4d_0000_u64 + n()))
            }
            "listtransactions" => Value::Array(self.wallet_txs.lock().unwrap().clone()),
            "generatetoaddress" => json!([]),
            "getblockchaininfo" => {
                json!({ "chain": "regtest", "blocks": TIP, "bestblockhash": block_hash(TIP) })
            }
            "getmempoolinfo" => json!({ "size": 2, "bytes": 282, "total_fee": 0.00000564 }),
            "getblockcount" => json!(TIP),
            "getblockhash" => match p[0].as_u64() {
                Some(h) if h <= TIP => json!(block_hash(h)),
                _ => return Err((-8, "Block height out of range")),
            },
            "getblockheader" => {
                let h = (0..=TIP).find(|h| p[0] == json!(block_hash(*h)));
                match h {
                    Some(h) => json!({ "height": h, "time": 1_766_000_000 + h * 600 }),
                    None => return Err((-5, "Block not found")),
                }
            }
            "getblock" => {
                let Some(h) = (0..=TIP).find(|h| p[0] == json!(block_hash(*h))) else {
                    return Err((-5, "Block not found"));
                };
                let coinbase = json!({
                    "txid": format!("{:064x}", 0xc0_0000 + h),
                    "vsize": 120,
                    "vin": [{ "coinbase": "51" }],
                    "vout": [{ "value": 50.0, "n": 0 }],
                });
                let txs = if h == TIP {
                    json!([coinbase, mock_tx()])
                } else {
                    json!([coinbase])
                };
                json!({
                    "hash": block_hash(h), "height": h, "time": 1_766_000_000 + h * 600,
                    "confirmations": TIP - h + 1, "nTx": txs.as_array().unwrap().len(),
                    "size": 400, "weight": 1600, "merkleroot": "00", "bits": "207fffff", "nonce": 1,
                    "difficulty": 4.6e-10, "mediantime": 1_766_000_000, "version": 0x2000_0000,
                    "previousblockhash": if h > 0 { json!(block_hash(h - 1)) } else { Value::Null },
                    "tx": if p[1] == 2 { txs } else { json!([]) },
                })
            }
            "getrawtransaction" => {
                if p[0] != KNOWN_TX {
                    return Err((-5, "No such mempool or blockchain transaction"));
                }
                if p[1] == 0 { json!("0200") } else { mock_tx() }
            }
            "getrawmempool" => json!({
                "bb01": { "vsize": 141, "fees": { "base": 0.00000282 }, "time": 100 },
                "bb02": { "vsize": 141, "fees": { "base": 0.00000282 }, "time": 200 },
            }),
            _ => return Err((-32601, "Method not found")),
        })
    }
}

fn mock_tx() -> Value {
    json!({
        "txid": KNOWN_TX, "hash": KNOWN_TX, "version": 2, "locktime": 0,
        "size": 222, "vsize": 141, "weight": 561, "fee": 0.00000282,
        "confirmations": 1, "blockhash": block_hash(TIP), "blocktime": 1_766_120_000,
        "hex": "0200",
        "vin": [{ "txid": "cc".repeat(32), "vout": 0,
                  "prevout": { "value": 1.0, "scriptPubKey": { "address": VALID_ADDR, "type": "witness_v0_keyhash" } } }],
        "vout": [
            { "n": 0, "value": 0.1, "scriptPubKey": { "address": "bcrt1qdest", "type": "witness_v0_keyhash" } },
            { "n": 1, "value": 0.89999718, "scriptPubKey": { "address": "bcrt1qchange", "type": "witness_v0_keyhash" } },
            { "n": 2, "value": 0.0, "scriptPubKey": { "type": "nulldata", "asm": "OP_RETURN 363030" } },
        ],
    })
}

async fn spawn_mock() -> (String, Arc<MockBtc>) {
    let mock = Arc::new(MockBtc::default());
    let m = mock.clone();
    let handler = move |Json(body): Json<Value>| {
        let m = m.clone();
        async move {
            let method = body["method"].as_str().unwrap_or_default().to_string();
            let params = body["params"].clone();
            m.calls
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));
            match m.respond(&method, &params) {
                Ok(r) => (
                    StatusCode::OK,
                    Json(json!({ "result": r, "error": null, "id": body["id"] })),
                ),
                Err((code, message)) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(
                        json!({ "result": null, "error": { "code": code, "message": message }, "id": body["id"] }),
                    ),
                ),
            }
        }
    };
    let app = Router::new()
        .route("/", post(handler.clone()))
        .route("/wallet/{name}", post(handler));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, mock)
}

// =============================================================================
// harness
// =============================================================================

struct TestApp {
    base: String,
    ws: String,
    mock: Arc<MockBtc>,
    st: Arc<AppState>,
    http: reqwest::Client,
}

fn static_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("regtest-600-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<!doctype html><title>spa</title>").unwrap();
    dir
}

async fn spawn_app() -> TestApp {
    spawn_app_with(None).await
}

/// `bitcoind_url = Some(...)` overrides the mock (e.g. to simulate bitcoind being down).
async fn spawn_app_with(bitcoind_url: Option<&str>) -> TestApp {
    let (mock_url, mock) = spawn_mock().await;
    let rpc = Rpc::new(
        bitcoind_url.unwrap_or(&mock_url).to_string(),
        "u".into(),
        "p".into(),
        "faucet".into(),
    );
    let db = Db::open(std::path::Path::new(":memory:")).unwrap();
    let node = ln::Node::load(&db).unwrap();
    let st = Arc::new(AppState {
        rpc,
        db,
        node,
        cfg: Config {
            faucet_sat: 10_000_000,
            ln_faucet_sat: 100_000,
            faucet_cooldown: 600,
            faucet_hourly_limit: 1000,
            electrum_ws: "ws://electrum.test".into(),
            block_interval: 600,
        },
        events: events::Bus::new(),
    });
    tokio::spawn(ln::deposit_watcher(st.clone(), Duration::from_millis(50)));
    let app = router(st.clone(), &static_dir());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    TestApp {
        base: format!("http://{addr}"),
        ws: format!("ws://{addr}"),
        mock,
        st,
        http: reqwest::Client::new(),
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

impl TestApp {
    async fn req(
        &self,
        method: &str,
        path: &str,
        token: Option<&str>,
        ip: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut r = self
            .http
            .request(method.parse().unwrap(), format!("{}{path}", self.base));
        if let Some(t) = token {
            r = r.bearer_auth(t);
        }
        if let Some(ip) = ip {
            r = r.header("x-real-ip", ip);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let resp = r.send().await.unwrap();
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    async fn get(&self, path: &str, token: Option<&str>) -> (u16, Value) {
        self.req("GET", path, token, None, None).await
    }

    async fn post(&self, path: &str, token: Option<&str>, body: Value) -> (u16, Value) {
        self.req("POST", path, token, None, Some(body)).await
    }

    async fn account(&self) -> String {
        let (s, v) = self.post("/v1/accounts", None, json!({})).await;
        assert_eq!(s, 200);
        v["token"].as_str().unwrap().to_string()
    }

    /// Account with `sat` already on it (credited straight into the ledger).
    async fn funded(&self, sat: i64) -> String {
        let token = self.account().await;
        let id = ln::account_from_token(&token).unwrap();
        let mut conn = self.st.db.conn();
        let tx = conn.transaction().unwrap();
        ln::book(&tx, &id, sat * 1000, "faucet", "test funding", None).unwrap();
        tx.commit().unwrap();
        token
    }

    async fn balance(&self, token: &str) -> i64 {
        self.get("/v1/balance", Some(token)).await.1["balance_sat"]
            .as_i64()
            .unwrap()
    }

    async fn invoice(&self, token: &str, sat: u64) -> Value {
        let (s, v) = self
            .post(
                "/v1/invoices",
                Some(token),
                json!({ "amount_sat": sat, "memo": "test" }),
            )
            .await;
        assert_eq!(s, 200, "{v}");
        v
    }

    async fn pay(&self, token: &str, bolt11: &str) -> (u16, Value) {
        self.post("/v1/payments", Some(token), json!({ "bolt11": bolt11 }))
            .await
    }

    async fn ws(&self, query: &str) -> Ws {
        let (ws, _) = tokio_tungstenite::connect_async(format!("{}/v1/ws?{query}", self.ws))
            .await
            .unwrap();
        ws
    }

    async fn ws_status(&self, query: &str) -> u16 {
        match tokio_tungstenite::connect_async(format!("{}/v1/ws?{query}", self.ws)).await {
            Err(tungstenite::Error::Http(resp)) => resp.status().as_u16(),
            Ok(_) => 101,
            Err(e) => panic!("unexpected ws error {e}"),
        }
    }

    fn expire(&self, payment_hash: &str) {
        self.st
            .db
            .conn()
            .execute(
                "UPDATE ln_invoices SET expires = ?1 WHERE payment_hash = ?2",
                rusqlite::params![now() - 1, payment_hash],
            )
            .unwrap();
    }
}

/// Next JSON text message, skipping pings; panics after 2s.
async fn next(ws: &mut Ws) -> Value {
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match ws.next().await.expect("socket closed").unwrap() {
                tungstenite::Message::Text(t) => return serde_json::from_str::<Value>(&t).unwrap(),
                _ => continue,
            }
        }
    })
    .await
    .expect("timed out waiting for a websocket message")
}

/// Asserts nothing arrives for a short while.
async fn silent(ws: &mut Ws) {
    let r = tokio::time::timeout(Duration::from_millis(300), async {
        loop {
            if let tungstenite::Message::Text(t) = ws.next().await.unwrap().unwrap() {
                return t;
            }
        }
    })
    .await;
    assert!(r.is_err(), "unexpected message: {:?}", r.unwrap());
}

fn foreign_invoice(currency: Currency) -> String {
    let secp = Secp256k1::new();
    let key = SecretKey::new(&mut thread_rng());
    InvoiceBuilder::new(currency)
        .description("elsewhere".into())
        .payment_hash(sha256::Hash::hash(b"x"))
        .payment_secret(PaymentSecret([1; 32]))
        .current_timestamp()
        .min_final_cltv_expiry_delta(144)
        .amount_milli_satoshis(1_000_000)
        .build_signed(|m: &Message| secp.sign_ecdsa_recoverable(m, &key))
        .unwrap()
        .to_string()
}

// =============================================================================
// accounts & auth
// =============================================================================

#[tokio::test]
async fn accounts_and_auth() {
    let app = spawn_app().await;
    let token = app.account().await;
    assert_eq!(token.len(), 64);
    assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_ne!(token, app.account().await, "tokens must be random");
    assert_eq!(app.balance(&token).await, 0);

    assert_eq!(app.get("/v1/balance", None).await.0, 401);
    assert_eq!(app.get("/v1/balance", Some("zz")).await.0, 401);
    assert_eq!(
        app.get("/v1/balance", Some(&"ab".repeat(16))).await.0,
        401,
        "16-byte token"
    );
    assert_eq!(
        app.post("/v1/invoices", None, json!({ "amount_sat": 1 }))
            .await
            .0,
        401
    );
    assert_eq!(
        app.post("/v1/payments", None, json!({ "bolt11": "x" }))
            .await
            .0,
        401
    );
}

#[tokio::test]
async fn node_info() {
    let app = spawn_app().await;
    let (s, v) = app.get("/v1/node", None).await;
    assert_eq!(s, 200);
    assert_eq!(v["pubkey"], app.st.node.pubkey.to_string());
    assert_eq!(v["network"], "regtest");
}

// =============================================================================
// invoices
// =============================================================================

#[tokio::test]
async fn invoice_validation() {
    let app = spawn_app().await;
    let t = app.account().await;
    for body in [
        json!({ "amount_sat": 0 }),
        json!({ "amount_sat": 100_000_001 }),
        json!({ "amount_sat": 1, "expiry": 59 }),
        json!({ "amount_sat": 1, "expiry": 604_801 }),
    ] {
        let (s, v) = app.post("/v1/invoices", Some(&t), body.clone()).await;
        assert_eq!(s, 400, "{body} -> {v}");
        assert!(v["detail"].is_string());
    }
    // malformed JSON body is rejected by the extractor
    assert_eq!(
        app.post("/v1/invoices", Some(&t), json!({ "amount_sat": "lots" }))
            .await
            .0,
        422
    );

    let inv = app
        .post(
            "/v1/invoices",
            Some(&t),
            json!({ "amount_sat": 2100, "memo": "x".repeat(500) }),
        )
        .await
        .1;
    assert!(inv["bolt11"].as_str().unwrap().starts_with("lnbcrt21u1"));
    assert_eq!(inv["status"], "pending");
    assert_eq!(inv["amount_msat"], 2_100_000);
    assert_eq!(inv["memo"].as_str().unwrap().len(), 200, "memo truncated");
    assert_eq!(
        inv["expires"].as_i64().unwrap() - inv["created"].as_i64().unwrap(),
        3600
    );
    assert!(inv.get("preimage").is_none());

    let inv = app
        .post(
            "/v1/invoices",
            Some(&t),
            json!({ "amount_sat": 1, "expiry": 120 }),
        )
        .await
        .1;
    assert_eq!(
        inv["expires"].as_i64().unwrap() - inv["created"].as_i64().unwrap(),
        120
    );
}

#[tokio::test]
async fn invoice_get_and_list() {
    let app = spawn_app().await;
    let (alice, bob) = (app.funded(10_000).await, app.account().await);
    let paid = app.invoice(&bob, 100).await;
    let pending = app.invoice(&bob, 200).await;
    let expired = app.invoice(&bob, 300).await;
    app.expire(expired["payment_hash"].as_str().unwrap());
    assert_eq!(
        app.pay(&alice, paid["bolt11"].as_str().unwrap()).await.0,
        200
    );

    let hash = paid["payment_hash"].as_str().unwrap();
    let public = app.get(&format!("/v1/invoices/{hash}"), None).await.1;
    assert_eq!(public["status"], "paid");
    assert!(public["paid_at"].is_i64());
    assert!(
        public.get("preimage").is_none(),
        "public must not see preimage"
    );
    let as_payer = app
        .get(&format!("/v1/invoices/{hash}"), Some(&alice))
        .await
        .1;
    assert!(
        as_payer.get("preimage").is_none(),
        "only the owner sees the preimage"
    );
    let owner = app.get(&format!("/v1/invoices/{hash}"), Some(&bob)).await.1;
    let preimage = hex::decode(owner["preimage"].as_str().unwrap()).unwrap();
    assert_eq!(
        sha256::Hash::hash(&preimage).to_string(),
        hash,
        "preimage hashes to payment_hash"
    );
    // case-insensitive lookup
    assert_eq!(
        app.get(&format!("/v1/invoices/{}", hash.to_uppercase()), None)
            .await
            .0,
        200
    );
    assert_eq!(
        app.get(&format!("/v1/invoices/{}", "0".repeat(64)), None)
            .await
            .0,
        404
    );

    let list = |status: &'static str| {
        let (app, bob) = (&app, &bob);
        async move {
            let (s, v) = app
                .get(&format!("/v1/invoices?status={status}"), Some(bob))
                .await;
            assert_eq!(s, 200, "{v}");
            v["invoices"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["amount_msat"].as_i64().unwrap() / 1000)
                .collect::<Vec<_>>()
        }
    };
    assert_eq!(list("all").await, vec![300, 200, 100], "newest first");
    assert_eq!(list("pending").await, vec![200]);
    assert_eq!(list("paid").await, vec![100]);
    assert_eq!(list("expired").await, vec![300]);
    assert_eq!(
        app.get("/v1/invoices?status=bogus", Some(&bob)).await.0,
        400
    );
    let page = app.get("/v1/invoices?limit=1&offset=1", Some(&bob)).await.1;
    assert_eq!(page["invoices"][0]["amount_msat"], 200_000);
    // the payer's own invoice list is empty
    assert_eq!(
        app.get("/v1/invoices", Some(&alice)).await.1["invoices"],
        json!([])
    );
    let _ = pending;
}

#[tokio::test]
async fn decode() {
    let app = spawn_app().await;
    let t = app.account().await;
    let inv = app.invoice(&t, 2100).await;
    let (s, d) = app
        .post(
            "/v1/invoices/decode",
            None,
            json!({ "bolt11": format!("lightning:{}", inv["bolt11"].as_str().unwrap()) }),
        )
        .await;
    assert_eq!(s, 200);
    assert_eq!(d["routable"], true);
    assert_eq!(d["amount_msat"], 2_100_000);
    assert_eq!(d["memo"], "test");
    assert_eq!(d["payment_hash"], inv["payment_hash"]);
    assert_eq!(d["payee"], app.st.node.pubkey.to_string());
    assert_eq!(d["network"], "Regtest");
    assert_eq!(d["expired"], false);

    let foreign = app
        .post(
            "/v1/invoices/decode",
            None,
            json!({ "bolt11": foreign_invoice(Currency::Regtest) }),
        )
        .await
        .1;
    assert_eq!(foreign["routable"], false);
    let mainnet = app
        .post(
            "/v1/invoices/decode",
            None,
            json!({ "bolt11": foreign_invoice(Currency::Bitcoin) }),
        )
        .await
        .1;
    assert_eq!(mainnet["network"], "Bitcoin");
    assert_eq!(mainnet["routable"], false);
    assert_eq!(
        app.post(
            "/v1/invoices/decode",
            None,
            json!({ "bolt11": "lnbcrt1garbage" })
        )
        .await
        .0,
        400
    );
}

// =============================================================================
// payments
// =============================================================================

#[tokio::test]
async fn pay_moves_funds_and_writes_ledger() {
    let app = spawn_app().await;
    let (alice, bob) = (app.funded(10_000).await, app.account().await);
    let inv = app.invoice(&bob, 2100).await;
    let (s, r) = app.pay(&alice, inv["bolt11"].as_str().unwrap()).await;
    assert_eq!(s, 200, "{r}");
    assert_eq!(r["status"], "paid");
    assert_eq!(r["amount_msat"], 2_100_000);
    assert_eq!(r["fee_msat"], 0);
    assert_eq!(r["payment_hash"], inv["payment_hash"]);
    let preimage = hex::decode(r["preimage"].as_str().unwrap()).unwrap();
    assert_eq!(
        sha256::Hash::hash(&preimage).to_string(),
        inv["payment_hash"].as_str().unwrap()
    );

    assert_eq!(app.balance(&alice).await, 7900);
    assert_eq!(app.balance(&bob).await, 2100);

    let a = app.get("/v1/payments", Some(&alice)).await.1;
    assert_eq!(a["payments"][0]["kind"], "invoice");
    assert_eq!(a["payments"][0]["amount_msat"], -2_100_000);
    assert_eq!(a["payments"][0]["payment_hash"], inv["payment_hash"]);
    assert_eq!(a["payments"][1]["kind"], "faucet");
    let b = app.get("/v1/payments", Some(&bob)).await.1;
    assert_eq!(b["payments"].as_array().unwrap().len(), 1);
    assert_eq!(b["payments"][0]["amount_msat"], 2_100_000);
    assert_eq!(
        app.get("/v1/payments?limit=1&offset=1", Some(&alice))
            .await
            .1["payments"][0]["kind"],
        "faucet"
    );
}

#[tokio::test]
async fn pay_rejections() {
    let app = spawn_app().await;
    let (alice, bob, poor) = (
        app.funded(10_000).await,
        app.account().await,
        app.funded(1).await,
    );
    let inv = app.invoice(&bob, 2100).await;
    let bolt11 = inv["bolt11"].as_str().unwrap();

    let expect = async |token: &str, bolt11: &str, needle: &str| {
        let (s, v) = app.pay(token, bolt11).await;
        assert_eq!(s, 400, "{v}");
        let detail = v["detail"].as_str().unwrap();
        assert!(
            detail.contains(needle),
            "{detail:?} should contain {needle:?}"
        );
    };
    expect(&bob, bolt11, "own invoice").await;
    expect(&poor, bolt11, "Insufficient balance").await;
    expect(&alice, &foreign_invoice(Currency::Regtest), "No route").await;
    expect(
        &alice,
        &foreign_invoice(Currency::Bitcoin),
        "Not a regtest invoice",
    )
    .await;
    expect(&alice, "not an invoice", "Invalid invoice").await;

    let expired = app.invoice(&bob, 10).await;
    app.expire(expired["payment_hash"].as_str().unwrap());
    expect(&alice, expired["bolt11"].as_str().unwrap(), "expired").await;

    assert_eq!(
        app.pay(&alice, &format!("LIGHTNING:{bolt11}")).await.0,
        200,
        "URI prefix accepted"
    );
    expect(&alice, bolt11, "already paid").await;

    // failed attempts didn't move money
    assert_eq!(app.balance(&poor).await, 1);
    assert_eq!(app.balance(&alice).await, 7900);
    assert_eq!(app.balance(&bob).await, 2100);
}

#[tokio::test]
async fn concurrent_payments_of_one_invoice_settle_once() {
    let app = Arc::new(spawn_app().await);
    let bob = app.account().await;
    let inv = app.invoice(&bob, 1000).await;
    let bolt11 = inv["bolt11"].as_str().unwrap().to_string();
    let mut payers = Vec::new();
    for _ in 0..20 {
        payers.push(app.funded(5000).await);
    }
    let results = futures::future::join_all(payers.iter().map(|p| app.pay(p, &bolt11))).await;
    let ok = results.iter().filter(|(s, _)| *s == 200).count();
    assert_eq!(ok, 1, "exactly one payment must win: {results:?}");
    assert_eq!(app.balance(&bob).await, 1000);
    let mut total = 0;
    for p in &payers {
        total += app.balance(p).await;
    }
    assert_eq!(total, 20 * 5000 - 1000, "money is conserved");
}

#[tokio::test]
async fn concurrent_payments_never_overdraw() {
    let app = Arc::new(spawn_app().await);
    let alice = app.funded(5000).await;
    let mut invoices = Vec::new();
    for _ in 0..10 {
        let shop = app.account().await;
        invoices.push(
            app.invoice(&shop, 1000).await["bolt11"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    let results = futures::future::join_all(invoices.iter().map(|b| app.pay(&alice, b))).await;
    let ok = results.iter().filter(|(s, _)| *s == 200).count();
    assert_eq!(ok, 5, "{results:?}");
    assert_eq!(app.balance(&alice).await, 0);
}

// =============================================================================
// faucets
// =============================================================================

#[tokio::test]
async fn ln_faucet_cooldown_per_ip_and_account() {
    let app = spawn_app().await;
    let (a, b, c) = (
        app.account().await,
        app.account().await,
        app.account().await,
    );
    let faucet =
        async |t: &str, ip: &str| app.req("POST", "/v1/faucet", Some(t), Some(ip), None).await;
    let (s, v) = faucet(&a, "10.0.0.1").await;
    assert_eq!((s, v["amount_sat"].as_i64()), (200, Some(100_000)));
    assert_eq!(app.balance(&a).await, 100_000);

    let (s, v) = faucet(&a, "10.0.0.2").await;
    assert_eq!(s, 429, "same account, other IP");
    assert!(v["detail"].as_str().unwrap().contains("claim again"));
    assert_eq!(
        faucet(&b, "10.0.0.1").await.0,
        429,
        "same IP, other account"
    );
    assert_eq!(faucet(&c, "10.0.0.3").await.0, 200, "fresh IP and account");
    assert_eq!(app.balance(&a).await, 100_000, "no double credit");
}

#[tokio::test]
async fn onchain_faucet() {
    let app = spawn_app().await;
    let claim = async |addr: &str, ip: &str| {
        app.req(
            "POST",
            "/api/faucet",
            None,
            Some(ip),
            Some(json!({ "address": addr })),
        )
        .await
    };

    let (s, v) = claim(VALID_ADDR, "10.1.0.1").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["amount_sat"], 10_000_000);
    let sends = app.mock.calls("sendtoaddress");
    assert_eq!(
        sends,
        vec![json!([VALID_ADDR, "0.10000000"])],
        "exact BTC string, no float rounding"
    );

    assert_eq!(
        claim(VALID_ADDR, "10.1.0.2").await.0,
        429,
        "same address, other IP"
    );
    assert_eq!(
        claim("bcrt1qother", "10.1.0.1").await.0,
        429,
        "same IP, other address"
    );

    // invalid addresses don't burn the cooldown slot
    let (s, v) = claim("bc1qmainnet", "10.1.0.3").await;
    assert_eq!(s, 400, "{v}");
    assert_eq!(claim("bcrt1qthird", "10.1.0.3").await.0, 200);

    // out of funds: 503, and the slot is released for a retry
    app.mock.broke.store(true, Ordering::SeqCst);
    let (s, v) = claim("bcrt1qfourth", "10.1.0.4").await;
    assert_eq!(s, 503, "{v}");
    app.mock.broke.store(false, Ordering::SeqCst);
    assert_eq!(claim("bcrt1qfourth", "10.1.0.4").await.0, 200);
}

// =============================================================================
// swaps
// =============================================================================

#[tokio::test]
async fn withdraw_sends_onchain() {
    let app = spawn_app().await;
    let t = app.funded(100_000).await;
    let mut ws = app.ws(&format!("token={t}")).await;
    assert_eq!(next(&mut ws).await["type"], "hello");

    let (s, v) = app
        .post(
            "/v1/withdraw",
            Some(&t),
            json!({ "address": VALID_ADDR, "amount_sat": 50_000 }),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let txid = v["txid"].as_str().unwrap();
    assert_eq!(
        app.mock.calls("sendtoaddress"),
        vec![json!([VALID_ADDR, "0.00050000"])]
    );
    assert_eq!(app.balance(&t).await, 50_000);
    let ledger = app.get("/v1/payments", Some(&t)).await.1;
    assert_eq!(ledger["payments"][0]["kind"], "withdraw");
    assert_eq!(ledger["payments"][0]["txid"], txid);

    let e = next(&mut ws).await;
    assert_eq!(e["type"], "withdrawal.sent");
    assert_eq!(e["txid"], txid);
    assert_eq!(e["amount_msat"], -50_000_000);
    assert_eq!(e["balance_msat"], 50_000_000);
}

#[tokio::test]
async fn withdraw_failure_refunds() {
    let app = spawn_app().await;
    let t = app.funded(100_000).await;
    let mut ws = app.ws(&format!("token={t}")).await;
    next(&mut ws).await;
    app.mock.broke.store(true, Ordering::SeqCst);

    let (s, _) = app
        .post(
            "/v1/withdraw",
            Some(&t),
            json!({ "address": VALID_ADDR, "amount_sat": 50_000 }),
        )
        .await;
    assert_eq!(s, 503);
    assert_eq!(app.balance(&t).await, 100_000, "refunded");
    let kinds: Vec<_> = app.get("/v1/payments", Some(&t)).await.1["payments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["kind"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(kinds, ["refund", "withdraw", "faucet"]);
    assert_eq!(next(&mut ws).await["type"], "withdrawal.refunded");
}

#[tokio::test]
async fn withdraw_validation() {
    let app = spawn_app().await;
    let t = app.funded(10_000).await;
    for (body, needle) in [
        (
            json!({ "address": "bc1qmainnet", "amount_sat": 5000 }),
            "Invalid regtest address",
        ),
        (
            json!({ "address": VALID_ADDR, "amount_sat": 999 }),
            "between 1000",
        ),
        (
            json!({ "address": VALID_ADDR, "amount_sat": 20_000 }),
            "Insufficient balance",
        ),
    ] {
        let (s, v) = app.post("/v1/withdraw", Some(&t), body).await;
        assert_eq!(s, 400, "{v}");
        assert!(v["detail"].as_str().unwrap().contains(needle), "{v}");
    }
    assert!(app.mock.calls("sendtoaddress").is_empty());
    assert_eq!(app.balance(&t).await, 10_000);
}

#[tokio::test]
async fn deposit_credited_once_after_confirmation() {
    let app = spawn_app().await;
    let t = app.account().await;
    let (s, d) = app.post("/v1/deposit", Some(&t), json!({})).await;
    assert_eq!(s, 200);
    let addr = d["address"].as_str().unwrap().to_string();
    assert_eq!(
        app.post("/v1/deposit", Some(&t), json!({})).await.1["address"],
        addr,
        "address is stable"
    );
    let mut ws = app.ws(&format!("token={t}")).await;
    next(&mut ws).await;

    let entry = |conf: i64, to: &str, vout: u64| json!({ "category": "receive", "address": to, "txid": "dd".repeat(32), "vout": vout, "amount": 0.0005, "confirmations": conf });
    *app.mock.wallet_txs.lock().unwrap() =
        vec![entry(0, &addr, 0), entry(3, "bcrt1qsomeoneelse", 1)];
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        app.balance(&t).await,
        0,
        "unconfirmed and unrelated receives aren't credited"
    );

    *app.mock.wallet_txs.lock().unwrap() =
        vec![entry(1, &addr, 0), entry(3, "bcrt1qsomeoneelse", 1)];
    let e = next(&mut ws).await;
    assert_eq!(e["type"], "deposit.confirmed");
    assert_eq!(e["amount_msat"], 50_000_000);
    assert_eq!(e["txid"], "dd".repeat(32));
    tokio::time::sleep(Duration::from_millis(300)).await; // several more watcher ticks
    assert_eq!(app.balance(&t).await, 50_000, "credited exactly once");
    silent(&mut ws).await;
}

// =============================================================================
// websocket
// =============================================================================

#[tokio::test]
async fn ws_account_stream() {
    let app = spawn_app().await;
    let (alice, bob, carol) = (
        app.funded(10_000).await,
        app.account().await,
        app.account().await,
    );
    let (mut wa, mut wb, mut wc) = (
        app.ws(&format!("token={alice}")).await,
        app.ws(&format!("token={bob}")).await,
        app.ws(&format!("token={carol}")).await,
    );
    let hello = next(&mut wa).await;
    assert_eq!(
        hello,
        json!({ "type": "hello", "subscription": "account", "balance_msat": 10_000_000 })
    );
    next(&mut wb).await;
    next(&mut wc).await;

    let inv = app.invoice(&bob, 2100).await;
    app.pay(&alice, inv["bolt11"].as_str().unwrap()).await;
    let paid = next(&mut wb).await;
    assert_eq!(paid["type"], "invoice.paid");
    assert_eq!(paid["payment_hash"], inv["payment_hash"]);
    assert_eq!(paid["amount_msat"], 2_100_000);
    assert_eq!(paid["balance_msat"], 2_100_000);
    assert_eq!(paid["memo"], "test");
    assert_eq!(paid["preimage"].as_str().unwrap().len(), 64);
    let settled = next(&mut wa).await;
    assert_eq!(settled["type"], "payment.settled");
    assert_eq!(settled["amount_msat"], -2_100_000);
    assert_eq!(settled["balance_msat"], 7_900_000);
    assert_eq!(settled["preimage"], paid["preimage"]);
    assert!(paid.get("account").is_none(), "account id never leaks");

    silent(&mut wc).await; // carol sees nothing of it

    wa.send(tungstenite::Message::Text("ping".into()))
        .await
        .unwrap();
    assert_eq!(next(&mut wa).await, json!({ "type": "pong" }));
}

#[tokio::test]
async fn ws_auth_header_works() {
    let app = spawn_app().await;
    let t = app.funded(42).await;
    let mut req = format!("{}/v1/ws", app.ws).into_client_request().unwrap();
    req.headers_mut()
        .insert("authorization", format!("Bearer {t}").parse().unwrap());
    let (mut ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    assert_eq!(next(&mut ws).await["balance_msat"], 42_000);
}

#[tokio::test]
async fn ws_invoice_watch() {
    let app = spawn_app().await;
    let (alice, bob) = (app.funded(10_000).await, app.account().await);
    let inv = app.invoice(&bob, 500).await;
    let hash = inv["payment_hash"].as_str().unwrap();
    let other = app.invoice(&bob, 1).await;

    let mut w = app.ws(&format!("payment_hash={hash}")).await;
    assert_eq!(
        next(&mut w).await,
        json!({ "type": "hello", "subscription": "invoice", "payment_hash": hash, "status": "pending" })
    );
    app.pay(&alice, other["bolt11"].as_str().unwrap()).await;
    silent(&mut w).await; // other invoices don't show up

    app.pay(&alice, inv["bolt11"].as_str().unwrap()).await;
    let e = next(&mut w).await;
    assert_eq!(e["type"], "invoice.paid");
    assert_eq!(e["amount_msat"], 500_000);
    assert!(
        e.get("preimage").is_none(),
        "public watchers never get the preimage"
    );
    assert!(e.get("balance_msat").is_none(), "or the balance");

    // late subscriber: told immediately
    let mut late = app
        .ws(&format!("payment_hash={}", hash.to_uppercase()))
        .await;
    assert_eq!(next(&mut late).await["status"], "paid");
    assert_eq!(next(&mut late).await["type"], "invoice.paid");

    let mut unknown = app.ws(&format!("payment_hash={}", "0".repeat(64))).await;
    assert_eq!(next(&mut unknown).await["type"], "error");
    // expired invoices report as such
    let exp = app.invoice(&bob, 1).await;
    app.expire(exp["payment_hash"].as_str().unwrap());
    let mut w = app
        .ws(&format!(
            "payment_hash={}",
            exp["payment_hash"].as_str().unwrap()
        ))
        .await;
    assert_eq!(next(&mut w).await["status"], "expired");
}

#[tokio::test]
async fn ws_rejects_bad_requests() {
    let app = spawn_app().await;
    assert_eq!(app.ws_status("").await, 401);
    assert_eq!(app.ws_status("payment_hash=nothex").await, 400);
    assert_eq!(app.ws_status("token=short").await, 401);
    assert_eq!(
        app.get("/v1/ws?token=x", None).await.0,
        400,
        "plain HTTP, not an upgrade"
    );
}

// =============================================================================
// routing, docs, website API
// =============================================================================

async fn get_host(app: &TestApp, host: &str, path: &str) -> (u16, String, String) {
    let r = app
        .http
        .get(format!("{}{path}", app.base))
        .header("host", host)
        .send()
        .await
        .unwrap();
    let ct = r
        .headers()
        .get("content-type")
        .map(|v| v.to_str().unwrap().to_string())
        .unwrap_or_default();
    (r.status().as_u16(), ct, r.text().await.unwrap())
}

#[tokio::test]
async fn host_routing_and_docs() {
    let app = spawn_app().await;
    let api = "api.regtest.600.wtf";

    let (s, ct, body) = get_host(&app, api, "/").await;
    assert_eq!(s, 200);
    assert!(ct.starts_with("text/html"));
    assert!(body.contains("api<span>.regtest.600.wtf"));
    let (s, _, body) = get_host(&app, api, "/docs").await;
    assert_eq!(s, 200);
    assert!(body.contains("SwaggerUIBundle") && body.contains("/openapi.json"));
    let (s, ct, _) = get_host(&app, api, "/wallet").await;
    assert_eq!(
        (s, ct.as_str()),
        (404, "application/json"),
        "SPA isn't served on the api host"
    );
    assert_eq!(
        get_host(&app, api, "/api/info").await.0,
        404,
        "website API isn't exposed there"
    );
    assert_eq!(get_host(&app, api, "/v1/node").await.0, 200);

    let (s, _, body) = get_host(&app, "regtest.600.wtf", "/wallet").await;
    assert_eq!(s, 200);
    assert!(
        body.contains("<title>spa</title>"),
        "SPA fallback on the main host"
    );
    assert_eq!(app.get("/v1/does-not-exist", None).await.0, 404);

    let (s, ct, body) = get_host(&app, api, "/openapi.json").await;
    assert_eq!((s, ct.as_str()), (200, "application/json"));
    let spec: Value = serde_json::from_str(&body).unwrap();
    assert!(spec["paths"]["/v1/payments"]["post"].is_object());
    assert_eq!(
        spec["components"]["schemas"]["Invoice"]["properties"]["status"]["$ref"],
        "#/components/schemas/InvoiceStatus"
    );
}

#[tokio::test]
async fn cors_is_open_on_v1() {
    let app = spawn_app().await;
    let r = app
        .http
        .request(reqwest::Method::OPTIONS, format!("{}/v1/balance", app.base))
        .header("origin", "https://shop.example")
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "authorization")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["access-control-allow-origin"], "*");
}

#[tokio::test]
async fn website_ln_api_compat() {
    // the SolidJS wallet uses /api/ln/*; same ledger as /v1
    let app = spawn_app().await;
    let (alice, bob) = (app.funded(1000).await, app.account().await);
    let (s, inv) = app
        .post(
            "/api/ln/invoice",
            Some(&bob),
            json!({ "amount_sat": 100, "memo": "web" }),
        )
        .await;
    assert_eq!(s, 200);
    let hash = inv["payment_hash"].as_str().unwrap();
    let w = app.get("/api/ln/wallet", Some(&bob)).await.1;
    assert_eq!(w["pending_invoices"][0]["payment_hash"], hash);
    assert_eq!(
        app.get(&format!("/api/ln/invoice/{hash}"), None).await.1["status"],
        "pending"
    );
    // paid through the public API
    assert_eq!(
        app.pay(&alice, inv["bolt11"].as_str().unwrap()).await.0,
        200
    );
    assert_eq!(
        app.get(&format!("/api/ln/invoice/{hash}"), None).await.1["status"],
        "paid"
    );
    let w = app.get("/api/ln/wallet", Some(&bob)).await.1;
    assert_eq!(w["balance_msat"], 100_000);
    assert_eq!(w["pending_invoices"], json!([]));
    assert_eq!(w["payments"][0]["memo"], "web");
}

#[tokio::test]
async fn config_endpoint() {
    let app = spawn_app().await;
    let c = app.get("/api/config", None).await.1;
    assert_eq!(c["electrum_ws"], "ws://electrum.test");
    assert_eq!(c["faucet_sat"], 10_000_000);
    assert_eq!(c["ln_node"], app.st.node.pubkey.to_string());
}

// =============================================================================
// explorer (bitcoind RPC)
// =============================================================================

#[tokio::test]
async fn explorer_endpoints() {
    let app = spawn_app().await;

    let info = app.get("/api/info", None).await.1;
    assert_eq!(info["height"], TIP);
    assert_eq!(info["tip_hash"], block_hash(TIP));
    assert_eq!(info["mempool_txs"], 2);
    assert_eq!(info["mempool_fees"], 564);
    assert_eq!(info["faucet"]["trusted"], 750_000_000_000_i64);

    let blocks = app.get("/api/blocks?limit=3", None).await.1;
    let heights: Vec<_> = blocks["blocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["height"].as_u64().unwrap())
        .collect();
    assert_eq!(heights, [200, 199, 198]);
    let blocks = app.get("/api/blocks?start=1&limit=10", None).await.1;
    assert_eq!(
        blocks["blocks"].as_array().unwrap().len(),
        2,
        "clamped at genesis"
    );
    assert_eq!(
        app.get("/api/blocks?limit=500", None).await.1["blocks"]
            .as_array()
            .unwrap()
            .len(),
        50,
        "limit capped"
    );

    let b = app.get("/api/block/200", None).await.1;
    assert_eq!(b["hash"], block_hash(TIP));
    assert_eq!(b["tx_count"], 2);
    assert_eq!(b["reward"], 5_000_000_000_i64);
    assert_eq!(b["txs"][0]["coinbase"], true);
    assert_eq!(b["txs"][1]["fee"], 282);
    assert_eq!(
        app.get(&format!("/api/block/{}", block_hash(5)), None)
            .await
            .1["height"],
        5
    );
    assert_eq!(app.get("/api/block/999", None).await.0, 404);
    assert_eq!(app.get("/api/block/notablock", None).await.0, 400);

    let tx = app.get(&format!("/api/tx/{KNOWN_TX}"), None).await.1;
    assert_eq!(tx["height"], TIP);
    assert_eq!(tx["fee"], 282);
    assert_eq!(tx["vin"][0]["value"], 100_000_000);
    assert_eq!(tx["vin"][0]["address"], VALID_ADDR);
    assert_eq!(
        tx["vout"][1]["value"], 89_999_718,
        "8-decimal BTC -> sats without float error"
    );
    assert_eq!(tx["vout"][2]["type"], "nulldata");
    assert_eq!(tx["vout"][2]["asm"], "OP_RETURN 363030");
    assert_eq!(
        app.get(&format!("/api/tx/{}", "ee".repeat(32)), None)
            .await
            .0,
        404
    );
    assert_eq!(app.get("/api/tx/xyz", None).await.0, 400);

    let mempool = app.get("/api/mempool", None).await.1;
    assert_eq!(mempool["count"], 2);
    assert_eq!(mempool["txs"][0]["txid"], "bb02", "newest first");

    let search = async |q: &str| app.get(&format!("/api/search/{q}"), None).await;
    assert_eq!(
        search("150").await.1,
        json!({ "type": "block", "id": "150" })
    );
    assert_eq!(search(&block_hash(7)).await.1["type"], "block");
    assert_eq!(
        search(KNOWN_TX).await.1,
        json!({ "type": "tx", "id": KNOWN_TX })
    );
    assert_eq!(search(VALID_ADDR).await.1["type"], "address");
    assert_eq!(search("9999").await.0, 404);
    assert_eq!(search("hello").await.0, 404);
}

#[tokio::test]
async fn lightning_keeps_working_without_bitcoind() {
    let app = spawn_app_with(Some("http://127.0.0.1:9")).await;
    assert_eq!(app.get("/healthz", None).await.0, 503);
    assert_eq!(app.get("/api/info", None).await.0, 502);
    // readiness probe target and the whole LN API still work
    assert_eq!(app.get("/v1/node", None).await.0, 200);
    let (alice, bob) = (app.funded(1000).await, app.account().await);
    let inv = app.invoice(&bob, 10).await;
    assert_eq!(
        app.pay(&alice, inv["bolt11"].as_str().unwrap()).await.0,
        200
    );
    // on-chain bits fail cleanly
    let (s, v) = app
        .post(
            "/v1/withdraw",
            Some(&alice),
            json!({ "address": VALID_ADDR, "amount_sat": 1000 }),
        )
        .await;
    assert_eq!(s, 502, "{v}");
    assert_eq!(app.balance(&alice).await, 990, "nothing debited");
}

// =============================================================================
// units
// =============================================================================

#[test]
fn client_ip_resolution() {
    use axum::http::HeaderMap;
    let peer: SocketAddr = "192.0.2.1:5555".parse().unwrap();
    let h = |pairs: &[(&'static str, &str)]| {
        let mut m = HeaderMap::new();
        for (k, v) in pairs {
            m.insert(*k, v.parse().unwrap());
        }
        m
    };
    assert_eq!(client_ip(&h(&[]), peer), "192.0.2.1");
    assert_eq!(client_ip(&h(&[("x-real-ip", "1.2.3.4")]), peer), "1.2.3.4");
    assert_eq!(
        client_ip(&h(&[("x-forwarded-for", "6.6.6.6, 5.5.5.5")]), peer),
        "5.5.5.5",
        "last hop, not the spoofable first"
    );
    assert_eq!(
        client_ip(
            &h(&[("x-real-ip", "1.2.3.4"), ("x-forwarded-for", "5.5.5.5")]),
            peer
        ),
        "1.2.3.4"
    );
    assert_eq!(client_ip(&h(&[("x-real-ip", " ")]), peer), "192.0.2.1");
}

#[test]
fn event_public_view_hides_secrets() {
    let e = events::Event::new("acct", "invoice.paid", -5, "m", 99)
        .hash("h")
        .preimage("p");
    let v = e.public();
    assert_eq!(v["amount_msat"], 5);
    assert!(v.get("preimage").is_none() && v.get("balance_msat").is_none());
    let full = serde_json::to_value(&e).unwrap();
    assert_eq!(full["preimage"], "p");
    assert!(full.get("account").is_none());
}
