FROM debian:bookworm-slim
COPY devq-runner-@ARCH@ /usr/local/bin/devq-runner
USER 10001:10001
WORKDIR /tmp
CMD ["/usr/local/bin/devq-runner"]
