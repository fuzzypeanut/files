# Files backend workload image: a static musl binary in an empty (scratch) image.
# Builds natively for the runner's architecture; CI builds linux/amd64 and linux/arm64.
# Rust 1.100.1 (trixie), shared with the other native applications and the plugin template.
FROM rust@sha256:391b75c3f92c9be38199a8c5b93a4e05394f1b33e288aac99f327706f918a578 AS build
RUN apt-get update && apt-get install -y --no-install-recommends musl-tools=1.2.5-3.1~deb13u1 && rm -rf /var/lib/apt/lists/*
ENV CARGO_BUILD_JOBS=4
# cargo-auditable (MIT OR Apache-2.0, build stage only) embeds the dependency list in the binary (.dep-v0 section),
# so the release Trivy scan sees the Rust crates in the scratch image.
RUN cargo install --locked cargo-auditable@0.7.8
WORKDIR /src
# Build dependencies first (including the SDK at its pinned platform commit) so source edits reuse the layer.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && printf "fn main() {}\n" >src/main.rs
RUN target="$(uname -m)-unknown-linux-musl" && rustup target add "$target" && \
    CC=musl-gcc cargo auditable build --target "$target" --locked --release
COPY src src
COPY migrations migrations
RUN target="$(uname -m)-unknown-linux-musl" && touch src/main.rs && \
    CC=musl-gcc cargo auditable build --target "$target" --locked --release && \
    install -m 0555 "target/$target/release/fp-files" /fp-files

# Unit tests: `docker build --target test .` reuses the cached dependency layers above.
FROM build AS test
RUN target="$(uname -m)-unknown-linux-musl" && CC=musl-gcc cargo test --target "$target" --locked --release

FROM scratch AS runtime
COPY --from=build /fp-files /usr/local/bin/fp-files
COPY LICENSE NOTICE THIRD_PARTY_LICENSES.md /usr/share/licenses/fp-files/
USER 999:999
ENTRYPOINT ["/usr/local/bin/fp-files"]
