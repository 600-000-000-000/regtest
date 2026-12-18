A simulated Lightning network on the 600.wtf **regtest** chain. Invoices are real, signed `lnbcrt…` BOLT11
strings from a single node. Payments settle instantly against a shared ledger, the same one the web wallet at
https://regtest.600.wtf/wallet uses. Sats are worthless.

**Getting started:** call `POST /v1/accounts`, click **Authorize** and paste the token, then `POST /v1/faucet`
for 100k sats.

**Live events:** connect a WebSocket to `/v1/ws?token=<token>` (see `GET /v1/ws`). Swagger UI can't open
WebSockets itself; use `websocat` or the browser.

Errors come back as `{"detail": "..."}`. This spec is generated from the server code.
