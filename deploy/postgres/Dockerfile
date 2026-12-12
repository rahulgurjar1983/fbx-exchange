FROM postgres:17.6@sha256:00bc86618629af00d2937fdc5a5d63db3ff8450acf52f0636ec813c7f4902929
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot --chmod=755 apt-snapshot /usr/local/sbin/apt-snapshot
RUN rm -f /etc/apt/sources.list.d/pgdg.list && apt-snapshot ca-certificates pgbackrest age \
    && pgbackrest version && age --version \
    && install -d -o postgres -g postgres -m 700 /var/log/pgbackrest /var/spool/pgbackrest
