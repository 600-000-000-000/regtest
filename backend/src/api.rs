//! Public Lightning API (api.regtest.600.wtf/v1). Same ledger as the website,
//! plus a WebSocket fed by the internal event bus.

use std::sync::Arc;
use std::time::Duration;

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::Next;
use axum::response::{Html, IntoResponse, Response};
use bitcoin::secp256k1::rand::{RngCore, thread_rng};
use rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use crate::AppState;
use crate::db::now;
use crate::error::{ApiError, AppResult};
use crate::ln::{account_from_token, account_id, balance, ensure_account};

const DOCS: &str = include_str!("api_docs.html");
const SWAGGER: &str = include_str!("swagger.html");
const OPENAPI: &str = include_str!("openapi.yaml");

/// On the api.* host, serve the docs at `/` and keep the SPA away.
pub async fn api_host(req: Request, next: Next) -> Response {
    let is_api_host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .is_some_and(|h| h.starts_with("api."));
    if is_api_host {
        let path = req.uri().path();
        if path == "/" {
            return Html(DOCS).into_response();
        }
        if !path.starts_with("/v1") && !matches!(path, "/healthz" | "/docs" | "/openapi.yaml") {
            return ApiError::not_found("Not found, see / for the API docs").into_response();
        }
    }
    next.run(req).await
}

pub async fn docs() -> Html<&'static str> {
    Html(DOCS)
}

/// Swagger UI at /docs.
pub async fn swagger() -> Html<&'static str> {
    Html(SWAGGER)
}

pub async fn openapi() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/yaml; charset=utf-8"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        OPENAPI,
    )
}

/// A fresh random API token. Nothing is stored until it's first used.
pub async fn create_account() -> Json<Value> {
    let mut raw = [0u8; 32];
    thread_rng().fill_bytes(&mut raw);
    let token = hex::encode(raw);
    Json(json!({
        "token": token,
        "note": "Keep this secret. Send it as `Authorization: Bearer <token>`. It can't be recovered.",
    }))
}

pub async fn get_balance(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Json<Value>> {
    let id = account_id(&headers)?;
    let conn = st.db.conn();
    ensure_account(&conn, &id)?;
    let msat = balance(&conn, &id)?;
    Ok(Json(
        json!({ "balance_msat": msat, "balance_sat": msat / 1000 }),
    ))
}

#[derive(Deserialize)]
pub struct ListQuery {
    status: Option<String>,
    limit: Option<u32>,
    offset: Option<u32>,
}

fn invoice_row(r: &rusqlite::Row<'_>, owner: bool) -> rusqlite::Result<Value> {
    let status: String = r.get("status")?;
    let expires: i64 = r.get("expires")?;
    let status = if status == "pending" && expires <= now() {
        "expired".into()
    } else {
        status
    };
    let mut v = json!({
        "payment_hash": r.get::<_, String>("payment_hash")?,
        "bolt11": r.get::<_, String>("bolt11")?,
        "amount_msat": r.get::<_, i64>("amount_msat")?,
        "memo": r.get::<_, String>("memo")?,
        "status": status,
        "created": r.get::<_, i64>("created")?,
        "expires": expires,
        "paid_at": r.get::<_, Option<i64>>("paid_at")?,
    });
    if owner && status == "paid" {
        v["preimage"] = json!(r.get::<_, String>("preimage")?);
    }
    Ok(v)
}

pub async fn list_invoices(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<Value>> {
    let id = account_id(&headers)?;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0);
    let t = now();
    // status filter: pending (unexpired) | paid | expired | all
    let filter = match q.status.as_deref().unwrap_or("all") {
        "pending" => "AND status = 'pending' AND expires > ?2",
        "paid" => "AND status = 'paid' AND ?2 = ?2",
        "expired" => "AND status = 'pending' AND expires <= ?2",
        "all" => "AND ?2 = ?2",
        _ => {
            return Err(ApiError::bad_request(
                "status must be pending|paid|expired|all",
            ));
        }
    };
    let conn = st.db.conn();
    let mut stmt = conn.prepare(&format!(
        "SELECT * FROM ln_invoices WHERE account = ?1 {filter} ORDER BY created DESC LIMIT ?3 OFFSET ?4"
    ))?;
    let list: Vec<Value> = stmt
        .query_map(params![id, t, limit, offset], |r| invoice_row(r, true))?
        .collect::<Result<_, _>>()?;
    Ok(Json(json!({ "invoices": list })))
}

/// Anyone can check an invoice by hash; the owner also gets the preimage.
pub async fn get_invoice(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(hash): Path<String>,
) -> AppResult<Json<Value>> {
    let caller = account_id(&headers).ok();
    let conn = st.db.conn();
    let v = conn
        .query_row(
            "SELECT * FROM ln_invoices WHERE payment_hash = ?1",
            [hash.to_lowercase()],
            |r| {
                let owner = caller.as_deref() == Some(r.get::<_, String>("account")?.as_str());
                invoice_row(r, owner)
            },
        )
        .optional()?
        .ok_or_else(|| ApiError::not_found("Unknown invoice"))?;
    Ok(Json(v))
}

pub async fn list_payments(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<ListQuery>,
) -> AppResult<Json<Value>> {
    let id = account_id(&headers)?;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0);
    let conn = st.db.conn();
    let mut stmt = conn.prepare(
        "SELECT id, amount_msat, kind, memo, ref, ts FROM ln_payments WHERE account = ?1
         ORDER BY id DESC LIMIT ?2 OFFSET ?3",
    )?;
    let list: Vec<Value> = stmt
        .query_map(params![id, limit, offset], |r| {
            let kind: String = r.get(2)?;
            let reference: Option<String> = r.get(4)?;
            let (hash, txid) = match kind.as_str() {
                "invoice" => (reference, None),
                _ => (None, reference),
            };
            Ok(json!({
                "id": r.get::<_, i64>(0)?,
                "amount_msat": r.get::<_, i64>(1)?,
                "kind": kind,
                "memo": r.get::<_, String>(3)?,
                "payment_hash": hash,
                "txid": txid,
                "ts": r.get::<_, i64>(5)?,
            }))
        })?
        .collect::<Result<_, _>>()?;
    Ok(Json(json!({ "payments": list })))
}

// ---- websocket ------------------------------------------------------------------

#[derive(Deserialize)]
pub struct WsQuery {
    token: Option<String>,
    payment_hash: Option<String>,
}

enum Sub {
    /// All events of one account (full detail).
    Account(String),
    /// One invoice, unauthenticated (no preimage).
    Invoice(String),
}

pub async fn ws(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<WsQuery>,
    upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let sub = if let Some(t) = q.token.as_deref() {
        Sub::Account(account_from_token(t)?)
    } else if let Ok(id) = account_id(&headers) {
        Sub::Account(id)
    } else if let Some(h) = q.payment_hash {
        let h = h.to_lowercase();
        if h.len() != 64 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ApiError::bad_request("Invalid payment_hash"));
        }
        Sub::Invoice(h)
    } else {
        return Err(ApiError::new(
            401,
            "Pass ?token=<api token> (or Authorization header) or ?payment_hash=<hash>",
        ));
    };
    Ok(upgrade
        .on_upgrade(move |socket| stream(st, socket, sub))
        .into_response())
}

async fn send(socket: &mut WebSocket, v: Value) -> bool {
    socket
        .send(Message::Text(v.to_string().into()))
        .await
        .is_ok()
}

async fn stream(st: Arc<AppState>, mut socket: WebSocket, sub: Sub) {
    // Subscribe before checking current state so nothing slips in between.
    let mut rx = st.events.subscribe();

    match &sub {
        Sub::Account(id) => {
            let bal = {
                let conn = st.db.conn();
                balance(&conn, id).unwrap_or(0)
            };
            if !send(
                &mut socket,
                json!({ "type": "hello", "subscription": "account", "balance_msat": bal }),
            )
            .await
            {
                return;
            }
        }
        Sub::Invoice(hash) => {
            let row: Option<(String, i64, i64, String, Option<i64>)> = st
                .db
                .conn()
                .query_row(
                    "SELECT status, expires, amount_msat, memo, paid_at FROM ln_invoices WHERE payment_hash = ?1",
                    [hash],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
                )
                .optional()
                .ok()
                .flatten();
            let Some((status, expires, amount, memo, paid_at)) = row else {
                let _ = send(
                    &mut socket,
                    json!({ "type": "error", "detail": "Unknown invoice" }),
                )
                .await;
                return;
            };
            let status = if status == "pending" && expires <= now() {
                "expired"
            } else {
                status.as_str()
            };
            if !send(
                &mut socket,
                json!({ "type": "hello", "subscription": "invoice", "payment_hash": hash, "status": status }),
            )
            .await
            {
                return;
            }
            if status == "paid" {
                let _ = send(
                    &mut socket,
                    json!({ "type": "invoice.paid", "payment_hash": hash, "amount_msat": amount, "memo": memo, "ts": paid_at }),
                )
                .await;
            }
        }
    }

    let mut ping = tokio::time::interval(Duration::from_secs(30));
    ping.tick().await;
    loop {
        tokio::select! {
            ev = rx.recv() => match ev {
                Ok(e) => {
                    let out = match &sub {
                        Sub::Account(id) if &e.account == id => serde_json::to_value(&e).ok(),
                        Sub::Invoice(h) if e.kind == "invoice.paid" && e.payment_hash.as_ref() == Some(h) => Some(e.public()),
                        _ => None,
                    };
                    if let Some(v) = out && !send(&mut socket, v).await {
                        return;
                    }
                }
                Err(RecvError::Lagged(n)) => {
                    if !send(&mut socket, json!({ "type": "lagged", "missed": n })).await {
                        return;
                    }
                }
                Err(RecvError::Closed) => return,
            },
            msg = socket.recv() => match msg {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => return,
                Some(Ok(Message::Text(t)))
                    if t.trim() == "ping" && !send(&mut socket, json!({ "type": "pong" })).await =>
                {
                    return;
                }
                _ => {}
            },
            _ = ping.tick() => {
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    return;
                }
            }
        }
    }
}

pub async fn not_found() -> (StatusCode, Json<Value>) {
    (
        StatusCode::NOT_FOUND,
        Json(json!({ "detail": "Unknown endpoint, see https://api.regtest.600.wtf/" })),
    )
}
