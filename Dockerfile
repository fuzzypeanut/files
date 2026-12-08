# Rust 1.100.1 (trixie), shared with the other native applications.
FROM rust@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS build
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools=1.2.5-3.1~deb13u1 && rm -rf /var/lib/apt/lists/*
WORKDIR /src/components/files
COPY components/sdk-rust /src/components/sdk-rust
COPY components/files/Cargo.toml components/files/Cargo.lock ./
RUN mkdir src && printf "fn main() {}\n" >src/main.rs
RUN target="$(uname -m)-unknown-linux-musl" && rustup target add "$target" && \
    CC=musl-gcc cargo build --target "$target" --locked --release
COPY components/files/src src
COPY components/files/migrations migrations
RUN target="$(uname -m)-unknown-linux-musl" && touch src/main.rs && \
    CC=musl-gcc cargo build --target "$target" --locked --release && \
    install -m 0555 "target/$target/release/fp-files" /fp-files

FROM scratch
COPY --from=build /fp-files /usr/local/bin/fp-files
USER 999:999
ENTRYPOINT ["/usr/local/bin/fp-files"]
