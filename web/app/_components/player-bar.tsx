import { type ReactNode, type RefObject, useEffect, useEffectEvent, useLayoutEffect, useRef, useState, useSyncExternalStore } from "react";
import { clock } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { fieldKeeps, maxVolume, nextSpeed, pictureBehind, type Shortcut, shortcutFor, type SpeedStep, typesText, volumeLevel, wheelSteps } from "../_lib/player";
import { useActions } from "./actions";
import { storedText, useBoostAllowed, useLetterKeys } from "./appearance";
import { CaptionsIcon, FullscreenIcon, GearIcon, JumpIcon, PauseIcon, PlayIcon, VolumeIcon } from "./icons";
import { caption, checkbox, closeOnLeave, floating, overlay, Segmented, Spinner } from "./ui";

// What both players have: the picture's clicks and taps, the bar's controls, their keys and the wheel, and what this
// browser keeps of them.

// What this browser keeps of the player: volume (up to 130%, unless Appearance keeps it at 100%), mute, speed, the
// transcript as subtitles and their size, and whether mpv-handler is installed. The resume position is the server's.
type Prefs = { volume: number; muted: boolean; speed: number; subtitles: boolean; size: 0 | 1 | 2; mpvHandler: boolean };
const DEFAULTS: Prefs = { volume: 1, muted: false, speed: 1, subtitles: false, size: 1, mpvHandler: false };

const stored = storedText("player", "playerprefs");
const parsePrefs = (text: string): Prefs => {
  try {
    return { ...DEFAULTS, ...JSON.parse(text) };
  } catch {
    return DEFAULTS;
  }
};
function usePrefs() {
  const prefs = parsePrefs(useSyncExternalStore(stored.subscribe, stored.read, () => ""));
  const setPrefs = (change: Partial<Prefs>) => stored.write(JSON.stringify({ ...parsePrefs(stored.read()), ...change }));
  return [prefs, setPrefs] as const;
}

const percent = (volume: number) => `${Math.round(volume * 100)}%`;

const SPEEDS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 1.75, 2];
// subtitle sizes in hundredths of the player's height, with a floor for small players
const SUBTITLE_SIZE = ["max(13px, 3.2cqh)", "max(15px, 4.2cqh)", "max(17px, 5.4cqh)"];

// a double tap's seek on its third of the picture, a volume step at the top
const FLASH_PLACE = { [-1]: "inset-y-0 left-0 w-1/3 items-center", 0: "inset-x-0 top-[12%]", 1: "inset-y-0 right-0 w-1/3 items-center" };
// `ms`: how long it stays, for a sentence, which takes longer to read than a number
type Note = { side: -1 | 0 | 1; text: string; ms?: number };
export const jumpNote = (side: -1 | 1): Note => ({ side, text: side < 0 ? "−10 s" : "+10 s" });

// the player's box; each adds its size
export const frame = "relative overflow-hidden bg-black text-fg scheme-dark [container-type:size] select-none";

// on a touch screen a button takes taps down to the player's edge too (44 px): upwards is the seek bar's
export const barButton =
  "relative inline-flex size-9 shrink-0 items-center justify-center rounded-lg text-fg-2 transition-colors hover:bg-fg/15 hover:text-fg aria-pressed:bg-fg/15 disabled:text-fg disabled:opacity-50 disabled:hover:bg-transparent aria-disabled:text-fg aria-disabled:opacity-50 aria-disabled:hover:bg-transparent pointer-coarse:after:absolute pointer-coarse:after:inset-x-0 pointer-coarse:after:top-0 pointer-coarse:after:-bottom-2";

// What the keys both players have need of each: its seeking, its fullscreen, and whether it has subtitles.
type Moves = {
  seekTo: (secs: number) => void;
  current: () => number;
  jump: (side: -1 | 1) => void;
  from: number;
  to: number;
  toggleFullscreen: () => void;
  subtitles: boolean;
};

export type Bar = ReturnType<typeof useBar>;

// how long until a file the browser gave up on is asked for again, after the browser's own tries (about 30 s)
const RETRY = 2000;

// The state both players' bars run on: preferences, sound, play and pause, fullscreen, the note over the picture,
// controls that hide while the video plays, and a source that can be loaded again. `root` is the player's box, `src`
// what it plays, null when nothing here can.
export function useBar(videoRef: RefObject<HTMLVideoElement | null>, root: RefObject<HTMLDivElement | null>, src: string | null) {
  // why it can't be shown: the browser can't play its format, or there is no file
  const [failed, setFailed] = useState<"format" | "missing" | null>(null);
  const playable = src != null && !failed;
  // where a new source goes on once its metadata is there; until then its time is a reset, not the viewer's position
  const resume = useRef<{ at: number; playing: boolean } | null>(null);
  const damaged = useRef(false);
  const [prefs, setPrefs] = usePrefs();
  const wheeled = useRef(0); // pixels of wheel not yet turned into a volume step
  const [paused, setPaused] = useState(true);
  const [waiting, setWaiting] = useState(false);
  // a player that takes over from another one may start in it
  const [fullscreen, setFullscreen] = useState(() => typeof document !== "undefined" && document.fullscreenElement != null);
  const [active, setActive] = useState(true);
  // a short note over the picture: a double tap's seek on its side, a volume step at the top
  const [flash, setFlash] = useState<Note | null>(null);
  const hideTimer = useRef(0);
  const pointer = useRef("mouse");
  // whether it has played on this page
  const played = useRef(false);
  const audio = useRef<{ context: AudioContext; gain: GainNode } | null>(null);
  const shown = active || paused || !playable;
  // a volume kept from before the boost was turned off plays at the most it allows
  const boostAllowed = useBoostAllowed();
  const max = maxVolume(boostAllowed);
  const volume = Math.min(prefs.volume, max);
  const { toast } = useActions();
  const { t } = useT();

  // the controls go after 3 s without the mouse moving, unless the mouse rests on them, a keyboard user is in them
  // or a menu is open
  const wake = () => {
    setActive(true);
    window.clearTimeout(hideTimer.current);
    hideTimer.current = window.setTimeout(function hide() {
      const held = root.current?.querySelector("[data-controls] :focus-visible, :popover-open");
      // a finger leaves :hover behind where it tapped, so only the mouse's counts
      const hovered = pointer.current === "mouse" && root.current?.querySelector("[data-controls]:hover");
      if (held || hovered) hideTimer.current = window.setTimeout(hide, 3000);
      else setActive(false);
    }, 3000);
  };

  // above 100% the sound goes through Web Audio, set up during a gesture that asks for it (a context made outside
  // one may stay silent, and the wheel is none: the next click or key brings it); an element can be connected only once
  const boost = (volume: number) => {
    const video = videoRef.current;
    if (!video || (!audio.current && (volume <= 1 || navigator.userActivation?.isActive === false))) return;
    if (!audio.current) {
      const context = new AudioContext();
      const gain = context.createGain();
      context.createMediaElementSource(video).connect(gain).connect(context.destination);
      audio.current = { context, gain };
    }
    audio.current.context.resume().catch(() => {});
    audio.current.gain.gain.value = Math.max(1, volume);
  };
  useEffect(() => {
    const holder = audio;
    return () => void holder.current?.context.close();
  }, []);
  // also when the boost is turned off or on again under Appearance in another tab
  useEffect(() => {
    if (audio.current) audio.current.gain.gain.value = Math.max(1, volume);
  }, [volume]);
  // Turned off while the sound goes through Web Audio, it stays there until the page loads again: said when the viewer
  // is back on this page.
  const sayDirectAfterReload = useEffectEvent(() =>
    toast(true, t("The volume is back at 100%. Reload the page to play the sound without the extra delay.")),
  );
  useEffect(() => {
    if (boostAllowed || !audio.current) return;
    if (!document.hidden) return sayDirectAfterReload();
    const say = () => sayDirectAfterReload();
    document.addEventListener("visibilitychange", say, { once: true });
    return () => document.removeEventListener("visibilitychange", say);
  }, [boostAllowed]);

  useEffect(() => {
    const video = videoRef.current;
    if (!video) return;
    video.volume = Math.min(1, prefs.volume);
    video.muted = prefs.muted;
    // the default too: a new source (an hls.js restart) starts at it
    video.playbackRate = video.defaultPlaybackRate = prefs.speed;
  }, [videoRef, prefs.volume, prefs.muted, prefs.speed]);

  const setVolume = (to: number) => {
    const level = volumeLevel(to, max);
    boost(level);
    setPrefs({ volume: level, muted: level === 0 });
    return level;
  };
  // a step by the wheel or a key, shown over the picture: the slider stays hidden until it's hovered
  const stepVolume = (step: number) => setFlash({ side: 0, text: percent(setVolume(volume + step)) });

  // unmuting a volume dragged to 0 brings the sound back
  const toggleMute = () => (prefs.volume === 0 ? setVolume(1) : setPrefs({ muted: !prefs.muted }));

  const togglePlay = () => {
    const video = videoRef.current;
    if (!video || !playable) return;
    boost(volume);
    if (video.paused) video.play().catch(() => {});
    else video.pause();
  };

  // Keeps where it is and whether it plays, for `goOn` once the next source has its metadata. A source that never had any
  // didn't move from what was kept before.
  const hold = (video: HTMLVideoElement) => (resume.current ??= { at: video.currentTime, playing: !video.paused });
  const swapTo = (video: HTMLVideoElement, to: string) => {
    hold(video);
    video.src = to;
  };
  const goOn = (video: HTMLVideoElement) => {
    if (!resume.current) return;
    const { at, playing } = resume.current;
    resume.current = null;
    video.currentTime = at;
    if (playing) video.play().catch(() => {});
  };
  // A saved file's error, which leaves the video dead until it is loaded again: the server was away longer than the
  // browser asks for, or another file took this one's place (a transcode). `busy`: a device plays it for now.
  const reload = async (video: HTMLVideoElement, busy = () => false) => {
    const error = video.error;
    if (!error || !src) return;
    if (error.code === MediaError.MEDIA_ERR_DECODE) {
      // a damaged spot is still there the next time
      if (damaged.current) return;
      damaged.current = true;
    }
    setWaiting(true);
    // Chromium pauses what failed once it has said so. Played again, the dead video keeps what the viewer wants of it, a
    // pause or a seek included, until it is back.
    if (!video.paused) setTimeout(() => video.play().catch(() => {}));
    // what a browser says of a format it can't play, and also of a file or a server that isn't there
    const refused = error.code === MediaError.MEDIA_ERR_SRC_NOT_SUPPORTED;
    // the page was left, or the video has another source
    const over = () => !video.isConnected || video.error !== error;
    for (let wait = refused ? 0 : RETRY; ; wait = RETRY) {
      await new Promise((done) => setTimeout(done, wait));
      if (over()) return;
      if (busy()) continue;
      const status = await fetch(src, { method: "HEAD" }).then((answer) => answer.status, () => 0);
      if (over()) return;
      if (status === 404) return setFailed("missing");
      if (status === 200) return wait === 0 ? setFailed("format") : swapTo(video, src);
    }
  };

  // `target` is what goes fullscreen: the player, or more around it
  const toggleFullscreen = (target: HTMLElement | null) => {
    const video = videoRef.current;
    if (document.fullscreenElement) return void document.exitFullscreen().catch(() => {});
    if (target?.requestFullscreen) target.requestFullscreen().catch(() => {});
    else (video as (HTMLVideoElement & { webkitEnterFullscreen?: () => void }) | null)?.webkitEnterFullscreen?.(); // iPhone
  };

  // what the keys both players have do; false for one that does nothing here, so the key keeps its usual meaning
  const shortcut = (s: Shortcut, key: string, m: Moves): boolean => {
    const speed = (step: SpeedStep) => setPrefs({ speed: nextSpeed(prefs.speed, step) });
    const seekBy = (secs: number) => m.seekTo(m.current() + secs);
    switch (s) {
      case "play": togglePlay(); break;
      case "back5": seekBy(-5); break;
      case "forward5": seekBy(5); break;
      case "back1": seekBy(-1); break;
      case "forward1": seekBy(1); break;
      case "forward60": seekBy(60); break;
      case "back60": seekBy(-60); break;
      case "back10": m.jump(-1); break;
      case "forward10": m.jump(1); break;
      case "quieter": stepVolume(-0.05); break;
      case "louder": stepVolume(0.05); break;
      case "mute": toggleMute(); break;
      case "slower": speed("slower"); break;
      case "faster": speed("faster"); break;
      case "halfSpeed": speed("half"); break;
      case "doubleSpeed": speed("double"); break;
      case "normalSpeed": speed("normal"); break;
      case "fullscreen": m.toggleFullscreen(); break;
      case "subtitles":
        if (!m.subtitles) return false;
        setPrefs({ subtitles: !prefs.subtitles });
        break;
      case "start": m.seekTo(m.from); break;
      case "end": m.seekTo(m.to); break;
      case "jump": m.seekTo(m.from + (Number(key) / 10) * (m.to - m.from)); break;
      default: return false;
    }
    return true;
  };

  // The wheel sets the volume over the volume control, and over the picture once the video has played here, also
  // where it would scroll the page; before that there is nothing to hear, so the page scrolls. The bar's other
  // controls, its menu and the key help keep their wheel. React's wheel events are passive, so this one isn't.
  const onWheel = useEffectEvent((e: WheelEvent) => {
    const target = e.target as Element;
    // sideways, zooming (Ctrl, a pinch), or a scroll the page already follows (not cancelable)
    if (Math.abs(e.deltaY) <= Math.abs(e.deltaX) || e.ctrlKey || e.metaKey || !e.cancelable || !playable) return;
    const onVolume = target.closest("[data-volume]");
    // only the player's own: a dialog it plays in (a clip's) doesn't count
    const control = target.closest("button, a, input, [role=slider], [popover], dialog");
    if (!onVolume && (!played.current || (control && root.current?.contains(control)))) return;
    e.preventDefault();
    const pixels = e.deltaY * (e.deltaMode === WheelEvent.DOM_DELTA_LINE ? 40 : e.deltaMode === WheelEvent.DOM_DELTA_PAGE ? 800 : 1);
    const { steps, kept } = wheelSteps(wheeled.current, pixels);
    wheeled.current = kept;
    if (steps) stepVolume(-steps * 0.05);
  });
  useEffect(() => {
    const player = root.current;
    if (!player) return;
    const handle = (e: WheelEvent) => onWheel(e);
    player.addEventListener("wheel", handle, { passive: false });
    return () => player.removeEventListener("wheel", handle);
  }, [root]);

  // Back in a tab that was hidden while it played, the picture may lag behind the sound (pictureBehind): a seek to where
  // the sound is starts both at one keyframe again, as jumping by hand does. It goes to the element, not through the
  // player's seekTo: nothing moves, so nothing the viewer sees should react as to a jump. A running recording's too:
  // the spot is in what hls.js has buffered, so it plays on from there. Measured on the second frame shown, as the
  // first can still be one decoded before.
  useEffect(() => {
    let hiddenAt = 0;
    let watching: { video: HTMLVideoElement; id: number } | null = null;
    const stopWatching = () => {
      if (watching) watching.video.cancelVideoFrameCallback(watching.id);
      watching = null;
    };
    const onVisibility = () => {
      stopWatching();
      if (document.hidden) return void (hiddenAt = performance.now());
      const video = videoRef.current;
      const playing = () => video && !video.paused && !video.ended && !video.seeking;
      if (!hiddenAt || !video || !playing()) return;
      const hiddenMs = performance.now() - hiddenAt;
      const resync = (frameTime: number | null) => {
        const at = video.currentTime;
        if (playing() && pictureBehind(at, frameTime, hiddenMs)) video.currentTime = at;
      };
      if (!video.requestVideoFrameCallback) return resync(null);
      const watch = (frames: number) => {
        const id = video.requestVideoFrameCallback((_, frame) => {
          if (frames > 1) return watch(frames - 1);
          watching = null;
          resync(frame.mediaTime);
        });
        watching = { video, id };
      };
      watch(2);
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
      stopWatching();
    };
  }, [videoRef]);

  useEffect(() => {
    const onChange = () => setFullscreen(document.fullscreenElement != null);
    document.addEventListener("fullscreenchange", onChange);
    return () => document.removeEventListener("fullscreenchange", onChange);
  }, []);

  useEffect(() => {
    if (!flash) return;
    const timer = setTimeout(() => setFlash(null), flash.ms ?? 600);
    return () => clearTimeout(timer);
  }, [flash]);

  return {
    failed,
    setFailed,
    playable,
    resume,
    hold,
    swapTo,
    goOn,
    reload,
    prefs,
    setPrefs,
    volume,
    max,
    // for the player's box: which pointer it was, and the mouse wakes the controls
    pointing: {
      onPointerDown: (e: React.PointerEvent) => (pointer.current = e.pointerType),
      onPointerMove: (e: React.PointerEvent) => {
        pointer.current = e.pointerType;
        if (e.pointerType === "mouse") wake();
      },
    },
    // for the <video>
    onPlay: () => {
      played.current = true;
      setPaused(false);
      wake();
    },
    onPause: () => setPaused(true),
    paused,
    waiting,
    setWaiting,
    fullscreen,
    active,
    setActive,
    shown,
    flash,
    setFlash,
    wake,
    setVolume,
    toggleMute,
    togglePlay,
    toggleFullscreen,
    shortcut,
  };
}

// The shortcuts work wherever the page has focus, but not while typing, in a dialog or menu (one the player isn't in:
// a clip plays in a dialog), or with Ctrl, Alt or Cmd (browser and system keys), except that German layouts type [ ] { }
// with AltGr or Option. Those that type something can be turned off under Appearance. `run` says what a shortcut does, false when it does nothing here.
export function usePlayerKeys(root: RefObject<HTMLDivElement | null>, bar: Bar, run: (shortcut: Shortcut, key: string) => boolean) {
  const letters = useLetterKeys();
  const onKey = useEffectEvent((e: KeyboardEvent) => {
    if (!letters && typesText(e.key)) return;
    const target = e.target as HTMLElement;
    const field = target.closest("input, textarea, select, [contenteditable]");
    if (e.defaultPrevented || (field && fieldKeeps(field instanceof HTMLInputElement && field.type === "range", e.key))) return;
    // with the focus on something outside the player (the chat's list, a button under the video) these keys scroll that
    // list or the page, as nothing else does without a mouse
    const elsewhere = target !== document.body && !root.current?.contains(target);
    if (elsewhere && /^(ArrowUp|ArrowDown|Page|Home|End)/.test(e.key)) return;
    if ([...document.querySelectorAll("dialog[open], :popover-open")].some((open) => !open.contains(root.current))) return;
    if (e.metaKey || ((e.ctrlKey || e.altKey) && !"[]{}".includes(e.key))) return;
    // Space and Enter on a button, link or summary press it
    if ((e.key === " " || e.key === "Enter") && target.closest("button, a, summary")) return;
    const shortcut = shortcutFor(e.key, e.shiftKey);
    if (!shortcut || !run(shortcut, e.key)) return;
    e.preventDefault();
    bar.wake();
  });
  // before the player is drawn: after it, a key pressed at once would be lost
  useLayoutEffect(() => {
    const handle = (e: KeyboardEvent) => onKey(e);
    window.addEventListener("keydown", handle);
    return () => window.removeEventListener("keydown", handle);
  }, []);
}

// The subtitles at `time`: the track's cues, read by the browser and drawn by the player (also while paused, when the
// browser has no cue changes to tell); in picture-in-picture only the browser can draw them. `src` is the track's.
export function useCue(trackRef: RefObject<HTMLTrackElement | null>, src: string | null, on: boolean, pip: boolean, time: number) {
  const [cues, setCues] = useState<VTTCue[]>([]);
  useEffect(() => {
    const element = trackRef.current;
    if (!element) return;
    element.track.mode = !on ? "disabled" : pip ? "showing" : "hidden";
    const loaded = () => setCues(Array.from(element.track.cues ?? []) as VTTCue[]);
    element.addEventListener("load", loaded);
    return () => element.removeEventListener("load", loaded);
  }, [trackRef, src, on, pip]);
  return on && !pip ? cues.filter((c) => time >= c.startTime && time < c.endTime).map((c) => c.text).join("\n") : "";
}

// The picture: a click plays or pauses and a double-click goes fullscreen; on a touch screen a tap shows or hides the
// controls, and a double tap on the left or right third seeks 10 s.
export function Surface({ bar, onJump, onFullscreen }: { bar: Bar; onJump: (side: -1 | 1) => void; onFullscreen: () => void }) {
  // when a click last only closed the settings menu: the second click of a double-click is no play or pause either
  const menuClosedAt = useRef(-1000);
  const lastTap = useRef({ at: 0, side: 0 });
  const pointer = useRef("mouse");
  const onUp = (e: React.PointerEvent<HTMLDivElement>) => {
    if (e.timeStamp - menuClosedAt.current < 400) return; // that click only closed the settings menu
    if (e.pointerType === "mouse") return e.button === 0 && bar.togglePlay();
    const box = e.currentTarget.getBoundingClientRect();
    const third = Math.floor(((e.clientX - box.left) / box.width) * 3);
    const side = third === 0 ? -1 : third === 2 ? 1 : 0;
    if (side && lastTap.current.side === side && e.timeStamp - lastTap.current.at < 300) {
      onJump(side);
      lastTap.current = { at: 0, side: 0 };
      return;
    }
    lastTap.current = { at: e.timeStamp, side };
    if (bar.active) bar.setActive(false);
    else bar.wake();
  };
  return (
    <div
      className="absolute inset-0"
      // the menu closes itself before the click's pointerup arrives here
      onPointerDown={(e) => {
        pointer.current = e.pointerType;
        if (e.currentTarget.closest("[data-player]")?.querySelector(":popover-open")) menuClosedAt.current = e.timeStamp;
      }}
      onPointerUp={onUp}
      onDoubleClick={() => pointer.current === "mouse" && onFullscreen()}
    />
  );
}

export function Cue({ text, raised, size }: { text: string; raised: boolean; size: Prefs["size"] }) {
  if (!text) return null;
  return (
    <div
      // over the controls while they show: moved, not re-laid out, so it glides along with their fade
      className={`pointer-events-none absolute inset-x-0 bottom-[5%] flex justify-center px-[5%] transition-transform duration-200 ${raised ? "-translate-y-[calc(7rem-5cqh)]" : ""}`}
    >
      <p
        className={`line-clamp-2 max-w-[80%] rounded-md px-[0.5em] py-[0.15em] text-center leading-snug whitespace-pre-line ${overlay}`}
        style={{ fontSize: SUBTITLE_SIZE[size] }}
      >
        {text}
      </p>
    </div>
  );
}

// Its place is there without a note too, so that screen readers hear one come.
export function Flash({ note }: { note: Note | null }) {
  return (
    <div role="status" className={`pointer-events-none absolute flex justify-center ${FLASH_PLACE[note?.side ?? 0]}`}>
      {note && <span className="mx-2 rounded-full bg-black/60 px-4 py-2 text-center text-sm font-medium text-white">{note.text}</span>}
    </div>
  );
}

// A spinner while it waits for video, the play button's shape while paused. The shape plays when tapped, as it looks
// like it does: a tap on the picture around it only shows the controls on a touch screen. Hidden from screen readers and
// the keyboard, which have the bar's Play button.
export function PlayState({ paused, waiting, onPlay }: { paused: boolean; waiting: boolean; onPlay: () => void }) {
  if (waiting && !paused) return <Spinner className="pointer-events-none absolute inset-0 m-auto size-12 border-4 text-fg" />;
  if (!paused || waiting) return null;
  return (
    <span
      aria-hidden
      onClick={onPlay}
      className="absolute inset-0 m-auto flex size-16 cursor-pointer items-center justify-center rounded-full bg-black/60 text-white max-sm:size-12"
    >
      <PlayIcon className="size-8 max-sm:size-6" />
    </span>
  );
}

// The bar at the bottom: the seek bar over a row of controls. Its shade is dark enough behind the row for its text over a
// white picture, and only darkens: a tap on it goes to the picture and the play button, which on a phone's small player
// reach into it.
export function Controls({ bar, seek, children }: { bar: Bar; seek: ReactNode; children: ReactNode }) {
  return (
    <div
      data-controls
      onFocus={bar.wake}
      className={`pointer-events-none absolute inset-x-0 bottom-0 bg-linear-to-t from-black/85 via-black/70 via-45% to-transparent px-3 pt-12 pb-1.5 transition-opacity duration-200 ${
        bar.shown ? "opacity-100 *:pointer-events-auto" : "opacity-0"
      }`}
    >
      {seek}
      <div className="flex items-center @min-[640px]:gap-1">{children}</div>
    </div>
  );
}

export function PlayButton({ bar }: { bar: Bar }) {
  const { t } = useT();
  const label = bar.paused ? t("Play") : t("Pause");
  return (
    <button type="button" className={barButton} aria-label={label} title={`${label} (K)`} onClick={bar.togglePlay}>
      {bar.paused ? <PlayIcon className="size-5" /> : <PauseIcon className="size-5" />}
    </button>
  );
}

// Below 348 px of player (a 375 px phone) they make way for the bar's other buttons, nine of 36 px; a double tap at
// either side seeks there too. In px: a container query in rem would move with the font size.
const jump = `${barButton} @max-[348px]:hidden`;

export function JumpButtons({ onJump }: { onJump: (side: -1 | 1) => void }) {
  const { t } = useT();
  return (
    <>
      <button type="button" className={jump} aria-label={t("Back 10 seconds")} title={`${t("Back 10 seconds")} (J)`} onClick={() => onJump(-1)}>
        <JumpIcon className="size-5" />
      </button>
      <button type="button" className={jump} aria-label={t("Forward 10 seconds")} title={`${t("Forward 10 seconds")} (L)`} onClick={() => onJump(1)}>
        <JumpIcon forward className="size-5" />
      </button>
    </>
  );
}

export function Volume({ bar }: { bar: Bar }) {
  const { t } = useT();
  const { prefs } = bar;
  return (
    <div data-volume className="group/volume flex items-center">
      <button
        type="button"
        className={barButton}
        aria-label={t("Mute")}
        aria-pressed={prefs.muted}
        title={`${t("Mute")} (M)`}
        onClick={bar.toggleMute}
      >
        <VolumeIcon level={prefs.muted ? 0 : bar.volume} className="size-5" />
      </button>
      {/* phones set the volume with their buttons */}
      <input
        type="range"
        min={0}
        max={Math.round(bar.max * 100)}
        value={prefs.muted ? 0 : Math.round(bar.volume * 100)}
        aria-label={t("Volume")}
        aria-valuetext={percent(prefs.muted ? 0 : bar.volume)}
        onChange={(e) => bar.setVolume(Number(e.target.value) / 100)}
        className="w-0 cursor-pointer accent-accent opacity-0 transition-opacity group-hover/volume:mx-1 group-hover/volume:w-24 group-hover/volume:opacity-100 focus-visible:mx-1 focus-visible:w-24 focus-visible:opacity-100 pointer-coarse:hidden"
      />
      {bar.volume > 1 && !prefs.muted && <span className="text-xs text-fg-2">{percent(bar.volume)}</span>}
    </div>
  );
}

// In a narrow player (a phone's, or a tablet's beside the sidebar) the buttons take the whole row: there it is a chip over the
// picture, above the chat's activity on the seek bar.
export function TimeLine({ children }: { children: ReactNode }) {
  return (
    <p className="flex min-w-0 items-baseline gap-1.5 text-sm text-fg-2 @max-[640px]:absolute @max-[640px]:top-0 @max-[640px]:left-3 @max-[640px]:rounded-md @max-[640px]:bg-black/75 @max-[640px]:px-1.5 @min-[640px]:ml-1">
      {children}
    </p>
  );
}

export function Elapsed({ time, length }: { time: number; length: number }) {
  return (
    <span className="shrink-0 text-xs">
      {clock(time)}
      {` / ${clock(length)}`}
    </span>
  );
}

// `ready` false: there will be subtitles, but not yet
export function CaptionsButton({ bar, on, ready }: { bar: Bar; on: boolean; ready: boolean }) {
  const { t } = useT();
  return (
    <button
      type="button"
      className={barButton}
      aria-label={t("Transcript as subtitles")}
      aria-pressed={on}
      disabled={!ready}
      title={ready ? `${t("Transcript as subtitles")} (C)` : t("Transcript not ready yet")}
      onClick={() => bar.setPrefs({ subtitles: !bar.prefs.subtitles })}
    >
      <CaptionsIcon className={`size-5 ${on ? "text-accent-text" : ""}`} />
    </button>
  );
}

// The gear and the settings menu it opens.
export function Gear({ id, onToggle, children }: { id: string; onToggle?: (e: React.ToggleEvent<HTMLDivElement>) => void; children: ReactNode }) {
  const { t } = useT();
  return (
    <>
      <button type="button" className={barButton} aria-label={t("Settings")} title={t("Settings")} popoverTarget={id} onBlur={closeOnLeave(id)}>
        <GearIcon className="size-5" />
      </button>
      {/* in a small player it may cover the page around it: cut to the picture's height it would seem to end early */}
      <div id={id} popover="auto" onToggle={onToggle} onBlur={closeOnLeave(id)} className={`menu menu-up max-h-[max(80cqh,min(26rem,100dvh-6rem))] w-72 overflow-y-auto ${floating} p-1`}>
        {children}
      </div>
    </>
  );
}

export function SpeedSetting({ bar }: { bar: Bar }) {
  const { t } = useT();
  return (
    <>
      <p className={`${caption} px-3 pt-2 pb-1`}>
        {t("Speed")} <span className="font-normal">· {bar.prefs.speed}×</span>
      </p>
      <Segmented
        label={t("Speed")}
        value={String(bar.prefs.speed)}
        options={SPEEDS.map((s) => [String(s), `${s}×`])}
        onChange={(s) => bar.setPrefs({ speed: Number(s) })}
        // its own inset, so it doesn't sit in the menu's corner
        className="mx-1 mb-2 grid grid-cols-4"
      />
    </>
  );
}

export function SubtitleSettings({ bar }: { bar: Bar }) {
  const { t } = useT();
  const { prefs, setPrefs } = bar;
  return (
    <div className="space-y-2 border-t border-border px-3 py-2">
      <label className="flex items-center justify-between gap-3 text-sm">
        {t("Transcript as subtitles")}
        <input type="checkbox" checked={prefs.subtitles} onChange={(e) => setPrefs({ subtitles: e.target.checked })} className={checkbox} />
      </label>
      <Segmented
        label={t("Subtitle size")}
        value={String(prefs.size)}
        options={[
          ["0", t("Small")],
          ["1", t("Medium")],
          ["2", t("Large")],
        ]}
        onChange={(size) => setPrefs({ size: Number(size) as Prefs["size"] })}
      />
    </div>
  );
}

export function FullscreenButton({ bar, onClick }: { bar: Bar; onClick: () => void }) {
  const { t } = useT();
  const label = bar.fullscreen ? t("Leave fullscreen") : t("Fullscreen");
  return (
    <button type="button" className={barButton} aria-label={label} title={`${label} (F)`} onClick={onClick}>
      <FullscreenIcon exit={bar.fullscreen} className="size-5" />
    </button>
  );
}
