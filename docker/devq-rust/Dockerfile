# The reference devq worker image for Rust jobs (#416): the 1.89 toolchain, the runner at
# /usr/local/bin/devq-runner, and a non-root user. x86_64 is the qualified platform.
# Build from the repository root:  docker build -f docker/devq-rust/Dockerfile -t devq-rust .
# Push it to the pool's registry and approve it by digest, never by tag. docs/devq/RUNNER.md.
ARG BASE=rust:1.89-bookworm

FROM ${BASE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates ./crates
RUN cargo build --release --locked -p aibus-devq-runner

FROM ${BASE}
# `1.89` is a toolchain of its own to rustup, so a project that pins it would otherwise try to install
# it at job time.
RUN rustup toolchain install 1.89 --profile minimal -c clippy,rustfmt \
 && rustup component add clippy rustfmt \
 && groupadd --gid 10001 devq \
 && useradd --uid 10001 --gid 10001 --create-home devq \
 && install -d -o devq -g devq /home/devq/.cargo
# The toolchain stays root's and read-only to jobs; only the registry and git caches are theirs.
RUN chmod -R go-w /usr/local/cargo /usr/local/rustup
ENV CARGO_HOME=/home/devq/.cargo
COPY --from=build /src/target/release/devq-runner /usr/local/bin/devq-runner
USER 10001:10001
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
