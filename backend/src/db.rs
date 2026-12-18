use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use rusqlite::{Connection, OptionalExtension, params};

pub struct Db(Mutex<Connection>);

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Db {
    pub fn open(path: &Path) -> rusqlite::Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let conn = Connection::open(path)?;
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS meta (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS faucet_claims (
                id     INTEGER PRIMARY KEY,
                kind   TEXT NOT NULL,      -- 'onchain' | 'lightning'
                ip     TEXT NOT NULL,
                target TEXT NOT NULL,      -- address or ln account id
                amount INTEGER NOT NULL,   -- sat
                ref    TEXT,               -- txid
                ts     INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS faucet_claims_ip ON faucet_claims (kind, ip, ts);
            CREATE INDEX IF NOT EXISTS faucet_claims_target ON faucet_claims (kind, target, ts);

            CREATE TABLE IF NOT EXISTS ln_accounts (
                id           TEXT PRIMARY KEY,   -- sha256(token)
                balance_msat INTEGER NOT NULL DEFAULT 0 CHECK (balance_msat >= 0),
                created      INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS ln_invoices (
                payment_hash TEXT PRIMARY KEY,
                account      TEXT NOT NULL REFERENCES ln_accounts(id),
                bolt11       TEXT NOT NULL,
                preimage     TEXT NOT NULL,
                amount_msat  INTEGER NOT NULL,
                memo         TEXT NOT NULL,
                status       TEXT NOT NULL DEFAULT 'pending',
                created      INTEGER NOT NULL,
                expires      INTEGER NOT NULL,
                paid_at      INTEGER
            );

            CREATE TABLE IF NOT EXISTS ln_payments (
                id          INTEGER PRIMARY KEY,
                account     TEXT NOT NULL REFERENCES ln_accounts(id),
                amount_msat INTEGER NOT NULL,      -- signed: + incoming, - outgoing
                kind        TEXT NOT NULL,         -- invoice | faucet | deposit | withdraw | refund
                memo        TEXT NOT NULL,
                ref         TEXT,
                ts          INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS ln_payments_account ON ln_payments (account, ts);

            CREATE TABLE IF NOT EXISTS ln_deposit_addrs (
                address TEXT PRIMARY KEY,
                account TEXT NOT NULL REFERENCES ln_accounts(id)
            );
            CREATE INDEX IF NOT EXISTS ln_deposit_addrs_account ON ln_deposit_addrs (account);

            CREATE TABLE IF NOT EXISTS ln_deposits (
                outpoint TEXT PRIMARY KEY,
                account  TEXT NOT NULL REFERENCES ln_accounts(id),
                amount   INTEGER NOT NULL,
                ts       INTEGER NOT NULL
            );
            "#,
        )?;
        Ok(Self(Mutex::new(conn)))
    }

    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn meta_get(&self, key: &str) -> rusqlite::Result<Option<String>> {
        self.conn()
            .query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0))
            .optional()
    }

    pub fn meta_set(&self, key: &str, value: &str) -> rusqlite::Result<()> {
        self.conn().execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// Atomically check the cooldown for `ip` / `target` and reserve a claim.
    /// Returns `Ok(claim_id)` or `Err(seconds_to_wait)`; a wait of -1 means the
    /// global hourly limit was hit.
    pub fn faucet_reserve(
        &self,
        kind: &str,
        ip: &str,
        target: &str,
        amount: u64,
        cooldown: i64,
        hourly_limit: i64,
    ) -> rusqlite::Result<Result<i64, i64>> {
        let conn = self.conn();
        let t = now();
        let last: Option<i64> = conn.query_row(
            "SELECT MAX(ts) FROM faucet_claims WHERE kind = ?1 AND (ip = ?2 OR target = ?3) AND ts > ?4",
            params![kind, ip, target, t - cooldown],
            |r| r.get(0),
        )?;
        if let Some(ts) = last {
            return Ok(Err((ts + cooldown - t).max(1)));
        }
        let recent: i64 = conn.query_row(
            "SELECT COUNT(*) FROM faucet_claims WHERE ts > ?1",
            [t - 3600],
            |r| r.get(0),
        )?;
        if recent >= hourly_limit {
            return Ok(Err(-1));
        }
        conn.execute(
            "INSERT INTO faucet_claims (kind, ip, target, amount, ts) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![kind, ip, target, amount as i64, t],
        )?;
        Ok(Ok(conn.last_insert_rowid()))
    }

    pub fn faucet_confirm(&self, id: i64, txref: &str) -> rusqlite::Result<()> {
        self.conn().execute(
            "UPDATE faucet_claims SET ref = ?1 WHERE id = ?2",
            params![txref, id],
        )?;
        Ok(())
    }

    pub fn faucet_cancel(&self, id: i64) -> rusqlite::Result<()> {
        self.conn()
            .execute("DELETE FROM faucet_claims WHERE id = ?1", [id])?;
        Ok(())
    }
}
