ARG BASE=rust:1.89-bookworm
ARG RUNTIME=debian:bookworm-slim

FROM ${BASE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
RUN cargo build --release --locked -p busfactory

FROM ${RUNTIME}
RUN groupadd --gid 10001 depot \
 && useradd --uid 10001 --gid 10001 --no-create-home depot
COPY --from=build /src/target/release/busfactory /usr/local/bin/busfactory
USER 10001:10001
