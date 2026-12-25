FROM docker.io/library/ubuntu:24.04
RUN apt-get update -qq && apt-get install -y -qq --no-install-recommends \
  build-essential gcc-x86-64-linux-gnu g++-x86-64-linux-gnu binutils-x86-64-linux-gnu \
  ca-certificates cmake curl git perl pkg-config protobuf-compiler libprotobuf-dev python3
ENV RUSTUP_HOME=/usr/local/rustup PATH=/usr/local/cargo/bin:$PATH
RUN curl -fsSL https://sh.rustup.rs | CARGO_HOME=/usr/local/cargo sh -s -- -y --profile minimal --default-toolchain 1.100.1 --target x86_64-unknown-linux-gnu
ENV CARGO_HOME=/usr/local/cargo \
  CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=x86_64-linux-gnu-gcc \
  CC_x86_64_unknown_linux_gnu=x86_64-linux-gnu-gcc \
  CXX_x86_64_unknown_linux_gnu=x86_64-linux-gnu-g++ \
  AR_x86_64_unknown_linux_gnu=x86_64-linux-gnu-ar \
  CARGO_PROFILE_RELEASE_OPT_LEVEL=1 CARGO_PROFILE_RELEASE_LTO=false CARGO_PROFILE_RELEASE_CODEGEN_UNITS=256 \
  CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
RUN printf '.globl pidfd_spawnp\n.hidden pidfd_spawnp\n.set pidfd_spawnp, 0\n.globl pidfd_getpid\n.hidden pidfd_getpid\n.set pidfd_getpid, 0\n.section .note.GNU-stack,"",@progbits\n' | x86_64-linux-gnu-as -o /usr/local/share/glibc-floor.o && \
  printf '#!/bin/sh\nfor argument in "$@"; do [ "$argument" = -shared ] && exec x86_64-linux-gnu-gcc "$@"; done\nexec x86_64-linux-gnu-gcc "$@" /usr/local/share/glibc-floor.o\n' >/usr/local/bin/floor-gcc && chmod +x /usr/local/bin/floor-gcc
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER=floor-gcc
WORKDIR /src
