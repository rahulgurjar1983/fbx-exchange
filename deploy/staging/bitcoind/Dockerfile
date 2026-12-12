FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2 AS fetch
ARG DEBIAN_SNAPSHOT
ARG BITCOIN_VERSION=30.2
ARG BITCOIN_SHA256=6aa7bb4feb699c4c6262dd23e4004191f6df7f373b5d5978b5bcdd4bb72f75d8
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot curl ca-certificates
RUN curl -sSfL -o /bitcoin.tar.gz "https://bitcoincore.org/bin/bitcoin-core-$BITCOIN_VERSION/bitcoin-$BITCOIN_VERSION-x86_64-linux-gnu.tar.gz" \
    && echo "$BITCOIN_SHA256  /bitcoin.tar.gz" | sha256sum -c --quiet - \
    && tar -xzf /bitcoin.tar.gz -C / \
    && mv "/bitcoin-$BITCOIN_VERSION/bin" /bitcoin-bin \
    && /bitcoin-bin/bitcoind -version | head -n 1 | grep -qF "v$BITCOIN_VERSION"

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
COPY --from=fetch /bitcoin-bin/bitcoind /bitcoin-bin/bitcoin-cli /usr/local/bin/
RUN mkdir -m 1777 /data /run/bitcoin
USER 65532:65532
ENTRYPOINT ["/usr/local/bin/bitcoind"]
