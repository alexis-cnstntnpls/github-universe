# Image unique : API (gu-api-server) + ingestion (gu-ingest). Multi-arch
# (fonctionne nativement sur les VM ARM Ampere d'Oracle Cloud).
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/src/target \
    cargo build --release -p gu-api -p gu-github-ingest \
 && mkdir -p /out \
 && cp target/release/gu-api-server target/release/gu-ingest /out/

FROM debian:bookworm-slim
# reqwest/rustls vérifie TLS avec les certificats du système : indispensables
# pour joindre GitHub et GH Archive.
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --uid 10001 gu
COPY --from=build /out/ /usr/local/bin/
USER gu
ENV GU_ADDR=0.0.0.0:8080 RUST_LOG=info
EXPOSE 8080
CMD ["gu-api-server"]
