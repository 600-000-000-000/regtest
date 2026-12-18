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
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use crate::AppState;
use crate::db::now;
use crate::error::{ApiError, AppResult};
use crate::events::Event;
use crate::ln::{account_from_token, account_id, balance, ensure_account};
use crate::schema::{
    ApiDoc, Balance, ErrorBody, Invoice, InvoiceFilter, InvoiceList, InvoiceListQuery,
    InvoiceStatus, LedgerEntry, LedgerKind, PageQuery, PaymentList, TokenResponse, WsQuery,
};
use utoipa::OpenApi;

const DOCS: &str = include_str!("api_docs.html");
const SWAGGER: &str = include_str!("swagger.html");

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
        if !path.starts_with("/v1") && !matches!(path, "/healthz" | "/docs" | "/openapi.json") {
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

/// Generated OpenAPI document (`/openapi.json`).
pub async fn openapi() -> impl IntoResponse {
    let spec = ApiDoc::openapi().to_pretty_json().unwrap_or_default();
    (
        [
            (header::CONTENT_TYPE, "application/json"),
            (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        ],
        spec,
    )
}

/// Create an API token
///
/// Returns 32 random bytes as hex. Nothing is stored until the token is first used, and lost tokens
/// can't be recovered.
#[utoipa::path(post, path = "/v1/accounts", tag = "account", security(()),
    responses((status = 200, body = TokenResponse)))]
pub async fn create_account() -> Json<TokenResponse> {
    let mut raw = [0u8; 32];
    thread_rng().fill_bytes(&mut raw);
    Json(TokenResponse {
        token: hex::encode(raw),
        note: "Keep this secret. Send it as `Authorization: Bearer <token>`. It can't be recovered.",
    })
}

/// Account balance
#[utoipa::path(get, path = "/v1/balance", tag = "account", security(("bearer" = [])),
    responses(
        (status = 200, body = Balance),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
    ))]
pub async fn get_balance(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
) -> AppResult<Json<Balance>> {
    let id = account_id(&headers)?;
    let conn = st.db.conn();
    ensure_account(&conn, &id)?;
    let msat = balance(&conn, &id)?;
    Ok(Json(Balance {
        balance_msat: msat,
        balance_sat: msat / 1000,
    }))
}

fn invoice_row(r: &rusqlite::Row<'_>, owner: bool) -> rusqlite::Result<Invoice> {
    let stored: String = r.get("status")?;
    let expires: i64 = r.get("expires")?;
    let status = match stored.as_str() {
        "paid" => InvoiceStatus::Paid,
        _ if expires <= now() => InvoiceStatus::Expired,
        _ => InvoiceStatus::Pending,
    };
    let preimage = if owner && status == InvoiceStatus::Paid {
        Some(r.get("preimage")?)
    } else {
        None
    };
    Ok(Invoice {
        payment_hash: r.get("payment_hash")?,
        bolt11: r.get("bolt11")?,
        amount_msat: r.get("amount_msat")?,
        memo: r.get("memo")?,
        status,
        created: r.get("created")?,
        expires,
        paid_at: r.get("paid_at")?,
        preimage,
    })
}

/// List your invoices
///
/// Newest first. Paid invoices include the preimage.
#[utoipa::path(get, path = "/v1/invoices", tag = "invoices", security(("bearer" = [])),
    params(InvoiceListQuery),
    responses(
        (status = 200, body = InvoiceList),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
    ))]
pub async fn list_invoices(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<InvoiceListQuery>,
) -> AppResult<Json<InvoiceList>> {
    let id = account_id(&headers)?;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0);
    let filter = match q.status.unwrap_or_default() {
        InvoiceFilter::Pending => "AND status = 'pending' AND expires > ?2",
        InvoiceFilter::Paid => "AND status = 'paid' AND ?2 = ?2",
        InvoiceFilter::Expired => "AND status = 'pending' AND expires <= ?2",
        InvoiceFilter::All => "AND ?2 = ?2",
    };
    let conn = st.db.conn();
    let mut stmt = conn.prepare(&format!(
        "SELECT * FROM ln_invoices WHERE account = ?1 {filter} ORDER BY created DESC, rowid DESC LIMIT ?3 OFFSET ?4"
    ))?;
    let invoices = stmt
        .query_map(params![id, now(), limit, offset], |r| invoice_row(r, true))?
        .collect::<Result<_, _>>()?;
    Ok(Json(InvoiceList { invoices }))
}

/// Check an invoice
///
/// Anyone can check status by payment hash. If the bearer token owns the invoice and it's paid,
/// `preimage` is included.
#[utoipa::path(get, path = "/v1/invoices/{payment_hash}", tag = "invoices",
    security((), ("bearer" = [])),
    params(("payment_hash" = String, Path, description = "64 hex chars")),
    responses(
        (status = 200, body = Invoice),
        (status = 404, body = ErrorBody, description = "Unknown invoice"),
    ))]
pub async fn get_invoice(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(payment_hash): Path<String>,
) -> AppResult<Json<Invoice>> {
    let caller = account_id(&headers).ok();
    let conn = st.db.conn();
    let inv = conn
        .query_row(
            "SELECT * FROM ln_invoices WHERE payment_hash = ?1",
            [payment_hash.to_lowercase()],
            |r| {
                let owner = caller.as_deref() == Some(r.get::<_, String>("account")?.as_str());
                invoice_row(r, owner)
            },
        )
        .optional()?
        .ok_or_else(|| ApiError::not_found("Unknown invoice"))?;
    Ok(Json(inv))
}

/// Ledger history
///
/// Every credit (+) and debit (−) on the account, newest first.
#[utoipa::path(get, path = "/v1/payments", tag = "payments", security(("bearer" = [])),
    params(PageQuery),
    responses(
        (status = 200, body = PaymentList),
        (status = 401, body = ErrorBody, description = "Missing or invalid token"),
    ))]
pub async fn list_payments(
    State(st): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(q): Query<PageQuery>,
) -> AppResult<Json<PaymentList>> {
    let id = account_id(&headers)?;
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let offset = q.offset.unwrap_or(0);
    let conn = st.db.conn();
    let mut stmt = conn.prepare(
        "SELECT id, amount_msat, kind, memo, ref, ts FROM ln_payments WHERE account = ?1
         ORDER BY id DESC LIMIT ?2 OFFSET ?3",
    )?;
    let payments = stmt
        .query_map(params![id, limit, offset], |r| {
            let kind: String = r.get(2)?;
            let reference: Option<String> = r.get(4)?;
            let kind = match kind.as_str() {
                "invoice" => LedgerKind::Invoice,
                "faucet" => LedgerKind::Faucet,
                "deposit" => LedgerKind::Deposit,
                "withdraw" => LedgerKind::Withdraw,
                _ => LedgerKind::Refund,
            };
            let (payment_hash, txid) = match kind {
                LedgerKind::Invoice => (reference, None),
                _ => (None, reference),
            };
            Ok(LedgerEntry {
                id: r.get(0)?,
                amount_msat: r.get(1)?,
                kind,
                memo: r.get(3)?,
                payment_hash,
                txid,
                ts: r.get(5)?,
            })
        })?
        .collect::<Result<_, _>>()?;
    Ok(Json(PaymentList { payments }))
}

// ---- websocket ------------------------------------------------------------------

enum Sub {
    /// All events of one account (full detail).
    Account(String),
    /// One invoice, unauthenticated (no preimage).
    Invoice(String),
}

/// Event stream (WebSocket)
///
/// Upgrade to a WebSocket. Events come from the ledger's internal stream right after each change
/// commits.
///
/// * `?token=<token>` (or the `Authorization` header): every event on the account, with `preimage`
///   and `balance_msat`.
/// * `?payment_hash=<hash>`: one invoice, no auth, for checkout pages. The `hello` message includes
///   the current `status`. If the invoice is already paid, `invoice.paid` follows immediately. The
///   preimage and balance are never sent.
///
/// The first message is always `{"type":"hello",…}`. Send the text `ping` to get `{"type":"pong"}`;
/// the server also sends a WebSocket ping every 30s. If you see `{"type":"lagged","missed":n}`,
/// re-sync with `GET /v1/payments`.
///
/// ```text
/// websocat "wss://api.regtest.600.wtf/v1/ws?token=$TOKEN"
/// ```
#[utoipa::path(get, path = "/v1/ws", tag = "stream", security((), ("bearer" = [])),
    params(WsQuery),
    responses(
        (status = 101, body = Event, description = "Switching protocols; each message is an `Event`"),
        (status = 400, body = ErrorBody, description = "Not a WebSocket request or invalid payment_hash"),
        (status = 401, body = ErrorBody, description = "Neither token nor payment_hash given"),
    ))]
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
