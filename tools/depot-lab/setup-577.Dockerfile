FROM debian:bookworm-slim
COPY depot-runner-@ARCH@ /usr/local/bin/depot-runner
USER 10001:10001
WORKDIR /tmp
CMD ["/usr/local/bin/depot-runner"]
