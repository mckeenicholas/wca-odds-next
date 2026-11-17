FROM rust:1.92-slim AS builder

WORKDIR /app
COPY . .

RUN cargo build --release

FROM debian:bookworm-slim AS runtime

ARG ENABLE_CACHE=true
ARG ENABLE_RATE_LIMIT=true

ENV ENABLE_CACHE=${ENABLE_CACHE} \
    ENABLE_RATE_LIMIT=${ENABLE_RATE_LIMIT}

WORKDIR /app

COPY --from=builder /app/target/release/wca-odds-server .

CMD ["./wca-odds-server"]
