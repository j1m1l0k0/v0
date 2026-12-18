# Multi-stage Dockerfile for vicelink-master.
#
# Build from the repository root using `master` as the build context:
#   docker build -f master/deploy/Dockerfile -t vicelink-master master
#
# Or from inside `master/`:
#   docker build -f deploy/Dockerfile -t vicelink-master .

FROM rust:1-bookworm AS builder

WORKDIR /build

# Copy manifest first to cache dependency downloads across code edits.
COPY Cargo.toml ./
# Stub both targets the manifest declares (lib + bin) so only dependencies build here.
RUN mkdir -p src && echo "fn main() {}" > src/main.rs && touch src/lib.rs
RUN cargo build --release && rm -rf src target/release/.fingerprint/vicelink-master-* target/release/.fingerprint/vicelink-master-* target/release/deps/*vicelink_master* target/release/deps/*vicelink_master*

# Copy actual source and build the release binary.
COPY src ./src
RUN touch src/main.rs src/lib.rs && cargo build --release --bin vicelink-master
RUN strip /build/target/release/vicelink-master

FROM debian:bookworm-slim AS runtime

RUN useradd --system --no-create-home --shell /usr/sbin/nologin vicelink

COPY --from=builder /build/target/release/vicelink-master /usr/local/bin/vicelink-master

USER vicelink

# Inside a container, bind 0.0.0.0:8080 and publish only to 127.0.0.1 on the host:
#   docker run -p 127.0.0.1:8080:8080 -e TRUSTED_PROXY=172.16.0.0/12,127.0.0.1 vicelink-master
ENV BIND_ADDR=0.0.0.0:8080
ENV RUST_LOG=vicelink_master=info,vicelink_master=info

EXPOSE 8080

ENTRYPOINT ["/usr/local/bin/vicelink-master"]
