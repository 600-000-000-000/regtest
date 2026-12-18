# Stage 1: SolidJS frontend
FROM node:22-alpine AS frontend-builder
WORKDIR /build
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci
COPY frontend/ ./
RUN npm run build

# Stage 2: Rust backend
FROM rust:1-slim-trixie AS backend-builder
WORKDIR /build
COPY backend/Cargo.toml backend/Cargo.lock ./
RUN mkdir src && echo "fn main() {}" > src/main.rs && cargo build --release --locked && rm -rf src
COPY backend/src ./src
RUN touch src/main.rs && cargo build --release --locked

# Stage 3: runtime
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && useradd -r -u 10001 -m app && mkdir -p /data && chown app /data
COPY --from=backend-builder /build/target/release/regtest-600-wtf /usr/local/bin/regtest-600-wtf
COPY --from=frontend-builder /build/dist /app/static
USER app
ENV DB_PATH=/data/regtest.sqlite STATIC_DIR=/app/static PORT=8000
VOLUME /data
EXPOSE 8000
CMD ["regtest-600-wtf"]
