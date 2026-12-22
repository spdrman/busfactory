ARG BASE=rust:1.89-bookworm

FROM ${BASE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
RUN cargo build --release --locked -p busfactory-devq-runner

FROM ${BASE}
RUN rustup toolchain install 1.89 --profile minimal -c clippy,rustfmt \
 && rustup component add clippy rustfmt \
 && groupadd --gid 10001 devq \
 && useradd --uid 10001 --gid 10001 --create-home devq \
 && install -d -o devq -g devq /home/devq/.cargo
ENV CARGO_HOME=/home/devq/.cargo
COPY --from=build /src/target/release/devq-runner /usr/local/bin/devq-runner
USER 10001:10001
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
