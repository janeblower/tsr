# The compiler runs on the machine that builds and makes code for the one that will run it: no emulation.
# Not Alpine: there the machine that builds is musl too, and macros would get the linker meant for the target.
FROM --platform=$BUILDPLATFORM rust:1.101.0-slim-trixie AS tools
RUN apt-get update \
	&& apt-get install -y --no-install-recommends clang \
	&& rm -rf /var/lib/apt/lists/*
WORKDIR /src
COPY rust-toolchain.toml .
RUN rustup toolchain install

# What app/dancers/build.sh does. The size of the dancers and how many drawings there are in a beat can be changed.
FROM tools AS dancers
COPY app/dancers app/dancers
ARG DANCERS_HEIGHT=140
ARG DANCERS_PER_BEAT=6
RUN CXX=clang++ cargo run --release --locked --manifest-path app/dancers/Cargo.toml -- \
	/drawn "$DANCERS_HEIGHT" "$DANCERS_PER_BEAT"

FROM --platform=$BUILDPLATFORM node:24-slim AS page
WORKDIR /src/app/ui
COPY app/ui/package.json app/ui/pnpm-lock.yaml ./
RUN corepack enable && pnpm install --frozen-lockfile
COPY app/ui .
COPY app/sound/*.wasm /src/app/sound/
COPY --from=dancers /drawn /drawn
RUN node src/features/dancers/pack.ts /drawn public/dancers && pnpm build

FROM tools AS build
# The compiler of an ARM machine cannot link for amd64.
ENV CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld
COPY . .
COPY --from=page /src/app/ui/dist app/ui/dist
# Once for all platforms. No cache mounts: two builds at a time break the one of the registry, and one of
# "target" passes off older code as new.
RUN cargo fetch --locked
ARG TARGETARCH
RUN case $TARGETARCH in amd64) arch=x86_64 ;; arm64) arch=aarch64 ;; arm) arch=armv7 ;; esac \
	&& dist/build.sh "${arch:?no build for $TARGETARCH}"

# The bare files, for a release: docker build --target binary --output DIRECTORY .
FROM scratch AS binary
COPY --from=build /src/target/dist/tsr-linux-* /

FROM scratch
LABEL org.opencontainers.image.title="TSR" \
      org.opencontainers.image.description="Streaming torrent server with the TorrServer API" \
      org.opencontainers.image.source="https://github.com/janeblower/tsr" \
      org.opencontainers.image.licenses="GPL-3.0-or-later"
COPY --from=build /src/target/dist/tsr-linux-* /tsr
COPY LICENSE NOTICE LICENSES /licenses/
# By number: Kubernetes cannot tell whether a name is root. WORKDIR creates /data for this user,
# and a new volume takes its owner from there.
USER 65532:65532
WORKDIR /data
VOLUME /data
ENV TSR_DIR=/data TSR_LISTEN=0.0.0.0:8090
EXPOSE 8090
STOPSIGNAL SIGTERM
ENTRYPOINT ["/tsr"]
