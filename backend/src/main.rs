mod api;
mod db;
mod error;
mod events;
mod explorer;
mod faucet;
mod ln;
mod manifest;
mod rpc;
mod schema;
#[cfg(test)]
mod tests;

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::{get, post};
use serde_json::{Value, json};
use tower_http::cors::{Any, CorsLayer};
use tower_http::services::{ServeDir, ServeFile};
use tower_http::trace::TraceLayer;

use db::Db;
use rpc::{Rpc, RpcError};

pub struct Config {
    pub faucet_sat: u64,
    pub ln_faucet_sat: u64,
    pub faucet_cooldown: i64,
    pub faucet_hourly_limit: i64,
    pub electrum_ws: String,
    pub block_interval: u64,
}

pub struct AppState {
    pub rpc: Rpc,
    pub db: Db,
    pub node: ln::Node,
    pub cfg: Config,
    pub events: events::Bus,
}

fn env(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_string())
}

fn env_num<T: std::str::FromStr>(key: &str, default: T) -> T {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// Client IP as seen by the closest reverse proxy (Traefik sets X-Real-Ip and
/// strips client-supplied forwarding headers unless the client is trusted).
pub fn client_ip(headers: &HeaderMap, peer: SocketAddr) -> String {
    let header = |k: &str| headers.get(k).and_then(|v| v.to_str().ok()).map(str::trim);
    header("x-real-ip")
        .filter(|v| !v.is_empty())
        .map(str::to_string)
        .or_else(|| {
            header("x-forwarded-for")
                .and_then(|v| v.rsplit(',').next())
                .map(|v| v.trim().to_string())
        })
        .unwrap_or_else(|| peer.ip().to_string())
}

async fn config(State(st): State<Arc<AppState>>) -> Json<Value> {
    Json(json!({
        "network": "regtest",
        "electrum_ws": st.cfg.electrum_ws,
        "faucet_sat": st.cfg.faucet_sat,
        "ln_faucet_sat": st.cfg.ln_faucet_sat,
        "faucet_cooldown": st.cfg.faucet_cooldown,
        "block_interval": st.cfg.block_interval,
        "ln_node": st.node.pubkey.to_string(),
        "ln_alias": ln::NODE_ALIAS,
    }))
}

async fn health(State(st): State<Arc<AppState>>) -> (axum::http::StatusCode, &'static str) {
    match st.rpc.call::<u64>("getblockcount", json!([])).await {
        Ok(_) => (axum::http::StatusCode::OK, "ok"),
        Err(_) => (
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "bitcoind unreachable",
        ),
    }
}

/// Make sure the faucet wallet exists and is loaded; optionally mine the
/// first 101 blocks to it on a fresh chain so coinbase outputs mature.
async fn bootstrap(rpc: &Rpc, mine: bool) -> Result<(), RpcError> {
    match rpc
        .call::<Value>("loadwallet", json!([rpc.wallet_name()]))
        .await
    {
        Ok(_) => tracing::info!("loaded wallet {}", rpc.wallet_name()),
        Err(RpcError::Rpc { code: -35, .. }) => {} // already loaded
        Err(RpcError::Rpc { code: -18, .. }) => {
            rpc.call::<Value>("createwallet", json!([rpc.wallet_name()]))
                .await?;
            tracing::info!("created wallet {}", rpc.wallet_name());
        }
        Err(e) => return Err(e),
    }
    if mine {
        let b: Value = rpc.wallet("getbalances", json!([])).await?;
        let mine_total = ["trusted", "untrusted_pending", "immature"]
            .iter()
            .filter_map(|k| rpc::sats(&b["mine"][k]))
            .sum::<i64>();
        if mine_total == 0 {
            let addr: String = rpc
                .wallet("getnewaddress", json!(["mining", "bech32"]))
                .await?;
            let mut n = 101;
            if let Some(hash) = manifest::mine_if_fresh(rpc, &addr).await? {
                tracing::info!("mined the 600.wtf manifest into block 1 ({hash})");
                n -= 1;
            }
            tracing::info!("bootstrapping: mining {n} blocks to {addr}");
            rpc.call::<Value>("generatetoaddress", json!([n, addr]))
                .await?;
        }
    }
    Ok(())
}

/// The whole HTTP surface: website API, public /v1 API, docs and the SPA.
pub fn router(state: Arc<AppState>, static_dir: &std::path::Path) -> Router {
    let api = Router::new()
        .route("/config", get(config))
        .route("/info", get(explorer::info))
        .route("/blocks", get(explorer::blocks))
        .route("/block/{id}", get(explorer::block))
        .route("/tx/{txid}", get(explorer::tx))
        .route("/mempool", get(explorer::mempool))
        .route("/search/{q}", get(explorer::search))
        .route("/manifest", get(manifest::get))
        .route("/faucet", post(faucet::claim))
        .route("/ln/node", get(ln::node_info))
        .route("/ln/wallet", get(ln::wallet))
        .route("/ln/invoice", post(ln::create_invoice))
        .route("/ln/invoice/{hash}", get(ln::invoice_status))
        .route("/ln/decode", post(ln::decode))
        .route("/ln/pay", post(ln::pay))
        .route("/ln/faucet", post(ln::faucet))
        .route("/ln/withdraw", post(ln::withdraw))
        .route("/ln/deposit", post(ln::deposit_address));

    // Public Lightning API: api.regtest.600.wtf/v1 (also reachable on the main host).
    let v1 = Router::new()
        .route("/accounts", post(api::create_account))
        .route("/node", get(ln::node_info))
        .route("/balance", get(api::get_balance))
        .route(
            "/invoices",
            post(ln::create_invoice).get(api::list_invoices),
        )
        .route("/invoices/decode", post(ln::decode))
        .route("/invoices/{hash}", get(api::get_invoice))
        .route("/payments", post(ln::pay).get(api::list_payments))
        .route("/faucet", post(ln::faucet))
        .route("/withdraw", post(ln::withdraw))
        .route("/deposit", post(ln::deposit_address))
        .route("/ws", get(api::ws))
        .route("/", get(api::docs))
        .fallback(api::not_found)
        .layer(
            CorsLayer::new()
                .allow_origin(Any)
                .allow_methods(Any)
                .allow_headers(Any),
        );

    let spa = ServeDir::new(static_dir).fallback(ServeFile::new(static_dir.join("index.html")));
    Router::new()
        .nest("/api", api)
        .nest("/v1", v1)
        .route("/healthz", get(health))
        .route("/docs", get(api::swagger))
        .route("/openapi.json", get(api::openapi))
        .fallback_service(spa)
        .layer(axum::middleware::from_fn(api::api_host))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

#[tokio::main]
async fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "regtest_600_wtf=info,tower_http=warn".into()),
        )
        .init();

    let rpc = Rpc::new(
        env("BITCOIND_URL", "http://127.0.0.1:18443"),
        env("BITCOIND_USER", "regtest"),
        env("BITCOIND_PASS", "regtest"),
        env("FAUCET_WALLET", "faucet"),
    );
    let db =
        Db::open(&PathBuf::from(env("DB_PATH", "/data/regtest.sqlite"))).expect("open database");
    let node = ln::Node::load(&db).expect("load ln node key");
    let cfg = Config {
        faucet_sat: env_num("FAUCET_SAT", 10_000_000),
        ln_faucet_sat: env_num("LN_FAUCET_SAT", 100_000),
        faucet_cooldown: env_num("FAUCET_COOLDOWN_SECS", 600),
        faucet_hourly_limit: env_num("FAUCET_HOURLY_LIMIT", 300),
        electrum_ws: env("ELECTRUM_WS", "wss://electrum.regtest.600.wtf"),
        block_interval: env_num("BLOCK_INTERVAL_SECS", 600),
    };
    let bootstrap_mine = env("BOOTSTRAP_MINE", "true") == "true";
    let static_dir = PathBuf::from(env("STATIC_DIR", "/app/static"));
    let port: u16 = env_num("PORT", 8000);

    let state = Arc::new(AppState {
        rpc,
        db,
        node,
        cfg,
        events: events::Bus::new(),
    });
    // bitcoind may still be starting; retry in the background so the
    // Lightning API stays up regardless.
    let boot_rpc = state.rpc.clone();
    tokio::spawn(async move {
        let mut delay = 1;
        while let Err(e) = bootstrap(&boot_rpc, bootstrap_mine).await {
            tracing::warn!("bootstrap failed ({e}), retrying in {delay}s");
            tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            delay = (delay * 2).min(30);
        }
    });
    tokio::spawn(ln::deposit_watcher(
        state.clone(),
        std::time::Duration::from_secs(15),
    ));

    let app = router(state, &static_dir);

    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .expect("bind");
    tracing::info!("listening on :{port}");
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .expect("server");
}
