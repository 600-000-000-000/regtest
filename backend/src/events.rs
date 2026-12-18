//! Internal event stream: every ledger movement is published here after its
//! DB transaction commits. WebSocket clients (`/v1/ws`) subscribe and get the
//! events for their account, or for one payment hash.

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;
use utoipa::ToSchema;

/// A ledger event pushed over `/v1/ws`. Streams also send control messages:
/// `hello` (first message; includes `balance_msat` or, for invoice streams, `status`),
/// `lagged` (`missed`: n), `pong` and `error` (`detail`).
#[derive(Clone, Debug, Serialize, ToSchema)]
#[schema(example = json!({
    "type": "invoice.paid",
    "payment_hash": "c84d8de37681e1238f78aed75aafb5fb461917b4df51169a7e61a6cb64add018",
    "amount_msat": 2100000, "fee_msat": 0, "memo": "coffee",
    "preimage": "bc25700a68efa197e90ae703cf1e7c38a62d980c613751fb8f48230cd186f179",
    "balance_msat": 102100000, "ts": 1766050042
}))]
pub struct Event {
    /// Owning account (sha256 of token); never serialized.
    #[serde(skip)]
    pub account: String,
    /// `invoice.paid` | `payment.settled` | `faucet.credited` | `deposit.confirmed` |
    /// `withdrawal.sent` | `withdrawal.refunded`
    #[serde(rename = "type")]
    #[schema(value_type = String, example = "invoice.paid")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_hash: Option<String>,
    /// Signed from the account's point of view: + credit, − debit (absolute on payment_hash streams).
    pub amount_msat: i64,
    pub fee_msat: i64,
    pub memo: String,
    /// Account streams only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preimage: Option<String>,
    /// Deposit and withdrawal events.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub txid: Option<String>,
    /// Account balance right after this event (account streams only).
    pub balance_msat: i64,
    pub ts: i64,
}

impl Event {
    pub fn new(
        account: &str,
        kind: &'static str,
        amount_msat: i64,
        memo: &str,
        balance_msat: i64,
    ) -> Self {
        Self {
            account: account.to_string(),
            kind,
            payment_hash: None,
            amount_msat,
            fee_msat: 0,
            memo: memo.to_string(),
            preimage: None,
            txid: None,
            balance_msat,
            ts: crate::db::now(),
        }
    }

    pub fn hash(mut self, h: &str) -> Self {
        self.payment_hash = Some(h.to_string());
        self
    }

    pub fn preimage(mut self, p: &str) -> Self {
        self.preimage = Some(p.to_string());
        self
    }

    pub fn txid(mut self, t: &str) -> Self {
        self.txid = Some(t.to_string());
        self
    }

    /// View for unauthenticated watchers of a single payment hash: no
    /// preimage (proof of payment), no balance.
    pub fn public(&self) -> Value {
        json!({
            "type": self.kind,
            "payment_hash": self.payment_hash,
            "amount_msat": self.amount_msat.abs(),
            "memo": self.memo,
            "ts": self.ts,
        })
    }
}

#[derive(Clone)]
pub struct Bus(broadcast::Sender<Event>);

impl Bus {
    pub fn new() -> Self {
        Self(broadcast::channel(1024).0)
    }

    pub fn publish(&self, e: Event) {
        tracing::debug!(kind = e.kind, hash = ?e.payment_hash, "event");
        let _ = self.0.send(e); // no subscribers is fine
    }

    pub fn subscribe(&self) -> broadcast::Receiver<Event> {
        self.0.subscribe()
    }
}
