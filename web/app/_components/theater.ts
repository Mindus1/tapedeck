import { useEffect, useRef, useState } from "react";

// Theater mode takes an entry in the history, so that going back leaves it: on a phone, without a keyboard and with the
// app's navigation hidden, the back gesture may be the only way out. Leaving it otherwise goes back over that entry too,
// unless another recording was opened from it, which has an entry of its own (`id` tells).
export function useTheater(id: number | string) {
  const [theater, setTheater] = useState(false);
  // whether that entry is the one shown: a jump within the recording replaces what the entry holds, so it can't say
  const own = useRef(false);
  useEffect(() => () => void (own.current = false), [id]);
  useEffect(() => {
    if (!theater) return;
    const leave = () => setTheater(false);
    addEventListener("popstate", leave);
    return () => {
      removeEventListener("popstate", leave);
      // theater mode's fullscreen (the video with its chat) ends with it
      if (document.fullscreenElement) document.exitFullscreen().catch(() => {});
    };
  }, [theater]);
  const onTheater = (on: boolean) => {
    if (on === theater) return;
    if (on) {
      history.pushState(null, "");
      own.current = true;
      setTheater(true);
    } else if (own.current) history.back();
    else setTheater(false);
  };
  return [theater, onTheater] as const;
}

// What holds the player and, after it, the chat (`data-theater`). With a chat it goes by the screen's shape, not its
// width: a phone held sideways is short of md when Android's font size makes a rem larger. Wider than tall, the chat is
// beside the video, at most a third of the width. Taller than wide, it is under the video, whose row is as tall as the
// video at full width (the player has no height of its own to go by), leaving the chat at least 40 %.
export const theaterGrid = (chat: boolean) =>
  `fixed inset-0 z-40 grid animate-fade bg-black text-fg scheme-dark ${
    chat
      ? "portrait:grid-rows-[min(56.25vw,60dvh)_minmax(0,1fr)] landscape:grid-cols-[minmax(0,1fr)_min(20rem,33vw)] landscape:grid-rows-1"
      : "grid-rows-1"
  }`;
