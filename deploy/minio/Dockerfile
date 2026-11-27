FROM golang:1.24.13-trixie@sha256:5835f052b784aa39f2fe9070def3568605c8bc3fcd810f10402066348b61e716 AS build
ARG MINIO_RELEASE=RELEASE.2025-10-15T17-29-55Z
ARG MINIO_COMMIT=9e49d5e7a648f00e26f2246f4dc28e6b07f8c84a
ARG MC_RELEASE=RELEASE.2025-08-13T08-35-41Z
ARG MC_COMMIT=7394ce0dd2a80935aded936b09fa12cbb3cb8096
RUN git clone --quiet --depth 1 --branch "$MINIO_RELEASE" https://github.com/minio/minio.git /minio \
    && cd /minio && test "$(git rev-parse HEAD)" = "$MINIO_COMMIT" \
    && CGO_ENABLED=0 GOTOOLCHAIN=local go build -trimpath -o /minio-server .
RUN git clone --quiet --depth 1 --branch "$MC_RELEASE" https://github.com/minio/mc.git /mc \
    && cd /mc && test "$(git rev-parse HEAD)" = "$MC_COMMIT" \
    && CGO_ENABLED=0 GOTOOLCHAIN=local go build -trimpath -o /mc-client .

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot curl && mkdir /data && chown 1000:1000 /data
COPY --from=build /minio-server /usr/local/bin/minio
COPY --from=build /mc-client /usr/local/bin/mc
COPY --chmod=u=rwX,go=rX journal-policy.json /etc/fbx/journal-policy.json
COPY --chmod=755 storage-setup.sh /usr/local/bin/fbx-storage-setup
USER 1000:1000
ENV MC_CONFIG_DIR=/tmp/mc
ENTRYPOINT ["/usr/local/bin/minio"]
