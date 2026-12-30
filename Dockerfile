# syntax=docker/dockerfile:1
FROM node:24-trixie-slim AS assets
WORKDIR /app
COPY package.json package-lock.json ./
RUN npm ci --ignore-scripts
COPY crates/templates ./crates/templates
COPY scripts/build-favorite-locales.mjs scripts/favorite-qr.mjs scripts/zip-worker.mjs scripts/import-manifest.mjs scripts/build-writing.mjs scripts/module-cards.mjs scripts/compose-tools.mjs scripts/writing-labels.json scripts/writing.mjs scripts/symbols.mjs scripts/unicode-license.txt scripts/forum-highlight.mjs scripts/precompress-assets.mjs scripts/fingerprint-assets.mjs scripts/build-image-editor.mjs scripts/exchange-brief.mjs scripts/media-editor.mjs scripts/media-avif.mjs scripts/compressible-extensions.txt ./scripts/
RUN --mount=type=cache,id=miro-assets-v1,target=/var/cache/miro-assets \
    MIRO_ASSET_CACHE=/var/cache/miro-assets npm run build

FROM debian:trixie-slim AS media-tools
ARG FFMPEG_VERSION=9.1
ARG FFMPEG_SHA256=1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433
ARG LIBAVIF_VERSION=1.4.2
ARG LIBAVIF_SHA256=2b645287340ba5a631d268b551dc2d72bd73ac33335962dd36dcdb6d8366921d
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates cmake curl nasm ninja-build pkg-config xz-utils \
    libaom-dev libdav1d-dev libjpeg-dev libmp3lame-dev libopus-dev libpng-dev libvpx-dev \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
RUN curl --fail --silent --show-error --location --retry 3 "https://ffmpeg.org/releases/ffmpeg-${FFMPEG_VERSION}.tar.xz" -o ffmpeg.tar.xz \
    && printf '%s  ffmpeg.tar.xz\n' "$FFMPEG_SHA256" | sha256sum --check \
    && mkdir ffmpeg && tar -xJf ffmpeg.tar.xz -C ffmpeg --strip-components=1 \
    && cd ffmpeg && ./configure --prefix=/opt/media --bindir=/opt/media/bin \
        --disable-autodetect --disable-debug --disable-doc --disable-ffplay --enable-zlib \
        --enable-libaom --enable-libdav1d --enable-libmp3lame --enable-libopus --enable-libvpx \
    && make -j"$(nproc)" && make install-progs
RUN curl --fail --silent --show-error --location --retry 3 "https://codeload.github.com/AOMediaCodec/libavif/tar.gz/refs/tags/v${LIBAVIF_VERSION}" -o libavif.tar.gz \
    && printf '%s  libavif.tar.gz\n' "$LIBAVIF_SHA256" | sha256sum --check \
    && mkdir libavif && tar -xzf libavif.tar.gz -C libavif --strip-components=1 \
    && curl --fail --silent --show-error --location --retry 3 'https://codeload.github.com/kmurray/libargparse/tar.gz/ee74d1b53bd680748af14e737378de57e2a0a954' -o libargparse.tar.gz \
    && printf '%s  libargparse.tar.gz\n' '7727b0498851e5b6a6fcd734eb667a8a231897e2c86a357aec51cc0664813060' | sha256sum --check \
    && mkdir -p libavif/ext/libargparse && tar -xzf libargparse.tar.gz -C libavif/ext/libargparse --strip-components=1 \
    && cmake -S libavif -B avif-build -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX=/opt/media -DBUILD_SHARED_LIBS=OFF -DAVIF_BUILD_APPS=ON \
        -DAVIF_LIBYUV=OFF -DAVIF_JPEG=SYSTEM -DAVIF_PNG=SYSTEM -DAVIF_CODEC_AOM=SYSTEM -DAVIF_CODEC_DAV1D=SYSTEM \
    && cmake --build avif-build --parallel "$(nproc)" && cmake --install avif-build

FROM debian:trixie-slim AS signing-tools
ARG GOST_ENGINE_VERSION=3.0.5
ARG GOST_ENGINE_SHA256=840e0dd419885fb59661bf8c306981113a8d0109e196e71995178754abb150b9
RUN apt-get update && apt-get install -y --no-install-recommends \
    build-essential ca-certificates cmake curl libssl-dev ninja-build openssl \
    && rm -rf /var/lib/apt/lists/*
WORKDIR /build
RUN curl -fsSL --retry 3 "https://codeload.github.com/gost-engine/engine/tar.gz/refs/tags/v${GOST_ENGINE_VERSION}" -o gost.tar.gz \
    && printf '%s  gost.tar.gz\n' "$GOST_ENGINE_SHA256" | sha256sum --check \
    && mkdir src && tar -xzf gost.tar.gz -C src --strip-components=1 \
    && cmake -S src -B build -G Ninja -DCMAKE_BUILD_TYPE=Release -DOPENSSL_ROOT_DIR=/usr -DOPENSSL_CRYPTO_LIBRARY="/usr/lib/$(gcc -dumpmachine)/libcrypto.so" -DOPENSSL_SSL_LIBRARY="/usr/lib/$(gcc -dumpmachine)/libssl.so" \
        -DGOST_BUILD_ENGINE=ON -DGOST_BUILD_PROVIDER=OFF -DOPENSSL_ENGINES_DIR=/opt/miro-gost \
    && cmake --build build --parallel "$(nproc)" --target gost_engine \
    && install -Dm755 "$(find build -name gost.so -print -quit)" /opt/miro-gost/gost.so \
    && OPENSSL_ENGINES=/opt/miro-gost openssl engine -t gost

FROM rust:trixie AS chef
WORKDIR /app
RUN apt-get update && apt-get install -y --no-install-recommends cmake clang lld && rm -rf /var/lib/apt/lists/*
COPY rust-toolchain.toml ./
RUN rustup show active-toolchain
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    cargo install cargo-chef --version 0.1.73 --locked

FROM chef AS planner
COPY Cargo.toml Cargo.lock ./
# Assets are built separately. CSS and JS edits must not invalidate Rust.
COPY --exclude=templates/static crates ./crates
RUN cargo chef prepare --recipe-path recipe.json

FROM chef AS builder
ENV SQLX_OFFLINE=true
ARG RUST_FRONTEND_JOBS=0
COPY --from=planner /app/recipe.json recipe.json
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    RUSTFLAGS="-Z unstable-options --jobs-frontend=${RUST_FRONTEND_JOBS} --jobs-backend=0 --jobs-linker=0 -C linker=clang -C link-arg=-fuse-ld=lld" \
    CARGO_BUILD_JOBS="$(nproc)" cargo chef cook --release --recipe-path recipe.json
COPY Cargo.toml Cargo.lock ./
# Assets are built separately. CSS and JS edits must not invalidate Rust.
COPY --exclude=templates/static crates ./crates
COPY migrations ./migrations
COPY integrations ./integrations
COPY docs/legal ./docs/legal
COPY docs/design/design-tokens.json ./docs/design/design-tokens.json
COPY docs/design/references/logo-planet-living-earth.svg ./docs/design/references/logo-planet-living-earth.svg
COPY scripts/compressible-extensions.txt ./scripts/
RUN --mount=type=cache,target=/usr/local/cargo/registry,sharing=locked \
    --mount=type=cache,target=/usr/local/cargo/git,sharing=locked \
    RUSTFLAGS="-Z unstable-options --jobs-frontend=${RUST_FRONTEND_JOBS} --jobs-backend=0 --jobs-linker=0 -C linker=clang -C link-arg=-fuse-ld=lld" \
    cargo build --locked --release --jobs "$(nproc)" --bin miropencart-app \
    && install -Dm755 target/release/miropencart-app /out/miropencart-app

FROM debian:trixie-slim AS runtime
RUN apt-get update && apt-get install -y --no-install-recommends \
    tesseract-ocr tesseract-ocr-rus zbar-tools poppler-utils python3 python3-dkim python3-dnspython ca-certificates curl tzdata imagemagick openssl libaom3 libdav1d7 libjpeg62-turbo libmp3lame0 libopus0 libpng16-16t64 libvpx9 \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -m -u 10001 appuser
WORKDIR /app
COPY --from=signing-tools /opt/miro-gost /opt/miro-gost
ENV OPENSSL_ENGINES=/opt/miro-gost
COPY --from=media-tools /opt/media/bin/ /usr/local/bin/
COPY --from=builder /out/miropencart-app /app/miropencart-app
COPY --from=assets /app/crates/templates/static /app/static
# Generate JPEGs once, without affecting AVIF delivery on the storefront.
RUN set -eu; for file in /app/static/editorial/*.avif /app/static/products/*.avif; do \
    avifdec -j 2 -q 90 "$file" "${file%.avif}-social.jpg" >/dev/null; \
    case "$file" in /app/static/products/*) \
      base=${file##*/}; social=/app/static/social/${base%.avif}.jpg; \
      if [ ! -s "$social" ]; then magick "${file%.avif}-social.jpg" -resize 1200x630 -background white -gravity center -extent 1200x630 -quality 88 "$social"; fi;; \
    esac; \
    done
RUN install -d -o appuser -g appuser /app/storage/public/images /app/storage/incoming /app/releases /app/monitor
ENV STATIC_DIR=/app/static
ENV MEDIA_DIR=/app/storage/public
ENV MEDIA_INCOMING_DIR=/app/storage/incoming
USER appuser
EXPOSE 8080
ENTRYPOINT ["/app/miropencart-app"]
