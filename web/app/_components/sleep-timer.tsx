import { useEffect, useEffectEvent, useRef, useState } from "react";
import type { Chapter } from "../_lib/api";
import { clock } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { MoonIcon } from "./icons";
import { caption, Segmented } from "./ui";

// When the player pauses by itself: once its minutes are over (`until`, in ms), or with the chapter that is playing. The page
// holds it, as the next player (the recording saved meanwhile, a link's next video) goes on with it.
export type Sleep = { minutes: number; until: number } | "chapter" | null;
export type SleepProps = { sleep: Sleep; onSleep: (sleep: Sleep) => void };

const MINUTES = [15, 30, 60];

// `time` is where the video is. `pause` is what the timer does when it is over: false while there is no video yet that it
// could pause, a player still loading, which would play on once it is there.
export function useSleepTimer({ sleep, onSleep }: SleepProps, chapters: Chapter[], time: number, speed: number, pause: () => boolean) {
  const until = sleep === "chapter" ? null : (sleep?.until ?? null);
  const [left, setLeft] = useState(0);
  const chapterOf = (secs: number) => chapters.findIndex((c) => secs >= c.start && secs < c.end);
  // the chapter it played last, by its place: a running one learns only later when it ended
  const playing = useRef(-1);

  const stop = () => {
    if (pause()) onSleep(null);
  };
  const timeIsUp = useEffectEvent(stop);
  useEffect(() => {
    if (until == null) return;
    const tick = () => {
      const ms = until - Date.now();
      setLeft(Math.max(0, ms / 1000));
      if (ms <= 0) timeIsUp();
    };
    tick();
    const timer = setInterval(tick, 1000);
    return () => clearInterval(timer);
  }, [until]);

  const chapterEnd = chapters[chapterOf(time)]?.end ?? Infinity;
  return {
    on: sleep,
    byChapter: chapters.length > 1,
    set: onSleep,
    // seconds until it pauses; null when it is off or a running recording's chapter has no end yet
    left: until != null ? left : sleep === "chapter" && Number.isFinite(chapterEnd) ? (chapterEnd - time) / speed : null,
    // as the video plays on to `secs`, or jumps there
    follow: (secs: number, jumped: boolean) => {
      const now = chapterOf(secs);
      // on to a later one or past the last: an earlier one is a gap that was filled in and moved the chapters
      const over = !jumped && playing.current >= 0 && (now > playing.current || now < 0);
      playing.current = now;
      if (sleep === "chapter" && over) stop();
    },
    // whether the video's end was the timer's too, its last chapter's
    ended: () => {
      if (sleep === "chapter") onSleep(null);
      return sleep === "chapter";
    },
  };
}
export type SleepTimer = ReturnType<typeof useSleepTimer>;

export function SleepSetting({ timer }: { timer: SleepTimer }) {
  const { t } = useT();
  const { on } = timer;
  return (
    <div className="border-t border-border">
      <p className={`${caption} px-3 pt-2 pb-1`}>{t("Sleep timer")}</p>
      <Segmented
        label={t("Sleep timer")}
        value={on === "chapter" ? on : String(on?.minutes ?? 0)}
        options={[
          ["0", t("Off")],
          ...MINUTES.map((n): [string, string] => [String(n), t("{n} min", { n })]),
          ...(timer.byChapter ? [["chapter", t("End of chapter")] as [string, string]] : []),
        ]}
        // the same minutes again start over
        onChange={(v) => timer.set(v === "0" ? null : v === "chapter" ? v : { minutes: Number(v), until: Date.now() + Number(v) * 60_000 })}
        className="mx-1 mb-2 grid grid-cols-4 [&>:nth-child(5)]:col-span-4 [&>button]:px-1"
      />
    </div>
  );
}

// While the timer is on: beside the time, and in a narrow player, where that is a chip on the left (TimeLine), one on the
// right, clear of the play button's shape between them.
export function SleepLeft({ timer }: { timer: SleepTimer }) {
  const { t } = useT();
  if (!timer.on) return null;
  return (
    <span
      className="inline-flex shrink-0 items-center gap-1 text-xs text-fg-2 @max-[640px]:absolute @max-[640px]:top-0 @max-[640px]:right-3 @max-[640px]:rounded-md @max-[640px]:bg-black/75 @max-[640px]:px-1.5 @max-[640px]:py-0.5 @min-[640px]:ml-2"
      title={t("Sleep timer")}
    >
      <MoonIcon className="size-3.5" />
      <span className="sr-only">{t("Sleep timer")}</span>
      {timer.left != null && <span>{clock(timer.left)}</span>}
    </span>
  );
}
