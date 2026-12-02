FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2 AS site
COPY --chmod=u=rwX,go=rX site /site
COPY --chmod=755 fingerprint.sh /usr/local/bin/fingerprint.sh
RUN /usr/local/bin/fingerprint.sh /site

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot libcap2-bin
COPY --from=caddy:2.11.9@sha256:4851e54a46b206517c574821bb5cc67f170d2156041e9fbc4c9193b45e84a75b /usr/bin/caddy /usr/bin/caddy
RUN { getcap /usr/bin/caddy | grep -q . && setcap -r /usr/bin/caddy || true; } && test -z "$(getcap /usr/bin/caddy)"
COPY --chmod=u=rwX,go=rX Caddyfile /etc/caddy/Caddyfile
COPY --from=site /site /srv/site
USER 65532:65532
ENV XDG_CONFIG_HOME=/config XDG_DATA_HOME=/data
ENTRYPOINT ["/usr/bin/caddy", "run", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile"]
