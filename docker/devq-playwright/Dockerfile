ARG BASE
ARG RUST=rust:1.89-bookworm

FROM ${RUST} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
RUN cargo build --release --locked -p busfactory-devq-runner

FROM ${BASE}
USER root
RUN getent group 10001 >/dev/null || groupadd --gid 10001 devq; \
    getent passwd 10001 >/dev/null || useradd --uid 10001 --gid 10001 --create-home devq; \
    install -d -o 10001 -g 10001 /work
COPY --from=build /src/target/release/devq-runner /usr/local/bin/devq-runner
USER 10001:10001
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
