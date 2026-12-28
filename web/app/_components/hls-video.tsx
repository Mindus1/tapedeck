import { type RefObject, useEffect, useEffectEvent, useRef } from "react";

// hls.js on the video, while it runs: `stop` hands the video back (to play the playlist natively), `start` takes it
// again at a position
type HlsControl = { stop: () => void; start: (position: number) => void };

// how long until a server that gave no answer is asked again, after hls.js's own tries (some seconds)
const RETRY = 2000;

// A running recording's HLS playlist on the player's <video>, loaded only when needed. `src` null: the video plays
// something else. `startAt` is where it starts, in seconds; -1 is the newest video. What it returns holds hls.js's
// control while hls.js plays it, null where the browser plays the playlist itself.
export function useHls(videoRef: RefObject<HTMLVideoElement | null>, src: string | null, startAt: number, onFailed: () => void) {
  const failed = useEffectEvent(onFailed);
  const control = useRef<HlsControl | null>(null);
  useEffect(() => {
    const video = videoRef.current;
    if (!video || !src) return;
    let hls: import("hls.js").default | undefined;
    let cancelled = false;
    let retry: ReturnType<typeof setTimeout> | undefined;
    // hls.js wherever it runs: Chrome's own HLS player reads a growing playlist once and stops at its end. Its file is gone
    // when the server was updated under an open page.
    import("hls.js").then(({ default: Hls }) => {
      if (cancelled) return;
      if (!Hls.isSupported()) {
        video.src = src; // iOS Safari, whose player follows live playlists
        if (startAt > 0) video.addEventListener("loadedmetadata", () => (video.currentTime = startAt), { once: true });
        return;
      }
      // A part filled in while recording (YouTube's rewind window) reshuffles the playlist, which hls.js
      // can't follow: start over from the new one, a few times in a row before giving up. What came in before the
      // segment that was playing (`shown`, and how far into it) moved its time, so the segment says where to go on.
      let failures = 0;
      const start = (position: number, playing: boolean, shown?: { segment?: string; into: number }) => {
        // LL-HLS, hls.js's default: it follows the newest parts. The archive stays seekable and the live edge is
        // the viewer's choice; the player catches up itself (hls.js would reset any speed other than 1).
        const player = new Hls({ startPosition: position });
        hls = player;
        player.on(Hls.Events.FRAG_BUFFERED, () => (failures = 0));
        player.on(Hls.Events.MANIFEST_PARSED, () => {
          // loading starts after this
          const moved = shown && player.levels[0].details?.fragments.find((f) => f.relurl === shown.segment);
          if (moved) player.config.startPosition = moved.start + shown.into;
          if (playing) video.play().catch(() => {});
        });
        player.on(Hls.Events.ERROR, (_, data) => {
          if (!data.fatal || cancelled) return;
          // No answer, or a proxy's instead of it: the server restarts, or this device just woke up. What is loaded stays
          // and plays on, and loading goes on once there is an answer, however long that takes.
          const reshuffled = data.details === Hls.ErrorDetails.LEVEL_PARSING_ERROR;
          if (data.type === Hls.ErrorTypes.NETWORK_ERROR && !reshuffled && (!data.response?.code || data.response.code >= 500)) {
            clearTimeout(retry);
            retry = setTimeout(() => (player.levels.length > 0 ? player.startLoad() : player.loadSource(src)), RETRY);
            return;
          }
          // one that failed before it had any video is still where it was to start
          const [at, wasPlaying] = video.readyState > 0 ? [video.currentTime, !video.paused] : [position, playing];
          const old = player.levels[0]?.details;
          const segment = old?.fragments.find((f) => at >= 0 && at < f.end);
          player.destroy();
          if (++failures > 3) failed();
          // past the last whole segment, or not started yet, it was live
          else if (old?.live && !segment) start(-1, wasPlaying);
          // one that hasn't got anywhere yet stays at the start, now the filled in part's
          else start(at, wasPlaying, at >= 1 && segment ? { segment: segment.relurl, into: at - segment.start } : undefined);
        });
        player.loadSource(src);
        player.attachMedia(video);
      };
      control.current = {
        stop: () => {
          clearTimeout(retry);
          hls?.destroy();
          hls = undefined;
        },
        start: (position) => {
          failures = 0;
          start(position, false);
        },
      };
      // started at 0 and moved to the edge, hls.js times the newest parts off what it loaded first and stops
      // loading them at the next segment
      start(startAt, false);
    }, () => cancelled || failed());
    return () => {
      cancelled = true;
      clearTimeout(retry);
      control.current = null;
      hls?.destroy();
    };
  }, [src, startAt, videoRef]);
  return control;
}
