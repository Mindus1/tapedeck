FROM node:26-alpine@sha256:5f34ae846dc28d3666d2929d94301a3cf79ca946c36f467525ee869dfb171e33 AS web
# Node ships without corepack since 25; it installs the pnpm version package.json names, by its checksum there
ADD --checksum=sha256:6d6d915f2ff791d251248003ba839842735be525adec278f7058755c51f5ef60 \
    https://registry.npmjs.org/corepack/-/corepack-0.37.0.tgz /tmp/corepack.tgz
RUN mkdir /opt/corepack && tar -xzf /tmp/corepack.tgz -C /opt/corepack --strip-components 1 \
 && node /opt/corepack/dist/corepack.js enable --install-directory /usr/local/bin
WORKDIR /web
COPY web/package.json web/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY web .
# static export -> /web/out
RUN pnpm build
# the licenses of what the image distributes (THIRD-PARTY.md)
COPY scripts/third-party.py /
RUN apk add --no-cache python3 && python3 /third-party.py web > /licenses.txt

# Alpine like the runtime image (musl)
FROM rust:1-alpine@sha256:1906bb6dd3d6de828a5b0707f06fb35c1f1de4e79c3bceb0193df54e7caa6d32 AS backend
RUN apk add --no-cache musl-dev python3
WORKDIR /backend
# the dependencies in a layer of their own, which a change to Tapedeck's code leaves alone
COPY backend/Cargo.toml backend/Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -r src
COPY backend .
# cargo goes by file times, and the stand-in above is newer than the checkout
RUN touch src/main.rs src/lib.rs && cargo build --release --locked
COPY scripts/third-party.py /
RUN python3 /third-party.py crates > /licenses.txt

# whisper.cpp for local transcripts, built on the runtime's base so its C++ library matches. ggml optimizes for the
# CPU it is built on; PORTABLE=1 builds for others too: any x86 since about 2013 (x86-64-v3, AVX2), any 64-bit ARM.
FROM python:3.15-alpine3.25@sha256:13776e2caf0d34b5e76aedb7cec8682d4912b694e2cfda15ec7391124c1d211b AS whisper
ARG TARGETARCH
ARG PORTABLE=""
RUN apk add --no-cache build-base cmake git
# the commit is checked, since a tag can be moved
RUN git clone --depth 1 --branch v1.9.6 https://github.com/ggml-org/whisper.cpp /whisper \
 && [ "$(git -C /whisper rev-parse HEAD)" = 96ec4d9823e9d0211944172da35f9f29134af990 ]
WORKDIR /whisper
RUN if [ -n "$PORTABLE" ]; then set -- -DGGML_NATIVE=OFF; fi \
 && if [ -n "$PORTABLE" ] && [ "$TARGETARCH" = amd64 ]; then \
      set -- "$@" -DGGML_AVX=ON -DGGML_AVX2=ON -DGGML_FMA=ON -DGGML_F16C=ON -DGGML_BMI2=ON; \
    fi \
 && cmake -B build -DBUILD_SHARED_LIBS=OFF -DGGML_OPENMP=OFF -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF "$@" \
 && cmake --build build --config Release -j --target whisper-cli

# The Alpine release is pinned: it brings ffmpeg (9.1 in 3.25), whose changes Tapedeck's files depend on. Dependabot
# proposes the next one as a pull request, which the image's smoke test then checks. Base images are pinned by digest,
# which Dependabot keeps current too.
FROM python:3.15-alpine3.25@sha256:13776e2caf0d34b5e76aedb7cec8682d4912b694e2cfda15ec7391124c1d211b
SHELL ["/bin/ash", "-eo", "pipefail", "-c"]
ARG TARGETARCH
# curl reaches Kick, which turns away Tapedeck's own HTTP client; yt-dlp downloads past YouTube
# streams and needs Node for YouTube's player; Intel's GPU drivers for transcodes (VAAPI, Quick Sync), which Alpine has
# for x86_64 only. Nothing runs pip later, and its vendored copies of urllib3, msgpack and setuptools (also in
# ensurepip's wheel) are what image scans find outdated, so it goes once streamlink and yt-dlp are in. Their versions are
# in docker/requirements.in; requirements.txt, with every dependency's hashes, is pip-compiled from it in this image.
COPY docker/requirements.txt /tmp/requirements.txt
RUN apk add --no-cache ffmpeg curl tzdata libstdc++ xz nodejs \
 && if [ "${TARGETARCH:-amd64}" = amd64 ]; then apk add --no-cache intel-media-driver onevpl-intel-gpu; fi \
 && pip install --no-cache-dir --require-hashes -r /tmp/requirements.txt \
 && rm /tmp/requirements.txt \
 && pip uninstall -y pip \
 && rm -rf /usr/local/lib/python3*/ensurepip
# s6-overlay as PID 1: it supervises Tapedeck and runs it as PUID:PGID when they are set (docker/s6-overlay)
RUN case "${TARGETARCH:-amd64}" in \
      amd64) arch=x86_64 sum=e6befcc96a437a3831386ecfc51808c5d3e939dc5fe3c02ae9284599e8aa2408 ;; \
      arm64) arch=aarch64 sum=b17f17a82e7a515c682a91edaf2ffdabb73f891981b6c1fd712115693a2f8b4c ;; \
      *) echo "s6-overlay: no build for $TARGETARCH" && exit 1 ;; \
    esac \
 && base=https://github.com/just-containers/s6-overlay/releases/download/v3.2.3.2 \
 && wget -qO /tmp/noarch.tar.xz "$base/s6-overlay-noarch.tar.xz" \
 && wget -qO /tmp/arch.tar.xz "$base/s6-overlay-$arch.tar.xz" \
 && echo "5379750ed30a84bbd2e2dd74847ba6b5bd29cd0b2e3ea2ec58049b57eb2eda12  /tmp/noarch.tar.xz" | sha256sum -c - \
 && echo "$sum  /tmp/arch.tar.xz" | sha256sum -c - \
 && xz -dc /tmp/noarch.tar.xz | tar -C / -xpf - \
 && xz -dc /tmp/arch.tar.xz | tar -C / -xpf - \
 && rm /tmp/noarch.tar.xz /tmp/arch.tar.xz
COPY docker/s6-overlay/ /etc/s6-overlay/
RUN chmod +x /etc/s6-overlay/scripts/init-tapedeck /etc/s6-overlay/s6-rc.d/tapedeck/run
COPY --from=whisper /whisper/build/bin/whisper-cli /usr/local/bin/
COPY --from=backend /backend/target/release/tapedeck /usr/local/bin/
COPY --from=web /web/out /app/web
COPY LICENSE THIRD-PARTY.md docs/licenses/ /usr/share/licenses/tapedeck/
COPY --from=backend /licenses.txt /usr/share/licenses/tapedeck/server.txt
COPY --from=web /licenses.txt /usr/share/licenses/tapedeck/web.txt
COPY --from=whisper /whisper/LICENSE /usr/share/licenses/tapedeck/whisper.cpp.txt
# a PUID/PGID that can't be used stops the container instead of running as root; the first chown of a big
# config folder may take a while
# TAPEDECK_IMAGE: Settings warns while this image runs Tapedeck as root, which PUID/PGID change, and turns tool updates off
ENV BIND=0.0.0.0:8080 WEB_DIR=/app/web CONFIG_DIR=/config RECORDINGS_DIR=/recordings TAPEDECK_IMAGE=1 \
    S6_BEHAVIOUR_IF_STAGE2_FAILS=2 S6_CMD_WAIT_FOR_SERVICES_MAXTIME=0
# shown under Settings › Backup and system
ARG GIT_COMMIT=""
ENV GIT_COMMIT=$GIT_COMMIT
EXPOSE 8080
ENTRYPOINT ["/init"]
