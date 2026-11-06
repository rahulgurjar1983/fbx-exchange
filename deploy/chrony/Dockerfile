FROM alpine:3.22
RUN apk add --no-cache chrony
COPY chrony.conf /etc/chrony/chrony.conf
ENTRYPOINT ["chronyd", "-d", "-x", "-f", "/etc/chrony/chrony.conf"]
