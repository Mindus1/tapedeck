#!/bin/sh
# Starts an image and checks that the server, its web UI and the programs it runs work: scripts/smoke-test.sh <image>
set -eu

container=$(docker run -d -p 127.0.0.1::8080 "$1")
trap 'docker rm -f "$container" >/dev/null' EXIT
fail() {
  echo "✗ $1" >&2
  docker logs "$container" >&2
  exit 1
}

base=http://$(docker port "$container" 8080/tcp | head -n 1)
for _ in $(seq 30); do
  ! curl -fsS "$base/api/auth/me" >/dev/null 2>&1 || break
  sleep 1
done
curl -fsS "$base/" | grep -q "<title>Tapedeck" || fail "The web UI isn't served"

system=$(curl -fsS "$base/api/system") || fail "/api/system doesn't answer"
missing=$(echo "$system" | jq -r '.tools[] | select(.installed | not) | .name')
[ -z "$missing" ] || fail "Missing in the image: $missing"

# a CPU it wasn't built for ends whisper-cli with SIGILL, exit code 132
code=0
docker exec "$container" whisper-cli --help >/dev/null 2>&1 || code=$?
[ "$code" -lt 128 ] || fail "whisper-cli crashed with exit code $code"

# This ffmpeg keeps a chapter of hours with the options Tapedeck writes MP4s with (finalize::MP4_OUT). Without
# -movie_timescale, ffmpeg 9 times the chapter track in 1/720000 once the sound is encoded again, as the sound repair
# does, and a chapter over about 99 minutes comes out wrong.
chapters=$(docker exec "$container" sh -c 'cd /tmp \
  && printf ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=7000000\ntitle=Long\n" > ch.ffmeta \
  && ffmpeg -v error -f lavfi -i testsrc2=s=64x64:r=30:d=1 -f lavfi -i sine=r=48000:d=1 -c:v libx264 -c:a aac -f mpegts ch.ts \
  && ffmpeg -v error -i ch.ts -i ch.ffmeta -map 0:v -map 0:a -map_chapters 1 -c copy -c:a aac \
       -movflags +faststart -movie_timescale 1000 ch.mp4 \
  && ffprobe -v error -show_entries chapter=end_time:chapter_tags=title -of csv=p=0 ch.mp4')
[ "$chapters" = "7000.000000,Long" ] || fail "A chapter of hours comes out as '$chapters'"

echo "✓ $1 works"
