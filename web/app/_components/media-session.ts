import { type RefObject, useEffect, useEffectEvent, useRef } from "react";

const ACTIONS = ["play", "pause", "seekbackward", "seekforward", "seekto"] as const;

// not in an Android app that shows a page inside itself (WebView)
const supported = () => "mediaSession" in navigator;

// What a phone's lock screen, a headset's buttons and a computer's media keys show and control: the player that
// started last, until it goes. Where it is and how long it is the browser takes from the video itself.
export function useMediaSession(
  videoRef: RefObject<HTMLVideoElement | null>,
  { title, artist = "", picture }: { title: string; artist?: string; picture?: string | null },
  { seekBy, seekTo }: { seekBy: (secs: number) => void; seekTo: (secs: number) => void },
) {
  const shown = useRef<MediaMetadata>(null);
  useEffect(() => {
    if (!supported()) return;
    shown.current ??= new MediaMetadata();
    Object.assign(shown.current, { title, artist, artwork: picture ? [{ src: picture }] : [] });
  }, [title, artist, picture]);

  const act = useEffectEvent(({ action, seekOffset, seekTime }: MediaSessionActionDetails) => {
    const video = videoRef.current;
    // a device that names its own step has it on the button
    const step = seekOffset ?? 10;
    switch (action) {
      case "play": video?.play().catch(() => {}); break;
      case "pause": video?.pause(); break;
      case "seekbackward": seekBy(-step); break;
      case "seekforward": seekBy(step); break;
      case "seekto": if (seekTime != null) seekTo(seekTime); break;
    }
  });
  useEffect(() => {
    const video = videoRef.current;
    const session = navigator.mediaSession;
    if (!video || !supported()) return;
    const take = () => {
      session.metadata = shown.current;
      for (const action of ACTIONS) session.setActionHandler(action, (details) => act(details));
    };
    video.addEventListener("play", take);
    return () => {
      video.removeEventListener("play", take);
      // another player's by now: a clip's in its dialog
      if (session.metadata !== shown.current) return;
      session.metadata = null;
      for (const action of ACTIONS) session.setActionHandler(action, null);
    };
  }, [videoRef]);
}
