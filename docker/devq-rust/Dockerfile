ARG BASE=rust:1.89-bookworm
ARG TOOLCHAINS="1.89 1.99"

FROM ${BASE} AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY .cargo ./.cargo
COPY crates ./crates
RUN cargo build --release --locked -p busfactory-devq-runner

FROM ${BASE} AS sccache
ARG SCCACHE_VERSION=0.10.0
RUN cargo install sccache --version ${SCCACHE_VERSION} --locked --no-default-features --root /out

FROM ${BASE}
ARG TOOLCHAINS
RUN for toolchain in ${TOOLCHAINS}; do rustup toolchain install "$toolchain" --profile minimal -c clippy,rustfmt; done \
 && groupadd --gid 10001 devq \
 && useradd --uid 10001 --gid 10001 --create-home devq \
 && install -d -o devq -g devq /home/devq/.cargo /home/devq/.cargo/registry /home/devq/.cargo/git /home/devq/.sccache \
 && cp -a /usr/local/cargo/bin /home/devq/.cargo/bin \
 && chown -R devq:devq /home/devq/.cargo \
 && install -d -o devq -g devq /work
ENV CARGO_HOME=/home/devq/.cargo
ENV PATH=/home/devq/.cargo/bin:/usr/local/cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
COPY --from=build /src/target/release/devq-runner /usr/local/bin/devq-runner
COPY --from=sccache /out/bin/sccache /usr/local/bin/sccache
COPY --chmod=755 docker/devq-rust/check-rustup.sh /usr/local/bin/check-rustup.sh
USER 10001:10001
RUN /usr/local/bin/check-rustup.sh ${TOOLCHAINS}
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
