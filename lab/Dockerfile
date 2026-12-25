FROM debian:trixie-slim
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends linux-image-amd64 busybox-static kmod cpio mariadb-server-core mariadb-client-core python3 python3-pil chromium-headless-shell chromium-driver python3-selenium fonts-liberation iproute2 unzip && rm -rf /var/lib/apt/lists/*
