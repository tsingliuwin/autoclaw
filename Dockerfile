# AutoClaw as a container image: one executable linked against musl on
# Alpine, run by a user without privileges, with the built-in skills inside
# the executable.
#
# Two variants, chosen with FEATURES:
#   render   (default) — the rendering engine, with CJK and colour-emoji
#                        fonts, so render_image, render_pdf and
#                        `autoclaw render` draw Chinese text and emoji.
#   minimal             — no rendering engine, no fonts and no built-in
#                        skills (they all end in a rendering): the
#                        smallest image, for machines that only run tasks.
#
#   docker build -t autoclaw .
#   docker build --build-arg FEATURES=minimal -t autoclaw:minimal .
#
# Where the downloads of the build are slow or unreliable, two arguments
# name mirrors instead of the default servers:
#   --build-arg ALPINE_MIRROR=https://mirrors.example.org/alpine
#   --build-arg CRATES_MIRROR=https://crates.example.org/index/

ARG ALPINE=3.21

# --- Build stage: compile the Rust program. Alpine's own C library is musl,
# so the program is linked against it and the runtime stage, the same
# Alpine, has the C library it needs ---
FROM rust:1-alpine${ALPINE} AS build
ARG FEATURES=render
ARG CRATES_MIRROR=
WORKDIR /src

# A change in the sources then only rebuilds the program, not its
# dependencies.
COPY Cargo.toml Cargo.lock build.rs ./
COPY src ./src
COPY assets ./assets
COPY skills ./skills

# The registry and the build directory are the builder's caches, not layers
# of the image.
RUN --mount=type=cache,target=/root/.cargo/registry \
    --mount=type=cache,target=/src/target \
    set -eu; \
    if [ -n "$CRATES_MIRROR" ]; then \
      mkdir -p /root/.cargo; \
      printf '[source.crates-io]\nreplace-with = "mirror"\n\n[source.mirror]\nregistry = "%s"\n' "$CRATES_MIRROR" \
        > /root/.cargo/config.toml; \
    fi; \
    case "$FEATURES" in \
      render) flags="" ;; \
      minimal) flags="--no-default-features" ;; \
      *) echo "unknown FEATURES '$FEATURES' (render or minimal)" >&2; exit 1 ;; \
    esac; \
    cargo build --release --locked $flags; \
    install -m 755 target/release/autoclaw /usr/local/bin/autoclaw

# --- Runtime stage ---
FROM alpine:${ALPINE}
ARG FEATURES=render
ARG ALPINE_MIRROR=
# The user's ~/.autoclaw is created here, by the image: when a configuration
# file is mounted into a directory that does not exist yet, Docker creates
# that directory owned by root, and the user of the image could not
# unpack the built-in skills into it.
RUN set -eu; \
    if [ -n "$ALPINE_MIRROR" ]; then \
      sed -i "s#https://dl-cdn.alpinelinux.org#${ALPINE_MIRROR}#g" /etc/apk/repositories; \
    fi; \
    apk add --no-cache ca-certificates; \
    case "$FEATURES" in \
      render) apk add --no-cache font-noto-cjk font-noto-emoji ;; \
      minimal) ;; \
    esac; \
    adduser -D -u 10001 -h /home/autoclaw autoclaw; \
    mkdir -p /work /usr/share/autoclaw /home/autoclaw/.autoclaw; \
    chown autoclaw:autoclaw /work /home/autoclaw/.autoclaw
COPY --from=build /usr/local/bin/autoclaw /usr/local/bin/autoclaw
# The licence of the program and the notices for its third-party parts,
# among them the built-in Geist font, with the font's licence text.
COPY LICENSE THIRD_PARTY_LICENSES.md assets/fonts/LICENSE-Geist.txt /usr/share/autoclaw/

ENV HOME=/home/autoclaw
USER autoclaw
WORKDIR /work

# `docker run --rm autoclaw -n "<task>"` runs one task; without arguments
# the agent reads tasks from standard input.
ENTRYPOINT ["autoclaw"]
