FROM rust:1.96.0-slim-trixie@sha256:c37af730be4fd8104cbf9aedbd6ab259e51ca2d5437817a0f8680edf66ac6c28 AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates crates
RUN cargo build --release --locked -p fbx-api --bin fbx-exchange

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates chrony \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/fbx-exchange /usr/local/bin/fbx-exchange
COPY deploy/fbx-chronyc /usr/local/bin/fbx-chronyc
USER 65532:65532
ENV FBX_CHRONYC=/usr/local/bin/fbx-chronyc
ENTRYPOINT ["/usr/local/bin/fbx-exchange"]
