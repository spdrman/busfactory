FROM debian:bookworm-slim
RUN groupadd --gid 10001 devq && useradd --uid 10001 --gid 10001 --create-home devq
COPY devq-runner /usr/local/bin/devq-runner
USER 10001:10001
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
