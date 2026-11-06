FROM rust:1.96.0-slim-trixie AS build
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p fbx-api --bin fbx-exchange

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates chrony \
    && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/fbx-exchange /usr/local/bin/fbx-exchange
COPY deploy/fbx-chronyc /usr/local/bin/fbx-chronyc
USER 65532:65532
ENV FBX_CHRONYC=/usr/local/bin/fbx-chronyc
ENTRYPOINT ["/usr/local/bin/fbx-exchange"]
