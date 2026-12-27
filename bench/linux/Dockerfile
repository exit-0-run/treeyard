# Linux image for the landing load test: TreeYard (Rust) and gitai (Go, bundled Git) side by side.
# Used by bench/linux/run.sh.
FROM golang:1.26-bookworm
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config cmake meson ninja-build gettext python3 curl openssl git procps \
      libcurl4-openssl-dev libssl-dev zlib1g-dev libpcre2-dev libexpat1-dev \
    && rm -rf /var/lib/apt/lists/*
RUN useradd -m bench && mkdir -p /work /gitai /bench && chown bench:bench /work /gitai /bench
USER bench
ENV PATH=/home/bench/.cargo/bin:/usr/local/go/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
RUN curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable
WORKDIR /work
