FROM rust:1.96.0-slim-trixie@sha256:c37af730be4fd8104cbf9aedbd6ab259e51ca2d5437817a0f8680edf66ac6c28 AS build
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot cmake clang
WORKDIR /src
COPY --chmod=u=rwX,go=rX Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY --chmod=u=rwX,go=rX crates crates
COPY --chmod=u=rwX,go=rX deploy/front/site/openapi.json deploy/front/site/openapi.json
COPY --chmod=755 check/production_binary.sh /usr/local/bin/production-binary
RUN cargo build --release --locked -p fbx-api --bin fbx-exchange && production-binary target/release/fbx-exchange

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot ca-certificates chrony
RUN install -d -m 0770 -o 65532 -g 65532 /var/lib/fbx
COPY --from=build /src/target/release/fbx-exchange /usr/local/bin/fbx-exchange
COPY --chmod=755 deploy/fbx-chronyc /usr/local/bin/fbx-chronyc
USER 65532:65532
ENV FBX_CHRONYC=/usr/local/bin/fbx-chronyc
ENTRYPOINT ["/usr/local/bin/fbx-exchange"]
