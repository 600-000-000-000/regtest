.PHONY: build run test up down e2e

IMAGE_NAME = 600-regtest
CONTAINER_NAME = 600-regtest
PORT = 8000

build:
	docker build -t $(IMAGE_NAME) .

# Needs a reachable regtest bitcoind; override BITCOIND_* / ELECTRUM_WS as needed.
run:
	docker stop $(CONTAINER_NAME) 2>/dev/null || true
	docker rm $(CONTAINER_NAME) 2>/dev/null || true
	docker run --restart always -d --name $(CONTAINER_NAME) \
		-p $(PORT):8000 \
		-v $(PWD)/data:/data \
		-e BITCOIND_URL=$${BITCOIND_URL:-http://host.docker.internal:18443} \
		-e BITCOIND_USER=$${BITCOIND_USER:-regtest} \
		-e BITCOIND_PASS=$${BITCOIND_PASS:-regtest} \
		-e ELECTRUM_WS=$${ELECTRUM_WS:-wss://electrum.regtest.600.wtf} \
		--add-host=host.docker.internal:host-gateway \
		$(IMAGE_NAME)

test:
	cd backend && cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test
	cd frontend && npm test && npm run build

# Local regtest stack (bitcoind + Fulcrum + miner + app), see docker-compose.yml.
up:
	docker compose up -d --build --wait

down:
	docker compose down

# Needs `make up` (start it with FAUCET_COOLDOWN_SECS=5 to rerun quickly).
e2e:
	cd frontend && npm run e2e
