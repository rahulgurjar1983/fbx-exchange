FROM ubuntu:24.04@sha256:9c7f200c07e3d4a03e7249d2c16bf66a51120fb876aa2242cf31451412543289
ARG UBUNTU_SNAPSHOT=20261101T000000Z
RUN apt-get -qq -o Acquire::Retries=5 update \
 && DEBIAN_FRONTEND=noninteractive apt-get -qq -o Acquire::Retries=5 install -y --no-install-recommends ca-certificates \
 && sed -i "s|http://archive.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/$UBUNTU_SNAPSHOT/|; s|http://security.ubuntu.com/ubuntu/|https://snapshot.ubuntu.com/ubuntu/$UBUNTU_SNAPSHOT/|" /etc/apt/sources.list.d/ubuntu.sources \
 && ! grep -q 'archive.ubuntu.com\|security.ubuntu.com' /etc/apt/sources.list.d/ubuntu.sources \
 && apt-get -qq -o Acquire::Retries=5 update \
 && DEBIAN_FRONTEND=noninteractive apt-get -qq -o Acquire::Retries=5 install -y --no-install-recommends \
    systemd systemd-sysv systemd-resolved dbus udev python3 python3-apt python3-venv e2fsprogs util-linux iproute2 openssh-server sudo gnupg chrony docker.io unzip \
 && rm -rf /var/lib/apt/lists/*
COPY --from=requirements ci-deploy-requirements.txt /tmp/requirements.txt
RUN python3 -m venv /opt/ansible && /opt/ansible/bin/pip install --no-cache-dir --require-hashes --only-binary=:all: -r /tmp/requirements.txt
RUN systemctl mask chrony.service systemd-timesyncd.service systemd-udev-trigger.service
COPY fence-init /usr/local/sbin/fence-init
ENV PATH=/opt/ansible/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
ENTRYPOINT ["/usr/local/sbin/fence-init"]
