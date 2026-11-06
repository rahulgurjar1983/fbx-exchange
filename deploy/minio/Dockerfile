FROM golang:1.24.13-trixie AS build
ARG MINIO_RELEASE=RELEASE.2025-10-15T17-29-55Z
ARG MINIO_COMMIT=9e49d5e7a648f00e26f2246f4dc28e6b07f8c84a
RUN git clone --quiet --depth 1 --branch "$MINIO_RELEASE" https://github.com/minio/minio.git /minio \
    && cd /minio && test "$(git rev-parse HEAD)" = "$MINIO_COMMIT" \
    && CGO_ENABLED=0 GOTOOLCHAIN=local go build -trimpath -o /minio-server .

FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends curl && rm -rf /var/lib/apt/lists/*
COPY --from=build /minio-server /usr/local/bin/minio
ENTRYPOINT ["/usr/local/bin/minio"]
