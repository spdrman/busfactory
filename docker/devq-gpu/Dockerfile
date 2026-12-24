ARG BASE=192.168.0.10:5000/devq-rust:3

FROM ${BASE}
USER root
RUN apt-get update \
 && apt-get install -y --no-install-recommends libvulkan1 vulkan-tools libegl1 \
 && rm -rf /var/lib/apt/lists/*
COPY docker/devq-gpu/nvidia_icd.json /etc/vulkan/icd.d/nvidia_icd.json
ENV NVIDIA_DRIVER_CAPABILITIES=compute,utility,graphics
USER 10001:10001
WORKDIR /home/devq
CMD ["/usr/local/bin/devq-runner"]
