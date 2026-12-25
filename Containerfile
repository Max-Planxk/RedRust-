# Rust 1.95.0, Node 22.22.0 and Debian bookworm-slim, pinned by manifest.
FROM docker.io/library/rust@sha256:d7482085ff5b415f84dba5647ae71606650bdef00db7aeb69f4b3d170c3e4082 AS rust
WORKDIR /build
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
RUN cargo build --release --locked --bin redrust-coordinator --bin network-worker

FROM docker.io/library/node@sha256:dd9d21971ec4395903fa6143c2b9267d048ae01ca6d3ea96f16cb30df6187d94 AS ui
WORKDIR /build/dashboard
COPY dashboard/package*.json ./
RUN npm ci --no-audit --no-fund
COPY dashboard/ ./
RUN npm run build

FROM docker.io/library/debian@sha256:8fc23199a66929a35c183c2592c022cd5a99f07fd512fc0e1b9cee4b7329fe2c AS runtime
USER 10001:10001
STOPSIGNAL SIGINT

FROM runtime AS worker
COPY --from=rust /build/target/release/network-worker /usr/local/bin/
ENTRYPOINT ["/usr/local/bin/network-worker"]

FROM runtime AS coordinator
COPY --from=rust /build/target/release/redrust-coordinator /usr/local/bin/
COPY --from=ui /build/dashboard/dist /build/dashboard/dist
ENTRYPOINT ["/usr/local/bin/redrust-coordinator"]
