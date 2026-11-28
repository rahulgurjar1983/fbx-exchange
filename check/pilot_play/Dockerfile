FROM debian:trixie-slim@sha256:a72b4433de1cf7d6bae0c4cee74d0547f58601a643b3375f070c51600d63b6b2
ARG DEBIAN_SNAPSHOT
COPY --from=snapshot apt-snapshot /usr/local/sbin/apt-snapshot
RUN apt-snapshot python3 python3-venv sudo acl openssl docker.io docker-cli docker-compose iptables procps systemd systemd-sysv systemd-resolved dbus iproute2
COPY --from=requirements ci-deploy-requirements.txt /tmp/requirements.txt
RUN python3 -m venv /opt/ansible && /opt/ansible/bin/pip install --no-cache-dir --require-hashes --only-binary=:all: -r /tmp/requirements.txt
ENV PATH=/opt/ansible/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENTRYPOINT ["sleep", "infinity"]
