# An AppImage bundles the app's libraries but NOT glibc, and glibc is backward-compatible only. Building
# on Ubuntu 22.04 (glibc 2.35) gives an AppImage that runs on 22.04 and every newer distro; a native
# build on this host (glibc 2.43) would not start on 22.04/24.04.
FROM ubuntu:22.04@sha256:0d779ea97881505f5ef0039336ee85edba27519bdba968c284c86ee066a973c8

ENV DEBIAN_FRONTEND=noninteractive

# Build toolchain + AppImage packaging tools, plus the dlopen'd windowing libs we force-bundle (their
# 22.04 versions keep the AppImage 22.04-compatible).
RUN apt-get update && apt-get install -y --no-install-recommends \
      build-essential pkg-config curl ca-certificates file xz-utils binutils desktop-file-utils \
      libwayland-client0 libwayland-cursor0 libxkbcommon0 \
      libx11-6 libx11-xcb1 libxcb1 libxcb-dri3-0 \
    && rm -rf /var/lib/apt/lists/*

# Rust 1.92.0 via a pinned rustup (22.04's packaged rustc is too old). std links statically, so this
# does not raise the glibc floor.
ENV RUSTUP_HOME=/opt/rust CARGO_HOME=/opt/cargo PATH=/opt/cargo/bin:$PATH
ARG RUSTUP_VERSION=1.29.0
ARG RUSTUP_SHA256=4acc9acc76d5079515b46346a485974457b5a79893cfb01112423c89aeb5aa10
RUN curl --proto '=https' --tlsv1.2 -fsS -o /tmp/rustup-init \
      "https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/x86_64-unknown-linux-gnu/rustup-init" \
    && echo "${RUSTUP_SHA256}  /tmp/rustup-init" | sha256sum -c - \
    && chmod +x /tmp/rustup-init \
    && /tmp/rustup-init -y --default-toolchain 1.92.0 --profile minimal \
    && rm /tmp/rustup-init \
    && rustup component add --toolchain 1.92.0 clippy rustfmt \
    && rustc --version && cargo --version

ENV APPIMAGE_EXTRACT_AND_RUN=1
WORKDIR /src/phenomesh
