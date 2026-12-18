# regtest.600.wtf

Free regtest sats for the [600.wtf](https://600.wtf) community: a faucet, a small block explorer, and a play wallet
(on-chain + simulated Lightning) for the regtest network in the home cluster.

## What's in it

| Page | What it does | Data source |
|---|---|---|
| **Explorer** (`/`) | tip, countdown to the next block, latest blocks, mempool, block/tx/address pages, search | bitcoind RPC via backend; address pages via Fulcrum |
| **Faucet** (`/faucet`) | free on-chain coins (0.1 BTC) and Lightning sats (100k), one claim per IP/address every 10 min | faucet wallet in bitcoind |
| **Wallet** (`/wallet`) | browser BIP84 wallet (12 words in localStorage, keys never leave the browser): receive, send with fee slider, history | Fulcrum over WebSocket |
| **Lightning tab** | simulated custodial LN: real signed `lnbcrt…` BOLT11 invoices, pay other users' invoices, swap in/out to on-chain | backend ledger (SQLite) |
| **API** (`api.regtest.600.wtf`) | create / pay / check invoices + a WebSocket for paid invoices and settled payments; docs at `/` | same ledger + internal event stream |

### Simulated Lightning

There is no LN node. The backend holds a node key, signs real BOLT11 invoices (`lnbcrt`) and keeps balances in SQLite.
Invoices issued by the site can be paid by any account on it. Invoices from anywhere else fail with "no route".
Each user's account is derived from their wallet seed (`HMAC(seed, "regtest.600.wtf/ln-account")`, sent as a bearer
token), so restoring the 12 words restores the Lightning balance as well. The server only stores `sha256(token)`.

- **Swap out**: debits LN and sends on-chain from the faucet wallet.
- **Swap in**: gives you a faucet-wallet deposit address; it's credited to LN after 1 confirmation (polled every 15s).

## The manifest (block 1)

Regtest's genesis block is fixed by consensus, and wallets check its hash, so the 600.wtf manifest lives in **block 1**.
On a fresh chain the app builds that block itself (`backend/src/manifest.rs`). The headline goes in the coinbase
scriptSig, the full text (`backend/src/manifest.txt`) goes in a zero-value OP_RETURN output of the coinbase, and the
block is ground and handed to bitcoind with `submitblock`. The explorer shows it on the home page (`GET /api/manifest`,
read back from the chain), and the tx view decodes readable coinbase and OP_RETURN text. A chain that already has
blocks keeps its history, so reset it to get the manifest (`docker compose down -v`, or delete the bitcoind PVC).

## Architecture

```
 regtest.600.wtf ─────┐                                     electrum.regtest.600.wtf (wss)
 api.regtest.600.wtf ─┴─► regtest-app (one pod)                  │  browser wallet, explorer
                           ├─ /api/*  website backend             │  address pages, desktop wallets
                           ├─ /v1/*   public LN API ─┐            ▼
                           ├─ /v1/ws  ◄── event bus ◄┘ ledger   Fulcrum :50001 tcp / :50003 ws
                           ├─ sqlite: faucet + LN ledger            │
                           └─ RPC ──────────────────► bitcoind (regtest, txindex) ◄┘
                                                         ▲
                              CronJob */10: generatetoaddress 1 → faucet wallet
```

The website and the API are served by the same process. Every ledger change publishes to an in-process event bus (a
tokio broadcast channel) once its DB transaction commits. `/v1/ws` streams from that bus, and the web wallet's Lightning
tab uses the same socket. Nothing polls. Keeping one process (`replicas: 1`) is what lets the SQLite ledger and the
stream stay consistent.

## Lightning API (api.regtest.600.wtf)

Docs on the api host:

- `/`: overview page (`backend/src/api_docs.html`)
- `/docs`: Swagger UI with try-it-out (click **Authorize** and paste a token)
- `/openapi.json`: OpenAPI 3.1 spec, generated with [utoipa](https://github.com/juhaku/utoipa) from the `#[utoipa::path]`
  annotations on the handlers and the `ToSchema` types in `backend/src/schema.rs`. The handlers' doc comments become the
  summaries and descriptions. When you add a `/v1` route, annotate it and list it in `ApiDoc` (`schema.rs`).
  `schema::tests::spec_covers_v1` fails if one is missing.

```sh
T=$(curl -s -X POST https://api.regtest.600.wtf/v1/accounts | jq -r .token)
curl -s -X POST https://api.regtest.600.wtf/v1/faucet -H "Authorization: Bearer $T"
curl -s -X POST https://api.regtest.600.wtf/v1/invoices -H "Authorization: Bearer $T" \
  -H 'content-type: application/json' -d '{"amount_sat":2100,"memo":"coffee"}'
websocat "wss://api.regtest.600.wtf/v1/ws?token=$T"     # invoice.paid / payment.settled / …
```

| | |
|---|---|
| `POST /v1/accounts` | new random token |
| `POST /v1/invoices` `{amount_sat, memo?, expiry?}` | create (auth) |
| `GET /v1/invoices/{hash}` | status; the owner also gets the preimage |
| `GET /v1/invoices?status=pending\|paid\|expired\|all` | list (auth) |
| `POST /v1/invoices/decode` `{bolt11}` | decode |
| `POST /v1/payments` `{bolt11}` | pay; settles instantly (auth) |
| `GET /v1/payments` | ledger history (auth) |
| `GET /v1/balance`, `POST /v1/faucet`, `/v1/withdraw`, `/v1/deposit`, `GET /v1/node` | |
| `WS /v1/ws?token=` | all account events, including preimage and balance |
| `WS /v1/ws?payment_hash=` | one invoice, no auth, no preimage (for checkout pages) |

CORS is open. Tokens work in both directions with the web wallet: API invoices can be paid from the web wallet and vice
versa.

## Deploy (k3s)

```sh
kubectl create namespace regtest
kubectl -n regtest create secret generic regtest-rpc \
  --from-literal=user=regtest --from-literal=password="$(openssl rand -hex 24)"
# set the image owner in deploy/app.yaml, check the cert-manager issuer name in the Ingresses
kubectl apply -k deploy/
```

Notes:

- **Already have a regtest bitcoind?** Remove `bitcoind.yaml` from `deploy/kustomization.yaml` and point `BITCOIND_URL`
  and Fulcrum's `bitcoind =` at it. It needs `txindex=1` and `fallbackfee`, and the RPC user must be allowed to create and
  load wallets.
- On first start, the app creates the `faucet` wallet. If that wallet is empty, it mines 101 blocks to it so the coinbase
  outputs mature (`BOOTSTRAP_MINE=false` disables this).
- **Regtest halves the subsidy every 150 blocks**, which is about once a day at one block per 10 minutes. Nearly all the
  faucet's coins come from the first few hundred blocks (≈15,000 BTC). That covers well over 100k faucet claims, so the
  miner mainly exists to confirm transactions.
- `electrum.regtest.600.wtf` currently answers with Traefik's default cert and a 404, because no route matches yet. The
  `fulcrum-ws` Ingress fixes that. Desktop wallets need raw TCP; see the commented `IngressRouteTCP` in
  `deploy/fulcrum.yaml`.
- The app uses SQLite on a RWO volume, so keep `replicas: 1`.
- The readiness probe hits `/v1/node`, not `/healthz`, so the Lightning API keeps serving while bitcoind restarts.

## Configuration (env)

| Var | Default | |
|---|---|---|
| `BITCOIND_URL` | `http://127.0.0.1:18443` | |
| `BITCOIND_USER` / `BITCOIND_PASS` | `regtest` / `regtest` | |
| `FAUCET_WALLET` | `faucet` | created and loaded at startup |
| `ELECTRUM_WS` | `wss://electrum.regtest.600.wtf` | handed to the browser |
| `FAUCET_SAT` | `10000000` | on-chain amount per claim |
| `LN_FAUCET_SAT` | `100000` | LN amount per claim |
| `FAUCET_COOLDOWN_SECS` | `600` | per IP and per address/account |
| `FAUCET_HOURLY_LIMIT` | `300` | global brake |
| `BLOCK_INTERVAL_SECS` | `600` | must match the CronJob, used for the countdown |
| `BOOTSTRAP_MINE` | `true` | mine 101 blocks if the faucet wallet is empty |
| `DB_PATH` / `STATIC_DIR` / `PORT` | `/data/regtest.sqlite` / `/app/static` / `8000` | |

The client IP for rate limiting comes from `X-Real-Ip`, which Traefik sets, then the last `X-Forwarded-For` hop, then the
peer address.

## Local dev

### Docker Compose (whole regtest stack)

```sh
docker compose up -d --build --wait     # or: make up
```

- bitcoind (regtest, txindex), RPC on `127.0.0.1:18443` (`regtest`/`regtest`)
- Fulcrum: Electrum TCP `localhost:50001`, WebSocket `ws://localhost:50003`
- miner: one block every `MINE_INTERVAL` seconds (default 600) to the faucet wallet
- app: http://localhost:8000 (website, `/v1` API, `/docs`). The app mines the first 101 blocks itself.

Overrides via env or `.env`: `RPC_USER`, `RPC_PASS`, `MINE_INTERVAL`, `FAUCET_COOLDOWN_SECS`, `PORT`, `RPC_PORT`,
`ELECTRUM_TCP_PORT`, `ELECTRUM_WS_PORT`. For fast local testing:
`MINE_INTERVAL=30 FAUCET_COOLDOWN_SECS=5 docker compose up -d --build --wait`. Reset the chain with
`docker compose down -v`.

The `api.` host routing needs a hostname starting with `api.`, e.g. `curl -H 'Host: api.localhost' localhost:8000/`.

### Without Docker

```sh
bitcoind -regtest -txindex -fallbackfee=0.0002 -rpcuser=regtest -rpcpassword=regtest -daemon
Fulcrum fulcrum.conf     # bitcoind=127.0.0.1:18443, ws=0.0.0.0:50003

cd backend && DB_PATH=../data/dev.sqlite STATIC_DIR=../frontend/dist \
  ELECTRUM_WS=ws://localhost:50003 cargo run
cd frontend && npm install && npm run dev    # :5173, proxies /api → :8000
```

```sh
make test     # cargo fmt/clippy/test + frontend tests/typecheck/build
make build    # docker image
make up       # docker compose stack
make e2e      # end-to-end tests against it
```

## Tests

The unit and integration tests need no bitcoind, Fulcrum, Docker or network access, so they run as-is on GitHub Actions
(`.github/workflows/ci.yml`: fmt, clippy, tests and `cargo audit` for the backend; vitest and build for the frontend;
then a Docker build).

**Backend** (`cd backend && cargo test`):

- `src/tests.rs` starts the real router on a random port, pointed at an **in-process mock bitcoind** (JSON-RPC with
  canned chain data, recorded calls and switchable failures), and drives it over HTTP and WebSocket. It covers
  accounts/auth, invoice validation/listing/expiry, preimage visibility, pay rejections (own, double, expired, foreign
  node, mainnet, insufficient), concurrent double-pay and overdraw races, faucet cooldowns, swap out (including refund on
  failure), swap in (credited exactly once after 1 conf), WebSocket streams and filtering, host routing, CORS, the
  OpenAPI document, explorer endpoints, and the Lightning API staying up with bitcoind down.
- Unit tests live next to the code: `ln.rs` (bolt11 round-trip, ledger, cooldowns, amounts) and `schema.rs` (every
  `/v1` route is in the generated spec).

**Frontend** (`cd frontend && npm test`, vitest):

- `wallet.test.ts`: BIP84 test vector, scripthashes, LN token derivation, coin selection, change and dust handling,
  signing, the exact gap-limit scan, and balance/history deltas against a fake Electrum server with real transactions.
- `electrum.test.ts`: the JSON-RPC-over-WebSocket client against a fake socket (id matching, batched frames,
  notifications, errors, disconnects).
- `api.test.ts`: exact BTC/sat parsing and formatting, and error handling in the API client.

**End-to-end** (`cd frontend && npm run e2e`, needs the compose stack): `e2e/regtest.e2e.test.ts` runs the real
browser wallet code against real bitcoind and Fulcrum. It claims from the on-chain faucet, sees the tx in Fulcrum
unconfirmed and then confirmed, signs and broadcasts a spend, and checks the explorer. On the Lightning side it pays an
invoice between two accounts and checks the WebSocket events, then swaps out to the browser wallet and swaps in from
it (credited exactly once). CI runs it in the `e2e` job (`docker compose up --wait`, then `npm run e2e`). Set
`E2E_URL`, `E2E_ELECTRUM` or `E2E_RPC` to point it elsewhere.

## Website API (internal)

`GET /api/config`, `/api/info`, `/api/blocks?start=&limit=`, `/api/block/{height|hash}`, `/api/tx/{txid}`,
`/api/mempool`, `/api/search/{q}`, `POST /api/faucet {address}`.

Lightning endpoints take `Authorization: Bearer <64 hex>` where marked (*): `GET /api/ln/wallet`*,
`POST /api/ln/invoice {amount_sat, memo}`*, `GET /api/ln/invoice/{hash}`, `POST /api/ln/decode {bolt11}`,
`POST /api/ln/pay {bolt11}`*, `POST /api/ln/faucet`*, `POST /api/ln/withdraw {address, amount_sat}`*,
`POST /api/ln/deposit`*.
