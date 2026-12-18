//! Internal event stream: every ledger movement is published here after its
//! DB transaction commits. WebSocket clients (`/v1/ws`) subscribe and get the
//! events for their account, or for one payment hash.

use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::broadcast;

#[derive(Clone, Debug, Serialize)]
pub struct Event {
    /// Owning account (sha256 of token); never serialized.
    #[serde(skip)]
    pub account: String,
    /// invoice.paid | payment.settled | deposit.confirmed | faucet.credited | withdrawal.sent | withdrawal.refunded
    #[serde(rename = "type")]
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payment_hash: Option<String>,
    /// Signed from the account's point of view: + credit, - debit.
    pub amount_msat: i64,
    pub fee_msat: i64,
    pub memo: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preimage: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub txid: Option<String>,
    /// Account balance right after this event.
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
