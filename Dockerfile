# syntax=docker/dockerfile:1
# Local, single-architecture build (spec 12.3): `docker compose up --build` or `make docker`.

FROM rust:1.100-alpine AS build
ARG TARGETARCH
RUN apk add --no-cache musl-dev gcc ca-certificates
WORKDIR /src
COPY . .
RUN case "$TARGETARCH" in \
      amd64) ARCH=x86_64 ;; \
      arm64) ARCH=aarch64 ;; \
      *) echo "unsupported TARGETARCH '$TARGETARCH' (amd64 or arm64)" >&2; exit 1 ;; \
    esac \
 && rustup target add "$ARCH-unknown-linux-musl" \
 && cargo build --release --locked --target "$ARCH-unknown-linux-musl" \
 && cp "target/$ARCH-unknown-linux-musl/release/catnap" /catnap \
 && mkdir -p /out/data && chmod 0700 /out/data

FROM scratch
COPY --from=build /catnap /catnap
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY LICENSE THIRD_PARTY.md /usr/share/doc/catnap/
COPY --from=build --chown=10001:10001 /out/data /data
ENV CATNAP_DATA_DIR=/data \
    CATNAP_BIND=0.0.0.0:8787 \
    CATNAP_ALLOW_ANY_INTERFACE=1 \
    SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt
USER 10001:10001
VOLUME /data
EXPOSE 8787
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD ["/catnap", "healthcheck"]
ENTRYPOINT ["/catnap"]
CMD ["serve"]
