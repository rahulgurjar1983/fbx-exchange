FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot chrony && chown _chrony:_chrony /var/lib/chrony
COPY --chmod=u=rwX,go=rX chrony.conf /etc/chrony/chrony.conf
USER _chrony
ENTRYPOINT ["chronyd", "-d", "-x", "-U", "-f", "/etc/chrony/chrony.conf"]
