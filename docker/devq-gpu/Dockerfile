ARG BASE

FROM ${BASE}
USER root
RUN apt-get update \
 && apt-get install -y --no-install-recommends libvulkan1 mesa-vulkan-drivers vulkan-tools \
 && rm -rf /var/lib/apt/lists/*
ENV NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics
COPY --chmod=755 docker/devq-gpu/list-adapters.sh /usr/local/bin/list-adapters.sh
USER 10001:10001
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
