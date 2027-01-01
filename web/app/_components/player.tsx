import Link from "next/link";
import { type ReactNode, type RefObject, useEffect, useEffectEvent, useId, useRef, useState } from "react";
import { api, type Bookmark, type Chapter, type Heatmap, type HistoryDetail, type ShareInfo } from "../_lib/api";
import { clock } from "../_lib/format";
import { rich, type T, useT } from "../_lib/i18n";
import {
  castSource,
  fileStem,
  fps,
  frameStep,
  LIVE_EDGE,
  LIVE_TARGET,
  liveRate,
  liveTargetAfterStall,
  liveTargetSettled,
  m3u,
  mpvCommand,
  mpvHandlerUrl,
  type MpvSource,
  reachable,
  runtimeOffset,
  screenshotName,
  SHORTCUTS,
  type Shortcut,
  stepTo,
  streamRuntime,
  typesText,
} from "../_lib/player";
import { useActions } from "./actions";
import { useBoostAllowed, useLetterKeys } from "./appearance";
import { useHls } from "./hls-video";
import { CastIcon, GaugeIcon, PipIcon, SkipIcon, TheaterIcon } from "./icons";
import { useMediaSession } from "./media-session";
import {
  type Bar,
  barButton,
  CaptionsButton,
  Controls,
  Cue,
  Elapsed,
  Flash,
  frame,
  FullscreenButton,
  Gear,
  JumpButtons,
  jumpNote,
  PlayButton,
  PlayState,
  SpeedSetting,
  SubtitleSettings,
  Surface,
  TimeLine,
  useBar,
  useCue,
  usePlayerKeys,
  Volume,
} from "./player-bar";
import { useShell } from "./shell";
import { SleepLeft, type SleepProps, SleepSetting, type SleepTimer, useSleepTimer } from "./sleep-timer";
import { chapterAt, SeekBar, usePreviewSheets } from "./timeline";
import { checkbox, copyText, Dialog, DialogClose, Kbd, link, menuItem } from "./ui";

type Clip = { start?: number; end?: number };

// how far the video plays behind the newest it can seek to (a running recording's newest video)
const behind = ({ seekable, currentTime }: HTMLVideoElement) => (seekable.length ? Math.max(0, seekable.end(seekable.length - 1) - currentTime) : 0);

// the ranges a video has loaded, read into an array: the element's own is replaced on every read
const ranges = (loaded: TimeRanges) => Array.from({ length: loaded.length }, (_, i): [number, number] => [loaded.start(i), loaded.end(i)]);

// Safari's AirPlay, beside the Remote Playback API every other browser has
type Airplay = HTMLVideoElement & { webkitShowPlaybackTargetPicker?: () => void; webkitCurrentPlaybackTargetIsWireless?: boolean };
const onDevice = (video: Airplay) => (video.remote?.state ?? "disconnected") !== "disconnected" || !!video.webkitCurrentPlaybackTargetIsWireless;

// The recording's own player: every control a browser's player has, plus theater mode, chapters, gaps, previews
// and chat activity in the seek bar, the transcript as subtitles drawn here (the same in every browser), mpv's
// keys, and the way out to mpv on the viewer's computer. A running recording plays its playlist so far. A share link's
// has all of it that needs no login, as far as the link shows it.
export function Player({
  h,
  from,
  version = "",
  transcriptVersion = "",
  videoRef,
  live,
  fromLive,
  start,
  playing,
  pending = null,
  poster,
  heat,
  clip = {},
  onClip,
  bookmarks = [],
  onBookmark,
  theater,
  onTheater,
  onPosition,
  onPaused,
  onEnded,
  onError,
  onLiveFailed,
  chapters,
  sleep,
  onSleep,
  className,
}: SleepProps & {
  h: HistoryDetail | ShareInfo;
  from: string; // the recording's or the share link's path in the API
  version?: string; // of a saved file: a trim or split replaces it under the same address, which the browser may have kept
  transcriptVersion?: string; // changes as more of the transcript is there
  videoRef: RefObject<HTMLVideoElement | null>;
  live: boolean;
  fromLive: boolean; // join a running recording at its newest part
  start: number; // where it starts unless it joins live: ?t=, or where a saved recording was left
  playing: boolean; // whether it goes on playing: it takes over from another player. One that joins live always does
  pending?: string | null; // why no more video comes for now, said once a running one has played to its newest
  poster?: string | null;
  heat: Heatmap | null;
  clip?: Clip;
  onClip?: (clip: Clip) => void; // admins mark clips
  bookmarks?: Bookmark[];
  // what it resolves to is flashed over the picture: said there when no panel beside it shows the bookmark
  onBookmark?: (at: number) => Promise<string> | void;
  theater: boolean;
  onTheater: (on: boolean) => void;
  onPosition: (secs: number) => void;
  onPaused?: (paused: boolean) => void;
  onEnded?: () => void;
  onError?: () => void; // a saved video's, which the player itself loads again
  onLiveFailed?: () => void;
  chapters: Chapter[]; // for the sleep timer: those its times go by, which `h` is ahead of while a recording is being saved
  className: string; // how tall it may be, outside of theater mode and fullscreen
}) {
  const { t, lang } = useT();
  const root = useRef<HTMLDivElement>(null);
  const subtitleTrack = useRef<HTMLTrackElement>(null);
  const [help, setHelp] = useState(false);
  const menuId = useId();
  const [time, setTime] = useState(0);
  const [range, setRange] = useState({ from: 0, to: 0 });
  const [buffered, setBuffered] = useState<[number, number][]>([]);
  const [canPlay, setCanPlay] = useState(false);
  usePreviewSheets(from, h.previews_at, h.previews, canPlay ? start : null);
  const [pip, setPip] = useState(false);
  const [castable, setCastable] = useState(false);
  const [loop, setLoop] = useState(false);
  // where it played or was sought to last
  const last = useRef(0);
  // a clip saved or dropped outside the player (the clip bar) ends its loop too
  if (loop && clip.end == null) setLoop(false);
  // the token players outside the browser and devices cast to reach this recording with, made when they are offered
  const [playLink, setPlayLink] = useState<{ token: string; at: number } | null>(null);
  // only a login keeps a device that fetches the video itself out: without one it gets the normal source
  const login = useShell().me?.protected ?? false;
  // while a device plays it from another source: whether hls.js gave the video up for it
  const casting = useRef<{ hls: boolean } | null>(null);
  // set as soon as the video is known, before anyone pressed Play
  const started = useRef(false);
  // how far behind its newest video it plays live (LIVE_TARGET), since when it has played (a join or restart that
  // waits for its first frames isn't running out), and when it last ran out or changed its target
  const liveTarget = useRef(LIVE_TARGET);
  const playingSince = useRef(Number.POSITIVE_INFINITY);
  const settledAt = useRef(0);
  // live until the viewer steps back from the newest video; Live, End or the seek bar's end bring it back
  const [following, setFollowing] = useState(fromLive);
  // what the live clock adds to the video's time (runtimeOffset)
  const [clockOffset, setClockOffset] = useState<number | null>(null);

  // null for a share link's: it isn't told where the file is, and has no play link for mpv and other devices
  const own = "file" in h ? h : null;
  const mp4 = !own || !!own.file?.endsWith(".mp4");
  const src = live ? `/api${from}/live.m3u8` : mp4 ? `/api${from}/media${version && `?v=${version}`}` : null;
  const download = ("file" in h ? h.file : h.download) ? `/api${from}/media?download=true` : null;
  const hls = useHls(videoRef, live ? src : null, fromLive ? -1 : start, () => onLiveFailed?.());
  const spoken = "file" in h ? h.transcript : h.subtitles;
  const transcript = spoken && !live ? "ready" : own?.job?.kind === "transcribe" && own.job.state !== "failed" ? "making" : null;
  const bar = useBar(videoRef, root, src);
  const { failed, playable, prefs, wake, paused, shown, fullscreen } = bar;
  const subtitlesUrl = transcript === "ready" ? `/api${from}/subtitles.vtt?v=${transcriptVersion}` : null;
  const subtitles = prefs.subtitles && transcript === "ready";
  const latency = Math.max(0, range.to - time);
  const atEdge = live && following && latency < LIVE_EDGE;
  const chapter = chapterAt(h.chapters, time);
  // The delay shown beside the live clock is read when live starts and every 30 s after: followed frame by frame it
  // never stands still. Catching up and `atEdge` keep measuring it all the time.
  const [shownLatency, setShownLatency] = useState(0);
  const watchingLive = atEdge && range.to > 0;
  useEffect(() => {
    if (!watchingLive) return;
    const read = () => videoRef.current && setShownLatency(behind(videoRef.current));
    read();
    const timer = setInterval(read, 30_000);
    return () => clearInterval(timer);
  }, [watchingLive, videoRef]);
  const behindLive = t("{n} s behind live", { n: shownLatency.toLocaleString(lang, { maximumFractionDigits: 1 }) });
  const title = "file" in h ? h.title || h.display_name : h.clip?.name || h.title || h.channel;
  // a device can't reach this computer's own address (`castable` is set in the browser only, so `location` is there)
  const nearby = castable && reachable(location.hostname);
  const castLabel = nearby ? t("Play on another device") : t("Open Tapedeck by its network address to play on another device");
  const sleepTimer = useSleepTimer({ sleep, onSleep }, chapters, time, prefs.speed, () => {
    const video = videoRef.current;
    // nor one that has ended while the next one is on its way
    if (!video || video.readyState === HTMLMediaElement.HAVE_NOTHING || (video.ended && onEnded)) return false;
    if (!video.paused) {
      video.pause();
      bar.setFlash({ side: 0, text: t("Paused by the sleep timer"), ms: 4000 });
    }
    return true;
  });
  const closeMenu = () => document.getElementById(menuId)?.hidePopover();

  // the element's own time: the rendered one lags behind a seek that just happened
  const current = () => videoRef.current?.currentTime ?? time;
  const seekTo = (secs: number) => {
    const video = videoRef.current;
    if (!video || range.to <= range.from) return;
    const to = Math.min(range.to, Math.max(range.from, secs));
    video.currentTime = to;
    if (live) setFollowing(to >= range.to - liveTarget.current - 0.5);
    // the bar and the clock show where it goes, not where it was until the seek is done
    setTime(to);
    wake();
  };
  // a running recording goes no further than live
  const seekBy = (secs: number) => {
    const to = current() + secs;
    seekTo(live ? Math.min(to, range.to - liveTarget.current) : to);
  };
  // 10 s back or on, from the buttons, J and L or a double tap, marked on that side
  const jump = (side: -1 | 1) => {
    seekBy(side * 10);
    bar.setFlash(jumpNote(side));
  };
  useMediaSession(videoRef, { title, artist: "file" in h ? h.display_name : h.channel, picture: poster }, { seekBy, seekTo });
  const toLive = () => {
    seekTo(range.to - liveTarget.current);
    videoRef.current?.play().catch(() => {});
  };
  const chapterStep = (direction: 1 | -1) => {
    const to = stepTo(h.chapters.map((c) => c.start), current(), direction) ?? (direction < 0 ? range.from : undefined);
    if (to != null) seekTo(to);
  };
  const highlights = heat?.highlights ?? [];
  const highlightStep = (direction: 1 | -1) => {
    const to = stepTo(highlights.map((x) => x.at), current(), direction);
    if (to != null) seekTo(to);
  };
  const stepFrame = (direction: 1 | -1) => {
    const video = videoRef.current;
    if (!video) return;
    video.pause();
    video.currentTime = frameStep(video.currentTime, fps(h.resolution), direction);
    setTime(video.currentTime);
  };

  // in theater mode the chat beside the video comes along; what is around the player stays when another one takes over
  const toggleFullscreen = () => bar.toggleFullscreen((theater && root.current?.closest<HTMLElement>("[data-theater]")) || (root.current?.parentElement ?? null));
  // Tapped on a touch screen, theater mode opens fullscreen with the chat: a page opened straight into it is never
  // scrolled far enough for a phone's browser to hide its address bar.
  const toggleTheater = (tapped = false) => {
    if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    else if (tapped && !theater) setTimeout(() => bar.toggleFullscreen(root.current?.closest<HTMLElement>("[data-theater]") ?? null));
    onTheater(!theater);
  };
  const togglePip = () => {
    const video = videoRef.current;
    if (document.pictureInPictureElement) document.exitPictureInPicture().catch(() => {});
    else video?.requestPictureInPicture().catch(() => {});
  };
  // A device fetches the video itself: behind a login it gets the play link's address, and a running recording the
  // playlist, which the browser has to play itself for that (hls.js's stream is its own). The picker opens in the
  // same click, while the browser still counts it as the viewer's.
  const castTo = () => {
    const video = videoRef.current as Airplay | null;
    if (!video) return;
    // on a device already, the picker is the way back from it
    const idle = !casting.current && !onDevice(video);
    const running = hls.current;
    // hls.js still loading would take the video back from the click, and what it plays has no position to keep before
    // it can play
    if (idle && live && !canPlay && (running || !video.src)) return;
    const to = login && playLink ? castSource(location.origin, playLink.token, live) : running ? src : null;
    const swap = idle && to != null;
    if (swap) {
      bar.hold(video);
      casting.current = { hls: running != null };
      if (running) {
        running.stop();
        // hls.js turns it off for Safari's ManagedMediaSource
        video.disableRemotePlayback = false;
      }
      bar.swapTo(video, to);
    }
    const cast = casting.current;
    // Safari's own picker doesn't say when it is closed without a device, which a swapped source has to know
    if (video.webkitShowPlaybackTargetPicker && !(cast && video.remote)) return video.webkitShowPlaybackTargetPicker();
    const ask = (again: boolean) =>
      video.remote.prompt().catch((e: DOMException) => {
        // OperationError: an earlier click's picker is still open, and the answer to that one counts
        if (e.name === "OperationError") return;
        const waiting = () => casting.current === cast && video.remote.state === "disconnected";
        // What a browser calls a new source without metadata isn't known for each, so anything but a closed picker is
        // asked once more when it has some. If it fails instead, the normal one's metadata must not ask, nor may it with
        // the page left.
        if (again && e.name !== "NotAllowedError" && video.readyState < HTMLMediaElement.HAVE_METADATA)
          video.addEventListener("loadedmetadata", () => video.isConnected && waiting() && ask(false), { once: true });
        else if (waiting()) endCast(video);
      });
    ask(cast != null);
  };
  // back from the device, or from a picker closed without one: the normal source where it got to, playing or paused
  // as it was
  const endCast = (video: HTMLVideoElement) => {
    const was = casting.current;
    // a picker can outlive its player: the recording was saved meanwhile, and another element plays it
    if (!was || !video.isConnected) return;
    casting.current = null;
    if (was.hls && hls.current) hls.current.start(bar.hold(video).at);
    else if (src) bar.swapTo(video, src);
  };
  const castEnded = useEffectEvent(endCast);

  const screenshot = () => {
    const video = videoRef.current;
    if (!video?.videoWidth) return;
    const canvas = Object.assign(document.createElement("canvas"), { width: video.videoWidth, height: video.videoHeight });
    canvas.getContext("2d")?.drawImage(video, 0, 0);
    const name = screenshotName(own?.file ?? null, clock(video.currentTime));
    canvas.toBlob((png) => {
      if (!png) return;
      const href = URL.createObjectURL(png);
      Object.assign(document.createElement("a"), { href, download: name }).click();
      setTimeout(() => URL.revokeObjectURL(href), 10_000);
    }, "image/png");
  };

  // A marks the start, A again the end and loops the range to check it, a third time clears it (mpv's A-B loop)
  const markClip = () => {
    if (!onClip) return false;
    const at = current();
    if (clip.start == null || clip.end != null) onClip(clip.start == null ? { start: at } : {});
    else if (at > clip.start) {
      onClip({ start: clip.start, end: at });
      setLoop(true);
    }
    return true;
  };

  // what a shortcut does; false when it does nothing here, so the key keeps its usual meaning
  const run = (shortcut: Shortcut, key: string): boolean => {
    // what can't play here can still leave theater mode
    if (!playable && shortcut !== "leave" && shortcut !== "theater") return false;
    switch (shortcut) {
      case "frameBack": stepFrame(-1); break;
      case "frameForward": stepFrame(1); break;
      // without chapters PgUp and PgDn scroll the page as usual
      case "previousChapter": if (h.chapters.length < 2) return false; chapterStep(-1); break;
      case "nextChapter": if (h.chapters.length < 2) return false; chapterStep(1); break;
      case "nextHighlight": if (highlights.length === 0) return false; highlightStep(1); break;
      case "previousHighlight": if (highlights.length === 0) return false; highlightStep(-1); break;
      case "theater": toggleTheater(); break;
      case "leave":
        // the browser's own Esc leaves fullscreen first
        if (!theater || document.fullscreenElement) return false;
        onTheater(false);
        break;
      case "screenshot": screenshot(); break;
      case "clip": return markClip();
      case "bookmark": {
        if (!onBookmark) return false;
        const note = onBookmark(current());
        if (note) note.then((text) => bar.setFlash({ side: 0, text }));
        break;
      }
      case "end": if (live) toLive(); else seekTo(range.to); break;
      case "help": setHelp(true); break;
      default:
        return bar.shortcut(shortcut, key, { seekTo, current, jump, from: range.from, to: range.to, toggleFullscreen, subtitles: transcript === "ready" });
    }
    return true;
  };
  usePlayerKeys(root, bar, run);

  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    const enter = () => setPip(true);
    const leave = () => setPip(false);
    video.addEventListener("enterpictureinpicture", enter);
    video.addEventListener("leavepictureinpicture", leave);
    return () => {
      video.removeEventListener("enterpictureinpicture", enter);
      video.removeEventListener("leavepictureinpicture", leave);
    };
  }, [videoRef]);

  // whether there is a device to cast to (a running recording only where the browser plays its playlist itself, as it has
  // to for a device), and the way back from one
  const casts = own != null;
  useEffect(() => {
    const video = videoRef.current as Airplay | null;
    if (!video || !casts) return;
    const airplay = (e: Event) => setCastable((e as Event & { availability?: string }).availability === "available");
    const wireless = () => !video.webkitCurrentPlaybackTargetIsWireless && castEnded(video);
    const disconnected = () => castEnded(video);
    video.addEventListener("webkitplaybacktargetavailabilitychanged", airplay);
    video.addEventListener("webkitcurrentplaybacktargetiswirelesschanged", wireless);
    video.remote?.addEventListener("disconnect", disconnected);
    let watch: Promise<number> | undefined;
    if (video.remote && (!live || video.canPlayType("application/vnd.apple.mpegurl"))) watch = video.remote.watchAvailability(setCastable).catch(() => -1);
    return () => {
      video.removeEventListener("webkitplaybacktargetavailabilitychanged", airplay);
      video.removeEventListener("webkitcurrentplaybacktargetiswirelesschanged", wireless);
      video.remote?.removeEventListener("disconnect", disconnected);
      watch?.then((id) => {
        if (id >= 0) video.remote.cancelWatchAvailability(id).catch(() => {});
      });
    };
  }, [videoRef, live, casts]);

  const cue = useCue(subtitleTrack, subtitlesUrl, subtitles, pip, time);

  // a link players outside the browser can open, also behind a login or a proxy's
  const makePlayLink = () =>
    api<{ token: string }>(`${from}/play-link`, "POST").then(
      ({ token }) => setPlayLink({ token, at: Date.now() }),
      // a kept link outlives a failed renewal: it is good for hours, also once the menu has put it away for the new one
      () => setPlayLink(kept ? playLink : null),
    );
  // a device to cast to needs the link at the click, so it is kept and the menu shares it; without one, each offer of
  // mpv makes its own
  const kept = nearby && login;
  const stale = () => !kept || playLink == null || Date.now() - playLink.at >= 3600_000;
  const keepLink = useEffectEvent((renew: boolean) => (renew || stale()) && makePlayLink());
  // what can't play here offers mpv right away
  const linked = (!playable && own?.file != null) || kept;
  useEffect(() => {
    if (!linked) return;
    keepLink(false);
    // a fresh link now and then, so one copied from a page left open still plays
    const timer = setInterval(() => keepLink(true), 3600_000);
    return () => clearInterval(timer);
  }, [linked, from]);
  const mpvSource: MpvSource | null = playLink == null ? null : {
    media: castSource(location.origin, playLink.token, live),
    start: time,
    title,
    subtitles: transcript === "ready" ? { url: `${location.origin}/api/play/${playLink.token}/subtitles.vtt`, on: prefs.subtitles } : undefined,
  };

  const update = (video: HTMLVideoElement) => {
    // fresh objects on every read, which can have fewer ranges by the next one
    const { seekable, buffered: loaded } = video;
    const to = live ? (seekable.length ? seekable.end(seekable.length - 1) : 0) : Number.isFinite(video.duration) ? video.duration : 0;
    const from = live && seekable.length ? seekable.start(0) : 0;
    setRange((r) => (r.from === from && r.to === to ? r : { from, to }));
    setBuffered(ranges(loaded));
    if (live && seekable.length) setClockOffset((kept) => runtimeOffset(kept, Date.now() / 1000, to, h.stream_started_at ?? h.started_at));
    if (live && fromLive && !started.current && seekable.length) {
      started.current = true;
      video.currentTime = Math.max(from, to - liveTarget.current);
      video.play().catch(() => {});
    }
  };

  return (
    <div
      ref={root}
      data-player
      // takes the focus of a panel that goes away
      tabIndex={-1}
      {...bar.pointing}
      className={`${frame} w-full outline-none ${
        theater ? "h-full" : `aspect-video rounded-2xl ${className} in-[:fullscreen]:h-full in-[:fullscreen]:max-h-none in-[:fullscreen]:rounded-none`
      } ${
        !shown && (theater || fullscreen) ? "cursor-none" : ""
      }`}
    >
      <video
        ref={videoRef}
        src={live ? undefined : (src ?? undefined)}
        aria-label={title}
        poster={poster ?? undefined}
        preload="metadata"
        playsInline
        onPlay={(e) => {
          bar.onPlay();
          onPaused?.(false);
          // the browser only lets it play after a click: live has moved on since it joined
          const never = playingSince.current === Number.POSITIVE_INFINITY;
          if (fromLive && never && h.status === "recording" && behind(e.currentTarget) >= LIVE_EDGE) seekTo(range.to - liveTarget.current);
        }}
        onPause={() => {
          bar.onPause();
          onPaused?.(true);
        }}
        onEnded={() => sleepTimer.ended() || onEnded?.()}
        onTimeUpdate={(e) => {
          const video = e.currentTarget;
          // without a source it is at 0, which says nothing of where it was: hls.js took its own away
          if (bar.resume.current || video.readyState === HTMLMediaElement.HAVE_NOTHING) return;
          // only what plays on over its end: a seek past it is how a clip is made longer
          const over = !video.seeking && clip.end != null && last.current <= clip.end && video.currentTime >= clip.end;
          if (loop && clip.start != null && over) video.currentTime = clip.start;
          last.current = video.currentTime;
          setTime(video.currentTime);
          onPosition(video.currentTime);
          update(video);
          sleepTimer.follow(video.currentTime, video.seeking);
          if (live && prefs.speed === 1) video.playbackRate = atEdge ? liveRate(behind(video), liveTarget.current, video.playbackRate) : 1;
          const settled = liveTargetSettled(liveTarget.current, e.timeStamp - settledAt.current);
          if (atEdge && settled !== liveTarget.current) {
            liveTarget.current = settled;
            settledAt.current = e.timeStamp;
          }
        }}
        onLoadedMetadata={(e) => {
          const video = e.currentTarget;
          bar.goOn(video);
          update(video);
          // audio alone has no picture; otherwise none means this browser can't decode the video's codec
          if (!video.videoWidth && h.quality !== "audio_only") bar.setFailed("format");
          if (!(live && fromLive) && !started.current) {
            started.current = true;
            // hls.js starts there by itself
            if (!live && start > 0) video.currentTime = start;
            if (playing) video.play().catch(() => {});
          }
        }}
        onDurationChange={(e) => update(e.currentTarget)}
        onProgress={(e) => update(e.currentTarget)}
        onWaiting={(e) => {
          bar.setWaiting(true);
          // ran out at the live edge after playing a while (not a seek): its video comes in bursts, so wait longer
          if (atEdge && !e.currentTarget.seeking && e.timeStamp - playingSince.current > 2000) {
            liveTarget.current = liveTargetAfterStall(liveTarget.current);
            settledAt.current = e.timeStamp;
          }
        }}
        onPlaying={(e) => {
          bar.setWaiting(false);
          playingSince.current = e.timeStamp;
        }}
        onSeeking={(e) => {
          last.current = e.currentTarget.currentTime;
          sleepTimer.follow(last.current, true);
        }}
        onSeeked={() => bar.setWaiting(false)}
        onCanPlay={() => {
          bar.setWaiting(false);
          setCanPlay(true);
        }}
        // a play link that failed for a device says nothing of the file
        onError={(e) => {
          const video = e.currentTarget;
          if (casting.current) endCast(video);
          // hls.js sees to its own
          else if (!hls.current) {
            bar.reload(video, () => onDevice(video));
            onError?.();
          }
        }}
        className="absolute inset-0 h-full w-full object-contain"
      >
        {subtitlesUrl && <track ref={subtitleTrack} kind="subtitles" src={subtitlesUrl} label={t("Transcript")} />}
      </video>

      {playable && <Surface bar={bar} onJump={jump} onFullscreen={toggleFullscreen} />}
      <Cue text={cue} raised={shown} size={prefs.size} />
      {playable && <PlayState paused={paused} waiting={bar.waiting} onPlay={bar.togglePlay} />}
      {/* over the play button's shape: on a phone a sentence reaches down to it */}
      <Flash note={bar.flash ?? (pending && live && range.to > 0 && latency < LIVE_EDGE ? { side: 0, text: pending } : null)} />

      {!playable ? (
        <Unplayable
          text={
            failed === "missing"
              ? t("The video file isn't there. The drive it's on may not be connected.")
              : !own
                ? t("This file can't be played in the browser.")
                : failed
                  ? t("This browser can't play this video's format. Download it, or watch it in mpv.")
                  : t("This file can't be played in the browser. Download it, or watch it in mpv.")
          }
          download={failed === "missing" ? null : download}
        >
          {failed !== "missing" && mpvSource && <MpvItems source={mpvSource} file={own?.file ?? null} handler={prefs.mpvHandler} />}
        </Unplayable>
      ) : (
        <Controls
          bar={bar}
          seek={
            <SeekBar
              from={range.from}
              to={range.to}
              position={atEdge ? range.to : time}
              buffered={buffered}
              chapters={h.chapters}
              gaps={h.gaps}
              login={h.login}
              previews={{ from, version: h.previews_at, count: h.previews }}
              heat={heat}
              clip={clip}
              bookmarks={bookmarks}
              onSeek={seekTo}
            />
          }
        >
          <PlayButton bar={bar} />
          <JumpButtons onJump={jump} />
          {h.chapters.length > 1 && (
            <>
              <button type="button" className={`${barButton} @max-[640px]:hidden`} aria-label={t("Previous chapter")} title={`${t("Previous chapter")} (PgUp)`} onClick={() => chapterStep(-1)}>
                <SkipIcon back className="size-5" />
              </button>
              <button type="button" className={`${barButton} @max-[640px]:hidden`} aria-label={t("Next chapter")} title={`${t("Next chapter")} (PgDn)`} onClick={() => chapterStep(1)}>
                <SkipIcon className="size-5" />
              </button>
            </>
          )}
          <Volume bar={bar} />
          <TimeLine>
            {atEdge ? (
              <>
                {/* live: how long the stream has run, and how far behind the newest video it plays */}
                <span className="inline-flex shrink-0 items-center gap-2 self-center text-xs">
                  {clock(streamRuntime(time, clockOffset ?? 0))}
                  {/* a narrow player has no room for it beside the Live button */}
                  <span className="inline-flex items-center gap-1 @max-[640px]:hidden" title={behindLive}>
                    <GaugeIcon className="size-3.5" />
                    <span aria-hidden>{shownLatency.toLocaleString(lang, { minimumFractionDigits: 2, maximumFractionDigits: 2 })}s</span>
                    <span className="sr-only">{behindLive}</span>
                  </span>
                </span>
              </>
            ) : (
              <Elapsed time={time} length={range.to} />
            )}
            {chapter && <span className="truncate text-xs text-fg @max-[640px]:hidden">· {chapter.title}</span>}
          </TimeLine>
          <SleepLeft timer={sleepTimer} />
          <span className="flex-1" />
          {live && (
            <button
              type="button"
              onClick={toLive}
              aria-label={t("Jump to live")}
              title={atEdge ? t("Live") : t("Jump to live")}
              // red at the live edge, like the Live badge elsewhere; behind it, a gray dot and the way back
              className={`inline-flex items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium transition-colors ${atEdge ? "bg-live text-white" : "bg-fg/15 text-fg-2 hover:text-fg"}`}
            >
              <span className={`size-2 rounded-full ${atEdge ? "bg-white" : "bg-control"}`} aria-hidden />
              {t("Live")}
            </button>
          )}
          {transcript && <CaptionsButton bar={bar} on={subtitles} ready={transcript === "ready"} />}
          <Gear
            id={menuId}
            onToggle={(e) => {
              if (e.newState !== "open" || !own || !stale()) return;
              // no copying an old link while the new one is on its way
              setPlayLink(null);
              makePlayLink();
            }}
          >
            <SettingsMenu
              bar={bar}
              sleepTimer={sleepTimer}
              transcript={transcript}
              live={live}
              onStart={() => seekTo(range.from)}
              download={mp4 ? download : null}
              mpv={
                own && (
                  <>
                    {mpvSource && <MpvItems source={mpvSource} file={own.file} handler={prefs.mpvHandler} onDone={closeMenu} />}
                    <label className={`${menuItem} cursor-pointer justify-between`}>
                      {t("mpv-handler is installed")}
                      <input type="checkbox" checked={prefs.mpvHandler} onChange={(e) => bar.setPrefs({ mpvHandler: e.target.checked })} className={checkbox} />
                    </label>
                  </>
                )
              }
              onHelp={() => setHelp(true)}
              close={closeMenu}
            />
          </Gear>
          {typeof document !== "undefined" && document.pictureInPictureEnabled && (
            <button type="button" className={`${barButton} @max-[640px]:hidden`} aria-label={t("Picture in picture")} aria-pressed={pip} title={t("Picture in picture")} onClick={togglePip}>
              <PipIcon className="size-5" />
            </button>
          )}
          {castable && (
            // aria-disabled: a disabled one gets no focus, and a touch screen shows no title
            <button
              type="button"
              className={barButton}
              aria-disabled={!nearby || undefined}
              aria-label={castLabel}
              title={castLabel}
              onClick={nearby ? castTo : () => bar.setFlash({ side: 0, text: castLabel, ms: 4000 })}
            >
              <CastIcon className="size-5" />
            </button>
          )}
          <button
            type="button"
            className={barButton}
            aria-label={t("Theater mode")}
            aria-pressed={theater}
            title={`${t("Theater mode")} (T)`}
            onClick={(e) => toggleTheater((e.nativeEvent as PointerEvent).pointerType === "touch")}
          >
            <TheaterIcon className="size-5" />
          </button>
          <FullscreenButton bar={bar} onClick={toggleFullscreen} />
        </Controls>
      )}

      <ShortcutHelp open={help} onClose={() => setHelp(false)} live={live} clips={!!onClip} bookmarks={!!onBookmark} subtitles={transcript === "ready"} />
    </div>
  );
}

// A file with nothing of a recording around it, a clip in its dialog: the bar's own controls. It takes the focus
// (`data-autofocus`), so Space plays and pauses instead of pressing the dialog's first button.
export function BarePlayer({ src, title }: { src: string; title: string }) {
  const { t } = useT();
  const videoRef = useRef<HTMLVideoElement>(null);
  const root = useRef<HTMLDivElement>(null);
  const menuId = useId();
  const [time, setTime] = useState(0);
  const [length, setLength] = useState(0);
  const [buffered, setBuffered] = useState<[number, number][]>([]);
  const bar = useBar(videoRef, root, src);

  const current = () => videoRef.current?.currentTime ?? time;
  const seekTo = (secs: number) => {
    const video = videoRef.current;
    if (!video || length <= 0) return;
    const to = Math.min(length, Math.max(0, secs));
    video.currentTime = to;
    setTime(to);
    bar.wake();
  };
  const seekBy = (secs: number) => seekTo(current() + secs);
  const jump = (side: -1 | 1) => {
    seekBy(side * 10);
    bar.setFlash(jumpNote(side));
  };
  useMediaSession(videoRef, { title }, { seekBy, seekTo });
  const toggleFullscreen = () => bar.toggleFullscreen(root.current);
  usePlayerKeys(
    root,
    bar,
    (shortcut, key) => bar.playable && bar.shortcut(shortcut, key, { seekTo, current, jump, from: 0, to: length, toggleFullscreen, subtitles: false }),
  );

  const update = (video: HTMLVideoElement) => {
    setLength(Number.isFinite(video.duration) ? video.duration : 0);
    setBuffered(ranges(video.buffered));
  };

  return (
    <div
      ref={root}
      data-player
      data-autofocus
      tabIndex={-1}
      {...bar.pointing}
      className={`${frame} aspect-video w-full rounded-xl outline-none ${!bar.shown && bar.fullscreen ? "cursor-none" : ""}`}
    >
      <video
        ref={videoRef}
        src={src}
        aria-label={title}
        autoPlay
        preload="metadata"
        playsInline
        onPlay={bar.onPlay}
        onPause={bar.onPause}
        onTimeUpdate={(e) => {
          if (bar.resume.current) return;
          setTime(e.currentTarget.currentTime);
          update(e.currentTarget);
        }}
        onLoadedMetadata={(e) => {
          bar.goOn(e.currentTarget);
          update(e.currentTarget);
        }}
        onDurationChange={(e) => update(e.currentTarget)}
        onProgress={(e) => update(e.currentTarget)}
        onWaiting={() => bar.setWaiting(true)}
        onPlaying={() => bar.setWaiting(false)}
        onSeeked={() => bar.setWaiting(false)}
        onCanPlay={() => bar.setWaiting(false)}
        onError={(e) => bar.reload(e.currentTarget)}
        className="absolute inset-0 h-full w-full object-contain"
      />
      {!bar.playable ? (
        <Unplayable text={bar.failed === "missing" ? t("The video file isn't there. The drive it's on may not be connected.") : t("This file can't be played in the browser.")} />
      ) : (
        <>
          <Surface bar={bar} onJump={jump} onFullscreen={toggleFullscreen} />
          <Flash note={bar.flash} />
          <PlayState paused={bar.paused} waiting={bar.waiting} onPlay={bar.togglePlay} />
          <Controls bar={bar} seek={<SeekBar from={0} to={length} position={time} buffered={buffered} onSeek={seekTo} />}>
            <PlayButton bar={bar} />
            <JumpButtons onJump={jump} />
            <Volume bar={bar} />
            <TimeLine>
              <Elapsed time={time} length={length} />
            </TimeLine>
            <span className="flex-1" />
            <Gear id={menuId}>
              <SpeedSetting bar={bar} />
            </Gear>
            <FullscreenButton bar={bar} onClick={toggleFullscreen} />
          </Controls>
        </>
      )}
    </div>
  );
}

// The keys, as the table in _lib/player.ts has them, with what each does here.
function ShortcutHelp({
  open,
  onClose,
  live,
  clips,
  bookmarks,
  subtitles,
}: {
  open: boolean;
  onClose: () => void;
  live: boolean;
  clips: boolean;
  bookmarks: boolean;
  subtitles: boolean;
}) {
  const { t } = useT();
  const boost = useBoostAllowed();
  const letters = useLetterKeys();
  const works = (key: string) => letters || !typesText(key);
  const labels: Record<Shortcut, string> = {
    play: t("Play or pause"),
    back5: t("Back 5 seconds"),
    forward5: t("Forward 5 seconds"),
    back1: t("Back 1 second"),
    forward1: t("Forward 1 second"),
    forward60: t("Forward 1 minute"),
    back60: t("Back 1 minute"),
    back10: t("Back 10 seconds"),
    forward10: t("Forward 10 seconds"),
    quieter: t("Quieter"),
    louder: boost ? t("Louder (up to 130%)") : t("Louder"),
    mute: t("Mute"),
    slower: t("10% slower"),
    faster: t("10% faster"),
    halfSpeed: t("Half the speed"),
    doubleSpeed: t("Double the speed"),
    normalSpeed: t("Normal speed"),
    frameBack: t("Previous frame"),
    frameForward: t("Next frame"),
    previousChapter: t("Previous chapter"),
    nextChapter: t("Next chapter"),
    nextHighlight: t("Next highlight"),
    previousHighlight: t("Previous highlight"),
    fullscreen: t("Fullscreen"),
    theater: t("Theater mode"),
    leave: t("Leave fullscreen, then theater mode"),
    subtitles: t("Transcript as subtitles"),
    screenshot: t("Save the frame as a picture"),
    clip: t("Mark a clip's start, then its end (it loops), then clear it"),
    bookmark: t("Bookmark this moment"),
    start: t("To the start"),
    end: live ? t("To the live edge") : t("To the end"),
    jump: t("To 10% … 80%"),
    help: t("Keyboard shortcuts"),
  };
  return (
    <Dialog open={open} onClose={onClose} aria-label={t("Keyboard shortcuts")} className="m-auto max-h-[85vh] w-[min(36rem,calc(100vw-2rem))] p-5">
      <div className="mb-3 flex items-center justify-between">
        <h2 className="font-medium">{t("Keyboard shortcuts")}</h2>
        <DialogClose />
      </div>
      {!letters && (
        <p className="mb-3 text-sm text-muted">
          {rich(t("Letters and numbers are turned off under {appearance}."), {
            appearance: (
              <Link href="/settings?section=appearance" className={link}>
                {t("Appearance")}
              </Link>
            ),
          })}
        </p>
      )}
      <dl className="grid grid-cols-[auto_1fr] gap-x-6 gap-y-1.5 text-sm">
        {(Object.keys(SHORTCUTS) as Shortcut[])
          .filter((s) => (s !== "clip" || clips) && (s !== "bookmark" || bookmarks) && (s !== "subtitles" || subtitles) && SHORTCUTS[s].some(works))
          .map((s) => (
            <div key={s} className="contents">
              <dt className="flex flex-wrap items-start gap-1">
                {(s === "jump" ? ["1 … 8"] : SHORTCUTS[s].filter(works)).map((key) => (
                  <Kbd key={key}>{keyName(key, t)}</Kbd>
                ))}
              </dt>
              <dd className="text-fg-2">{labels[s]}</dd>
            </div>
          ))}
      </dl>
    </Dialog>
  );
}

// How a key is written on the keyboard; letters in capitals, as printed on the keys.
function keyName(key: string, t: T) {
  const names: Record<string, string> = {
    " ": t("Space"),
    ArrowLeft: "←",
    ArrowRight: "→",
    ArrowUp: "↑",
    ArrowDown: "↓",
    "Shift+ArrowLeft": "Shift ←",
    "Shift+ArrowRight": "Shift →",
    "Shift+h": "Shift H",
    PageUp: t("Page up"),
    PageDown: t("Page down"),
    Backspace: t("Backspace"),
    Escape: "Esc",
    Home: t("Home"),
    End: t("End"),
  };
  return names[key] ?? key.toUpperCase();
}

function SettingsMenu({
  bar,
  sleepTimer,
  transcript,
  live,
  onStart,
  download,
  mpv,
  onHelp,
  close,
}: {
  bar: Bar;
  sleepTimer: SleepTimer;
  transcript: "ready" | "making" | null;
  live: boolean;
  onStart: () => void;
  download: string | null;
  mpv: ReactNode;
  onHelp: () => void;
  close: () => void;
}) {
  const { t } = useT();
  const letters = useLetterKeys();
  return (
    <>
      <SpeedSetting bar={bar} />
      <SleepSetting timer={sleepTimer} />
      {transcript === "ready" && <SubtitleSettings bar={bar} />}
      {transcript === "making" && <p className="border-t border-border px-3 py-2 text-sm text-muted">{t("Transcript not ready yet")}</p>}
      {(live || download || mpv) && (
        <div className="border-t border-border pt-1">
          {live && (
            <button
              type="button"
              className={menuItem}
              onClick={() => {
                onStart();
                close();
              }}
            >
              {t("Watch from the start")}
            </button>
          )}
          {download && (
            <a href={download} download className={menuItem} onClick={close}>
              {t("Download")}
            </a>
          )}
          {mpv}
        </div>
      )}
      <div className="border-t border-border pt-1">
        <button
          type="button"
          className={menuItem}
          onClick={() => {
            close();
            onHelp();
          }}
        >
          {t("Keyboard shortcuts")} {letters && <Kbd className="ml-auto">?</Kbd>}
        </button>
      </div>
    </>
  );
}

// The way out to mpv (or another player) on the viewer's computer: what this browser can't play, or would rather
// not, at the current point, with the transcript.
function MpvItems({ source, file, handler, onDone }: { source: MpvSource; file: string | null; handler: boolean; onDone?: () => void }) {
  const { t } = useT();
  const { act } = useActions();
  return (
    <>
      {handler && (
        <a href={mpvHandlerUrl(source)} className={menuItem} onClick={onDone}>
          {t("Open in mpv")}
        </a>
      )}
      <button
        type="button"
        className={menuItem}
        onClick={() => {
          onDone?.();
          act(() => copyText(mpvCommand(source)).then(() => t("mpv command copied. Paste it into a terminal.")));
        }}
      >
        {t("Copy mpv command")}
      </button>
      <a
        href={`data:audio/x-mpegurl;charset=utf-8,${encodeURIComponent(m3u(source.title, source.media))}`}
        download={`${fileStem(file)}.m3u`}
        className={menuItem}
        onClick={onDone}
      >
        {t("Download playlist (VLC and others)")}
      </a>
    </>
  );
}

// In place of a black box: why it doesn't play here, and where it does (a bare file offers nothing else).
function Unplayable({ text, download, children }: { text: string; download?: string | null; children?: ReactNode }) {
  const { t } = useT();
  return (
    <div className="absolute inset-0 flex flex-col items-center justify-center gap-4 bg-black/75 p-6 text-center">
      <p className="max-w-md text-sm text-balance text-fg">{text}</p>
      {(download || children) && (
        <div className="flex w-full max-w-xs flex-col rounded-xl border border-border bg-surface p-1 text-left text-fg">
          {download && (
            <a href={download} download className={menuItem}>
              {t("Download")}
            </a>
          )}
          {children}
        </div>
      )}
    </div>
  );
}
