FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2 AS site
COPY --chmod=u=rwX,go=rX site /site
COPY --chmod=755 fingerprint.sh /usr/local/bin/fingerprint.sh
ARG PUBLIC_ORIGIN=
RUN if [ -n "$PUBLIC_ORIGIN" ]; then printf '%s' "$PUBLIC_ORIGIN" | grep -qE '^https?://[A-Za-z0-9.:-]+$' && sed -i "s#\"url\": \"https://pilot.fbatchex.com\"#\"url\": \"$PUBLIC_ORIGIN\"#" /site/openapi.json && grep -qF "\"url\": \"$PUBLIC_ORIGIN\"" /site/openapi.json; fi
RUN /usr/local/bin/fingerprint.sh /site

FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot libcap2-bin
COPY --from=caddy:2.10.2@sha256:c3d7ee5d2b11f9dc54f947f68a734c84e9c9666c92c88a7f30b9cba5da182adb /usr/bin/caddy /usr/bin/caddy
RUN { getcap /usr/bin/caddy | grep -q . && setcap -r /usr/bin/caddy || true; } && test -z "$(getcap /usr/bin/caddy)"
COPY --chmod=u=rwX,go=rX Caddyfile /etc/caddy/Caddyfile
COPY --chmod=u=rwX,go=rX cors.d /etc/caddy/cors.d
COPY --from=site /site /srv/site
RUN chmod -R a+rX /srv/site
USER 65532:65532
ENV XDG_CONFIG_HOME=/config XDG_DATA_HOME=/data
ENTRYPOINT ["/usr/bin/caddy", "run", "--config", "/etc/caddy/Caddyfile", "--adapter", "caddyfile"]
