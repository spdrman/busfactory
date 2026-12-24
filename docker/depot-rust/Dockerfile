ARG BASE=rust:1.89-bookworm
ARG TOOLCHAINS="1.89 1.99"

FROM ${BASE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
RUN cargo build --release --locked -p busfactory-depot-runner

FROM ${BASE} AS sccache
ARG SCCACHE_VERSION=0.10.0
RUN cargo install sccache --version ${SCCACHE_VERSION} --locked --no-default-features --root /out

FROM ${BASE}
ARG TOOLCHAINS
RUN for toolchain in ${TOOLCHAINS}; do rustup toolchain install "$toolchain" --profile minimal -c clippy,rustfmt; done \
 && groupadd --gid 10001 depot \
 && useradd --uid 10001 --gid 10001 --create-home depot \
 && install -d -o depot -g depot /home/depot/.cargo /home/depot/.cargo/registry /home/depot/.cargo/git /home/depot/.sccache \
 && cp -a /usr/local/cargo/bin /home/depot/.cargo/bin \
 && chown -R depot:depot /home/depot/.cargo \
 && install -d -o depot -g depot /work
ENV CARGO_HOME=/home/depot/.cargo
ENV PATH=/home/depot/.cargo/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
COPY --from=build /src/target/release/depot-runner /usr/local/bin/depot-runner
COPY --from=sccache /out/bin/sccache /usr/local/bin/sccache
COPY --chmod=755 docker/depot-rust/check-rustup.sh /usr/local/bin/check-rustup.sh
USER 10001:10001
RUN /usr/local/bin/check-rustup.sh ${TOOLCHAINS}
WORKDIR /home/depot
CMD ["/usr/local/bin/depot-runner"]
