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

### Simulated Lightning

There is no LN node. The backend holds a node key, signs real BOLT11 invoices (`lnbcrt`) and keeps balances in SQLite.
Invoices issued by the site can be paid by any account on it. Invoices from anywhere else fail with "no route".
Each user's account is derived from their wallet seed (`HMAC(seed, "regtest.600.wtf/ln-account")`, sent as a bearer
token), so restoring the 12 words restores the Lightning balance as well. The server only stores `sha256(token)`.

- **Swap out**: debits LN and sends on-chain from the faucet wallet.
- **Swap in**: gives you a faucet-wallet deposit address; it's credited to LN after 1 confirmation (polled every 15s).

## Architecture

```
                     regtest.600.wtf                      electrs.regtest.600.wtf (wss)
browser ──────────────► regtest-app (axum + SolidJS) ─┐    ┌──── browser wallet / explorer address pages
                         │  sqlite: faucet + LN ledger │    │
                         └──────── RPC ──────────────► bitcoind (regtest, txindex) ◄── Fulcrum :50001 tcp / :50003 ws
                                                       ▲
                          CronJob */10: generatetoaddress 1 → faucet wallet
```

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
- `electrs.regtest.600.wtf` currently answers with Traefik's default cert and a 404, because no route matches yet. The
  `fulcrum-ws` Ingress fixes that. Desktop wallets need raw TCP; see the commented `IngressRouteTCP` in
  `deploy/fulcrum.yaml`.
- The app uses SQLite on a RWO volume, so keep `replicas: 1`.

## Configuration (env)

| Var | Default | |
|---|---|---|
| `BITCOIND_URL` | `http://127.0.0.1:18443` | |
| `BITCOIND_USER` / `BITCOIND_PASS` | `regtest` / `regtest` | |
| `FAUCET_WALLET` | `faucet` | created and loaded at startup |
| `ELECTRUM_WS` | `wss://electrs.regtest.600.wtf` | handed to the browser |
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

```sh
bitcoind -regtest -txindex -fallbackfee=0.0002 -rpcuser=regtest -rpcpassword=regtest -daemon
Fulcrum fulcrum.conf     # bitcoind=127.0.0.1:18443, ws=0.0.0.0:50003

cd backend && DB_PATH=../data/dev.sqlite STATIC_DIR=../frontend/dist \
  ELECTRUM_WS=ws://localhost:50003 cargo run
cd frontend && npm install && npm run dev    # :5173, proxies /api → :8000
```

```sh
make test     # cargo fmt/clippy/test + frontend typecheck/build
make build    # docker image
```

## API

`GET /api/config`, `/api/info`, `/api/blocks?start=&limit=`, `/api/block/{height|hash}`, `/api/tx/{txid}`,
`/api/mempool`, `/api/search/{q}`, `POST /api/faucet {address}`.

Lightning endpoints take `Authorization: Bearer <64 hex>` where marked (*): `GET /api/ln/wallet`*,
`POST /api/ln/invoice {amount_sat, memo}`*, `GET /api/ln/invoice/{hash}`, `POST /api/ln/decode {bolt11}`,
`POST /api/ln/pay {bolt11}`*, `POST /api/ln/faucet`*, `POST /api/ln/withdraw {address, amount_sat}`*,
`POST /api/ln/deposit`*.
