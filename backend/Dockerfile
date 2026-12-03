FROM rust:1-bookworm AS build
RUN apt-get update && apt-get install -y --no-install-recommends pkg-config libssl-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY migrations migrations
COPY src src
RUN cargo build --release --locked

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates libssl3 \
    && rm -rf /var/lib/apt/lists/* \
    && install -d -m 0700 -o 10001 -g 10001 /data
COPY --from=build /src/target/release/typewords-server /usr/local/bin/typewords-server
USER 10001:10001
ENV TW_LISTEN=0.0.0.0:8092 TW_DATABASE=/data/typewords.sqlite
EXPOSE 8092
ENTRYPOINT ["/usr/local/bin/typewords-server"]
CMD ["serve"]
