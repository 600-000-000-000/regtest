//! Public API types and the generated OpenAPI document. The spec is derived
//! from the `#[utoipa::path]` annotations on the handlers and the `ToSchema`
//! derives below; nothing is written by hand.

use serde::{Deserialize, Serialize};
use utoipa::openapi::security::{HttpAuthScheme, HttpBuilder, SecurityScheme};
use utoipa::{IntoParams, Modify, OpenApi, ToSchema};

use crate::events::Event;

// ---- requests ---------------------------------------------------------------------

#[derive(Deserialize, ToSchema)]
pub struct InvoiceReq {
    /// Amount in sats.
    #[schema(minimum = 1, maximum = 100_000_000, example = 2100)]
    pub amount_sat: u64,
    /// Description, max 200 chars.
    #[serde(default)]
    #[schema(example = "coffee")]
    pub memo: String,
    /// Expiry in seconds, 60 to 604800 (default 3600).
    #[schema(minimum = 60, maximum = 604_800, example = 3600)]
    pub expiry: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct Bolt11Req {
    /// BOLT11 invoice, optionally prefixed with `lightning:`.
    #[schema(example = "lnbcrt21u1p…")]
    pub bolt11: String,
    /// Only for amountless invoices (this node never issues them).
    #[schema(ignore)]
    #[serde(default)]
    pub amount_sat: Option<u64>,
}

#[derive(Deserialize, ToSchema)]
pub struct WithdrawReq {
    /// Regtest address (`bcrt1…`).
    #[schema(example = "bcrt1q6rz28mcfaxtmd6v789l9rrlrusdprr9pz3cppk")]
    pub address: String,
    #[schema(minimum = 1000, maximum = 100_000_000, example = 50_000)]
    pub amount_sat: u64,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct InvoiceListQuery {
    #[param(inline)]
    pub status: Option<InvoiceFilter>,
    #[param(minimum = 1, maximum = 500, default = 50)]
    pub limit: Option<u32>,
    #[param(minimum = 0, default = 0)]
    pub offset: Option<u32>,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct PageQuery {
    #[param(minimum = 1, maximum = 500, default = 50)]
    pub limit: Option<u32>,
    #[param(minimum = 0, default = 0)]
    pub offset: Option<u32>,
}

#[derive(Deserialize, ToSchema, Clone, Copy, Default)]
#[serde(rename_all = "lowercase")]
pub enum InvoiceFilter {
    #[default]
    All,
    Pending,
    Paid,
    Expired,
}

#[derive(Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct WsQuery {
    /// API token: stream every event on the account.
    pub token: Option<String>,
    /// Watch a single invoice without auth (no preimage, no balance).
    pub payment_hash: Option<String>,
}

// ---- responses --------------------------------------------------------------------

#[derive(Serialize, ToSchema)]
pub struct TokenResponse {
    /// 32 random bytes, hex. Send as `Authorization: Bearer <token>`.
    #[schema(example = "9f2c4e0a6b1d8c7e5f3a2b1c0d9e8f7a6b5c4d3e2f1a0b9c8d7e6f5a4b3c2d1e")]
    pub token: String,
    pub note: &'static str,
}

#[derive(Serialize, ToSchema)]
pub struct Balance {
    #[schema(example = 102_100_000)]
    pub balance_msat: i64,
    #[schema(example = 102_100)]
    pub balance_sat: i64,
}

#[derive(Serialize, ToSchema)]
pub struct FaucetCredit {
    #[schema(example = 100_000)]
    pub amount_sat: u64,
}

#[derive(Serialize, ToSchema)]
pub struct NodeInfo {
    pub pubkey: String,
    #[schema(example = "600.wtf regtest sim")]
    pub alias: &'static str,
    #[schema(example = "regtest")]
    pub network: &'static str,
}

#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum InvoiceStatus {
    Pending,
    Paid,
    Expired,
}

#[derive(Serialize, ToSchema)]
pub struct Invoice {
    #[schema(example = "c84d8de37681e1238f78aed75aafb5fb461917b4df51169a7e61a6cb64add018")]
    pub payment_hash: String,
    #[schema(example = "lnbcrt21u1p…")]
    pub bolt11: String,
    #[schema(example = 2_100_000)]
    pub amount_msat: i64,
    #[schema(example = "coffee")]
    pub memo: String,
    pub status: InvoiceStatus,
    /// Unix seconds.
    pub created: i64,
    /// Unix seconds.
    pub expires: i64,
    pub paid_at: Option<i64>,
    /// Proof of payment. Only shown to the invoice owner, once paid.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preimage: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct InvoiceList {
    pub invoices: Vec<Invoice>,
}

#[derive(Serialize, ToSchema)]
pub struct Decoded {
    #[schema(example = "Regtest")]
    pub network: String,
    pub amount_msat: Option<u64>,
    pub memo: String,
    pub payment_hash: String,
    pub payee: String,
    /// True if this node issued it, i.e. it's payable here.
    pub routable: bool,
    pub expired: bool,
    /// Seconds until expiry.
    pub expires_in: u64,
}

#[derive(Serialize, ToSchema)]
pub struct PaymentResult {
    #[schema(example = "paid")]
    pub status: &'static str,
    pub payment_hash: String,
    pub preimage: String,
    #[schema(example = 2_100_000)]
    pub amount_msat: i64,
    #[schema(example = 0)]
    pub fee_msat: i64,
}

#[derive(Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum LedgerKind {
    Invoice,
    Faucet,
    Deposit,
    Withdraw,
    Refund,
}

#[derive(Serialize, ToSchema)]
pub struct LedgerEntry {
    pub id: i64,
    /// Signed: + credit, − debit.
    #[schema(example = -2_100_000)]
    pub amount_msat: i64,
    pub kind: LedgerKind,
    pub memo: String,
    pub payment_hash: Option<String>,
    pub txid: Option<String>,
    pub ts: i64,
}

#[derive(Serialize, ToSchema)]
pub struct PaymentList {
    pub payments: Vec<LedgerEntry>,
}

#[derive(Serialize, ToSchema)]
pub struct TxidResponse {
    pub txid: String,
}

#[derive(Serialize, ToSchema)]
pub struct DepositAddress {
    pub address: String,
    #[schema(example = 1)]
    pub min_conf: u32,
}

/// Every non-2xx response.
#[derive(Serialize, ToSchema)]
pub struct ErrorBody {
    #[schema(example = "Insufficient balance")]
    pub detail: String,
}

// ---- document ---------------------------------------------------------------------

struct BearerAuth;

impl Modify for BearerAuth {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let components = openapi.components.get_or_insert_with(Default::default);
        components.add_security_scheme(
            "bearer",
            SecurityScheme::Http(
                HttpBuilder::new()
                    .scheme(HttpAuthScheme::Bearer)
                    .bearer_format("64 hex chars")
                    .build(),
            ),
        );
    }
}

#[derive(OpenApi)]
#[openapi(
    info(
        title = "regtest.600.wtf Lightning API",
        version = "1",
        description = include_str!("api_intro.md"),
        contact(name = "600.wtf", url = "https://600.wtf"),
    ),
    servers(
        (url = "/", description = "this server"),
        (url = "https://api.regtest.600.wtf"),
    ),
    paths(
        crate::api::create_account,
        crate::api::get_balance,
        crate::ln::faucet,
        crate::ln::node_info,
        crate::ln::create_invoice,
        crate::api::list_invoices,
        crate::api::get_invoice,
        crate::ln::decode,
        crate::ln::pay,
        crate::api::list_payments,
        crate::ln::withdraw,
        crate::ln::deposit_address,
        crate::api::ws,
    ),
    components(schemas(Event)),
    modifiers(&BearerAuth),
    tags(
        (name = "account"),
        (name = "invoices"),
        (name = "payments"),
        (name = "on-chain", description = "Move sats between Lightning and the regtest chain"),
        (name = "stream", description = "Live events from the ledger's internal event stream"),
    ),
)]
pub struct ApiDoc;

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails if a /v1 handler loses its annotation or isn't listed in `paths(...)`.
    #[test]
    fn spec_covers_v1() {
        let spec = ApiDoc::openapi();
        let json = serde_json::to_value(&spec).unwrap();
        let expected = [
            ("post", "/v1/accounts"),
            ("get", "/v1/balance"),
            ("post", "/v1/faucet"),
            ("get", "/v1/node"),
            ("post", "/v1/invoices"),
            ("get", "/v1/invoices"),
            ("get", "/v1/invoices/{payment_hash}"),
            ("post", "/v1/invoices/decode"),
            ("post", "/v1/payments"),
            ("get", "/v1/payments"),
            ("post", "/v1/withdraw"),
            ("post", "/v1/deposit"),
            ("get", "/v1/ws"),
        ];
        let mut count = 0;
        for (path, ops) in json["paths"].as_object().unwrap() {
            for (method, op) in ops.as_object().unwrap() {
                count += 1;
                assert!(
                    expected.contains(&(method.as_str(), path.as_str())),
                    "unexpected {method} {path}"
                );
                assert!(
                    op["summary"].is_string(),
                    "{method} {path} has no doc comment"
                );
                assert!(op["security"].is_array(), "{method} {path} has no security");
            }
        }
        assert_eq!(count, expected.len());
        assert!(json["components"]["securitySchemes"]["bearer"].is_object());
    }
}
