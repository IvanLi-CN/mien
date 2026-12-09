# syntax=docker/dockerfile:1.29.0@sha256:572cebbc2b15e6f84c077742952674889cb63cd5e9b80abdffcbe587b6f19183
# Harness image for the IPv6-only egress fixture.
#
# It reuses `deploy/docker/build.sh --target runtime-base`, so the OS layer and
# Chromium dependencies are the production image's exact pinned Debian base and
# apt list. The caller stages the verified Chromium archive, the verified Xray
# binary and the test binary beside this Dockerfile; nothing is downloaded here.

ARG RUNTIME_BASE=mien-ipv6-runtime-base
FROM ${RUNTIME_BASE}

ARG CHROMIUM_SHA256
ARG CHROMIUM_ARCHIVE=chromium.tar.xz
ARG XRAY_BINARY=xray
ARG TEST_BINARY=ipv6-egress
ARG SERVER_PAGE_PROBE_BINARY=network-canary
ARG MANIFEST=manifest.json

COPY ${CHROMIUM_ARCHIVE} /tmp/chromium.tar.xz
COPY ${XRAY_BINARY} /opt/mien/xray/xray
COPY ${TEST_BINARY} /usr/local/bin/ipv6-egress
COPY ${SERVER_PAGE_PROBE_BINARY} /usr/local/bin/network-canary
COPY ${MANIFEST} /opt/mien/manifest.json

RUN test -n "${CHROMIUM_SHA256}" \
 && echo "${CHROMIUM_SHA256}  /tmp/chromium.tar.xz" | sha256sum -c - \
 && mkdir -p /opt/mien/chromium \
 && tar -xJf /tmp/chromium.tar.xz --strip-components=1 -C /opt/mien/chromium \
 && test -x /opt/mien/chromium/chrome \
 && test -x /opt/mien/xray/xray \
 && chmod 0755 /opt/mien/xray/xray /usr/local/bin/ipv6-egress \
      /usr/local/bin/network-canary \
 && rm -f /tmp/chromium.tar.xz

# The production image runs the kernel as 10001. The harness must do the same:
# Chromium's namespace sandbox and the product's Linux isolation probe are part
# of what this fixture measures.
RUN groupadd --gid 10001 mien \
 && useradd --uid 10001 --gid 10001 --create-home --home-dir /data/home \
      --shell /usr/sbin/nologin mien \
 && mkdir -p /data/home \
 && chown -R 10001:10001 /data/home

USER 10001:10001
ENTRYPOINT ["/usr/local/bin/ipv6-egress"]
CMD ["--nocapture", "--test-threads=1"]
