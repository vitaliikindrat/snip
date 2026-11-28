# snip-server as a static binary in an empty image.
#   docker build -t snip-server .
#   docker run -e SNIP_TOKEN=... -p 7647:7647 -v snip-data:/data snip-server
FROM rust:1-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked --package snip-server \
    && mkdir /data

FROM scratch
COPY --from=build /src/target/release/snip-server /snip-server
# An empty, writable /data for runs without a volume; a named volume inherits it.
COPY --from=build --chown=65532:65532 /data /data
USER 65532:65532
ENV SNIP_DATA=/data SNIP_LISTEN=0.0.0.0:7647
EXPOSE 7647
VOLUME /data
ENTRYPOINT ["/snip-server"]
