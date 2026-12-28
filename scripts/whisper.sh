# shellcheck shell=sh
# Builds whisper-cli, for transcripts on this server, into whisper/ in the clone: the whisper.cpp
# version and options the Docker image uses, rebuilt only when that version changes. It is linked into
# venv/bin, which the service has on its PATH. Source it after scripts/ui.sh, from the clone.

build_whisper() {
  tag=$(sed -n 's|.*--branch \(v[0-9.]*\) https://github.com/ggml-org/whisper.cpp.*|\1|p' Dockerfile)
  # empty for 0.2.0 and older
  commit=$(sed -n 's|.*git -C /whisper rev-parse HEAD)" = \([0-9a-f]*\) .*|\1|p' Dockerfile)
  if [ "$(cat whisper/.tag 2>/dev/null)" != "$tag" ]; then
    rm -rf whisper
    run "Downloading whisper.cpp $tag" git clone --quiet --depth 1 --branch "$tag" https://github.com/ggml-org/whisper.cpp whisper
    [ -z "$commit" ] || [ "$(git -C whisper rev-parse HEAD)" = "$commit" ] || fail "whisper.cpp $tag isn't commit $commit any more"
    [ -x whisper/build/bin/whisper-cli ] || note "Building whisper.cpp takes a few minutes the first time."
    run "Building whisper.cpp" sh -c 'cd whisper && cmake -B build -DBUILD_SHARED_LIBS=OFF -DGGML_OPENMP=OFF \
      -DWHISPER_BUILD_TESTS=OFF -DWHISPER_BUILD_SERVER=OFF && cmake --build build --config Release -j --target whisper-cli'
    echo "$tag" >whisper/.tag
  fi
  ln -sf "$PWD/whisper/build/bin/whisper-cli" venv/bin/whisper-cli
  ok "whisper.cpp $tag (transcripts on this server)"
}
