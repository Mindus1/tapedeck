import type { CSSProperties, ReactElement, ReactNode } from "react";
import type { ServiceIcon } from "../_lib/api";
import { inBothThemes } from "../_lib/name-color";
import { type Platform, serviceOf } from "../_lib/services";

// Stroke icons on a 24px grid; size and color come from the className (size-4, text-muted …). A solid icon is the
// same outline filled (fill="currentColor" on its shapes), so solid and outline ones sit together in one row.
function Icon({ className = "", children }: { className?: string; children: ReactNode }) {
  return (
    <svg
      viewBox="0 0 24 24"
      fill="none"
      stroke="currentColor"
      strokeWidth={1.75}
      strokeLinecap="round"
      strokeLinejoin="round"
      className={sized(className)}
      aria-hidden
    >
      {children}
    </svg>
  );
}

type P = { className?: string };

// size-4 unless the classes give a size: other classes (a rotation, a margin) don't drop the default
const sized = (className: string) => `shrink-0 ${/\bsize-/.test(className) ? "" : "size-4"} ${className}`;

export const NowIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="12" cy="12" r="2.5" />
    <path d="M7.8 16.2a6 6 0 0 1 0-8.4M16.2 7.8a6 6 0 0 1 0 8.4M4.9 19.1a10 10 0 0 1 0-14.2M19.1 4.9a10 10 0 0 1 0 14.2" />
  </Icon>
);
export const LibraryIcon = (p: P) => (
  <Icon {...p}>
    <rect x="3" y="5" width="18" height="14" rx="2" />
    <path d="M10 9.5v5l4.5-2.5z" />
  </Icon>
);
export const ChannelsIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="9" cy="8" r="3.5" />
    <path d="M2.5 20a6.5 6.5 0 0 1 13 0M16 4.6a3.5 3.5 0 0 1 0 6.8M18.5 14.4A6.5 6.5 0 0 1 21.5 20" />
  </Icon>
);
export const ListIcon = (p: P) => (
  <Icon {...p}>
    <path d="M9 6h11M9 12h11M9 18h11M4.5 6h.01M4.5 12h.01M4.5 18h.01" />
  </Icon>
);
export const GridIcon = (p: P) => (
  <Icon {...p}>
    <rect x="4" y="4" width="6.5" height="6.5" rx="1.5" />
    <rect x="13.5" y="4" width="6.5" height="6.5" rx="1.5" />
    <rect x="4" y="13.5" width="6.5" height="6.5" rx="1.5" />
    <rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.5" />
  </Icon>
);
export const ActivityIcon = (p: P) => (
  <Icon {...p}>
    <path d="M3 12h4l3-8 4 16 3-8h4" />
  </Icon>
);
export const GearIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="12" cy="12" r="3" />
    <circle cx="12" cy="12" r="7" />
    <path d="M12 2v3M12 19v3M2 12h3M19 12h3M4.9 4.9 7 7M17 17l2.1 2.1M4.9 19.1 7 17M17 7l2.1-2.1" />
  </Icon>
);
export const CalendarIcon = (p: P) => (
  <Icon {...p}>
    <rect x="3" y="5" width="18" height="16" rx="2" />
    <path d="M3 10h18M8 3v4M16 3v4" />
  </Icon>
);
export const FilterIcon = (p: P) => (
  <Icon {...p}>
    <path d="M4 7h16M7 12h10M10 17h4" />
  </Icon>
);
export const SearchIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="11" cy="11" r="7" />
    <path d="M20 20l-3.5-3.5" />
  </Icon>
);
export const PlusIcon = (p: P) => (
  <Icon {...p}>
    <path d="M12 5v14M5 12h14" />
  </Icon>
);
export const CloseIcon = (p: P) => (
  <Icon {...p}>
    <path d="M6 6l12 12M18 6L6 18" />
  </Icon>
);
export const StarIcon = ({ filled, ...p }: P & { filled?: boolean }) => (
  <Icon {...p}>
    <path d="M12 3.5l2.6 5.3 5.9.9-4.3 4.1 1 5.8L12 16.9l-5.2 2.7 1-5.8-4.3-4.1 5.9-.9z" fill={filled ? "currentColor" : "none"} />
  </Icon>
);
export const TrashIcon = (p: P) => (
  <Icon {...p}>
    <path d="M4 7h16M9 7V4.5a.5.5 0 0 1 .5-.5h5a.5.5 0 0 1 .5.5V7M6 7l1 12a1 1 0 0 0 1 1h8a1 1 0 0 0 1-1l1-12M10 11v5M14 11v5" />
  </Icon>
);
export const PencilIcon = (p: P) => (
  <Icon {...p}>
    <path d="M4 20l1-4L16 5a2.1 2.1 0 0 1 3 3L8 19zM14 7l3 3" />
  </Icon>
);
export const ChartIcon = (p: P) => (
  <Icon {...p}>
    <path d="M4 20h16M7 16v-5M12 16V5M17 16V9" />
  </Icon>
);
export const BookmarkIcon = (p: P) => (
  <Icon {...p}>
    <path d="M7 4h10a1 1 0 0 1 1 1v15l-6-4.5L6 20V5a1 1 0 0 1 1-1z" />
  </Icon>
);
export const ScissorsIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="6" cy="6.5" r="2.5" />
    <circle cx="6" cy="17.5" r="2.5" />
    <path d="M8.1 8 20 17M8.1 16 20 7" />
  </Icon>
);
export const DownloadIcon = (p: P) => (
  <Icon {...p}>
    <path d="M12 4v11M7 10l5 5 5-5M5 20h14" />
  </Icon>
);
export const ShareIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="6" cy="12" r="2.5" />
    <circle cx="17.5" cy="5.5" r="2.5" />
    <circle cx="17.5" cy="18.5" r="2.5" />
    <path d="m8.2 10.8 7.1-4M8.2 13.2l7.1 4" />
  </Icon>
);
export const TheaterIcon = (p: P) => (
  <Icon {...p}>
    <rect x="2" y="6" width="20" height="12" rx="2" />
  </Icon>
);
export const ExternalIcon = (p: P) => (
  <Icon {...p}>
    <path d="M14 4h6v6M20 4l-9 9M18 14v5a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V7a1 1 0 0 1 1-1h5" />
  </Icon>
);
export const ChevronIcon = (p: P) => (
  <Icon {...p}>
    <path d="M9 6l6 6-6 6" />
  </Icon>
);
export const ArchiveIcon = (p: P) => (
  <Icon {...p}>
    <rect x="3" y="4" width="18" height="5" rx="1" />
    <path d="M5 9v9a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V9M10 13h4" />
  </Icon>
);
export const EyeIcon = (p: P) => (
  <Icon {...p}>
    <path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z" />
    <circle cx="12" cy="12" r="3" />
  </Icon>
);
export const FolderIcon = (p: P) => (
  <Icon {...p}>
    <path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z" />
  </Icon>
);
export const BoltIcon = (p: P) => (
  <Icon {...p}>
    <path d="M13 3L5 14h6l-1 7 8-11h-6z" />
  </Icon>
);
export const CheckIcon = (p: P) => (
  <Icon {...p}>
    <path d="M5 12.5l4.5 4.5L19 7.5" />
  </Icon>
);
export const AlertIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="12" cy="12" r="9" />
    <path d="M12 7.5v5.5M12 16.5h.01" />
  </Icon>
);
export const GaugeIcon = (p: P) => (
  <Icon {...p}>
    <path d="M4.5 17a8.5 8.5 0 1 1 15 0M12 14l3.5-4.5" />
    <circle cx="12" cy="14" r="1" />
  </Icon>
);
export const ClockIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="12" cy="12" r="9" />
    <path d="M12 7v5l3 2" />
  </Icon>
);
// the player's sleep timer
export const MoonIcon = (p: P) => (
  <Icon {...p}>
    <path d="M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5z" />
  </Icon>
);
// The settings' sections that nothing else in the app has an icon for
export const ChecklistIcon = (p: P) => (
  <Icon {...p}>
    <path d="M3.5 7l2 2 3.5-4M3.5 16.5l2 2 3.5-4M13 7.5h7.5M13 17h7.5" />
  </Icon>
);
export const PlugIcon = (p: P) => (
  <Icon {...p}>
    <path d="M9 7.5V3M15 7.5V3M6 7.5h12V12a5 5 0 0 1-5 5h-2a5 5 0 0 1-5-5zM12 17v4" />
  </Icon>
);
// what can be added to Tapedeck; an extension's service has its own mark or the plug
export const ExtensionsIcon = (p: P) => (
  <Icon {...p}>
    <rect x="4" y="4" width="6.5" height="6.5" rx="1.5" />
    <rect x="4" y="13.5" width="6.5" height="6.5" rx="1.5" />
    <rect x="13.5" y="13.5" width="6.5" height="6.5" rx="1.5" />
    <path d="M16.75 3.5v7.5M13 7.25h7.5" />
  </Icon>
);
export const BellIcon = (p: P) => (
  <Icon {...p}>
    <path d="M6 9a6 6 0 0 1 12 0c0 5.5 2.5 7.5 2.5 7.5h-17S6 14.5 6 9zM10 20a2.3 2.3 0 0 0 4 0" />
  </Icon>
);
export const LockIcon = (p: P) => (
  <Icon {...p}>
    <rect x="4.5" y="10.5" width="15" height="10" rx="2" />
    <path d="M8 10.5V7.5a4 4 0 0 1 8 0v3M12 14.5v2" />
  </Icon>
);
export const ContrastIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="12" cy="12" r="9" />
    <path d="M12 3a9 9 0 0 1 0 18z" fill="currentColor" />
  </Icon>
);
export const ServerIcon = (p: P) => (
  <Icon {...p}>
    <rect x="3" y="4" width="18" height="7" rx="2" />
    <rect x="3" y="13" width="18" height="7" rx="2" />
    <path d="M7 7.5h.01M7 16.5h.01" />
  </Icon>
);
// Transcoded: the same video in less space.
export const ShrinkIcon = (p: P) => (
  <Icon {...p}>
    <path d="M4 14h6v6M20 10h-6V4M14 10l7-7M3 21l7-7" />
  </Icon>
);
// Platform marks, filled; their color comes from the className (text-twitch, text-youtube,
// text-kick), or use PlatformIcon. With the logo, the only shapes not drawn through Icon (other sites' globe is).
const TwitchIcon = ({ className = "" }: P) => (
  <svg viewBox="0 0 24 24" fill="currentColor" className={sized(className)} aria-hidden>
    <path d="M4.3 2 3 5.5v14.2h4.9V22h2.7l2.3-2.3h3.6L21.4 15V2H4.3Zm15.3 12.1-3 3h-4.8L9.2 19.7v-2.6H5.1V3.8h14.5v10.3ZM16.5 7.4h-1.8v5.3h1.8V7.4Zm-4.9 0H9.8v5.3h1.8V7.4Z" />
  </svg>
);
const YouTubeIcon = ({ className = "" }: P) => (
  <svg viewBox="0 0 24 24" fill="currentColor" className={sized(className)} aria-hidden>
    <path
      fillRule="evenodd"
      d="M21.6 7.2a2.5 2.5 0 0 0-1.8-1.8C18.2 5 12 5 12 5s-6.2 0-7.8.4a2.5 2.5 0 0 0-1.8 1.8C2 8.8 2 12 2 12s0 3.2.4 4.8a2.5 2.5 0 0 0 1.8 1.8c1.6.4 7.8.4 7.8.4s6.2 0 7.8-.4a2.5 2.5 0 0 0 1.8-1.8c.4-1.6.4-4.8.4-4.8s0-3.2-.4-4.8ZM10 15.1V8.9l5.2 3.1-5.2 3.1Z"
    />
  </svg>
);
// Kick's blocky K.
const KickIcon = ({ className = "" }: P) => (
  <svg viewBox="0 0 24 24" fill="currentColor" className={sized(className)} aria-hidden>
    <path d="M4 3h5v5h2V6h2V4h2V3h5v6h-2v2h-2v2h2v2h2v6h-5v-1h-2v-2h-2v-2H9v5H4V3Z" />
  </svg>
);
// Other sites have no brand: a globe, drawn as the icons are.
const GlobeIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="12" cy="12" r="9" />
    <path d="M3 12h18M12 3a4.5 9 0 0 1 0 18a4.5 9 0 0 1 0-18" />
  </Icon>
);
const MARKS: Record<Platform, [(p: P) => ReactElement, string] | undefined> = {
  twitch: [TwitchIcon, "text-twitch"],
  youtube: [YouTubeIcon, "text-youtube"],
  kick: [KickIcon, "text-kick"],
  other: [GlobeIcon, "text-muted"],
};
// A platform's mark in its color, or gray (`muted`) where there are many; an extension's is the one it brings (`icon` for one
// that isn't installed), else the plug.
export function PlatformIcon({
  platform,
  icon = serviceOf(platform)?.icon,
  muted,
  className = "",
}: P & { platform: Platform; icon?: ServiceIcon | null; muted?: boolean }) {
  if (icon) {
    const color = !muted && icon.color && inBothThemes(icon.color);
    return (
      <svg
        viewBox="0 0 24 24"
        fill="currentColor"
        className={`${sized(className)} ${color ? "own-color" : "text-muted"}`}
        style={color ? ({ "--own-light": color.light, "--own-dark": color.dark } as CSSProperties) : undefined}
        aria-hidden
      >
        <path d={icon.path} />
      </svg>
    );
  }
  const [Mark, color] = MARKS[platform] ?? [PlugIcon, "text-muted"];
  return <Mark className={`${className} ${muted ? "text-muted" : color}`} />;
}
// Centered by eye: the triangle's center of mass sits a little right of the middle, where it looks centered (its box
// would sit further right, its centroid alone looks too far left), so no button needs to nudge it.
export const PlayIcon = (p: P) => (
  <Icon {...p}>
    <path d="M8.5 5v14l11.5-7z" fill="currentColor" />
  </Icon>
);
export const PauseIcon = (p: P) => (
  <Icon {...p}>
    <rect x="6.5" y="5" width="3" height="14" rx="1" fill="currentColor" />
    <rect x="14.5" y="5" width="3" height="14" rx="1" fill="currentColor" />
  </Icon>
);
// The player's controls
export const VolumeIcon = ({ level, ...p }: P & { level: number }) => (
  <Icon {...p}>
    <path d="M4 9.5h3.5L12 5.5v13l-4.5-4H4z" />
    {level === 0 ? <path d="M16 9.5l5 5M21 9.5l-5 5" /> : <path d="M15.5 9.5a3.5 3.5 0 0 1 0 5" />}
    {level > 0.5 && <path d="M18 7a7 7 0 0 1 0 10" />}
  </Icon>
);
export const CaptionsIcon = (p: P) => (
  <Icon {...p}>
    <rect x="3" y="5" width="18" height="14" rx="2" />
    <path d="M10.5 10.2a2.2 2.2 0 1 0 0 3.6M17 10.2a2.2 2.2 0 1 0 0 3.6" />
  </Icon>
);
export const PipIcon = (p: P) => (
  <Icon {...p}>
    <rect x="3" y="5" width="18" height="14" rx="2" />
    <rect x="12" y="11.5" width="6.5" height="5" rx="1" fill="currentColor" />
  </Icon>
);
export const CastIcon = (p: P) => (
  <Icon {...p}>
    <path d="M3 8V7a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2h-5M3 12a7 7 0 0 1 7 7M3 15.5a3.5 3.5 0 0 1 3.5 3.5M3 19h.01" />
  </Icon>
);
export const FullscreenIcon = ({ exit, ...p }: P & { exit?: boolean }) => (
  <Icon {...p}>
    <path d={exit ? "M9 4v5H4M15 4v5h5M9 20v-5H4M15 20v-5h5" : "M4 9V4h5M20 9V4h-5M4 15v5h5M20 15v5h-5"} />
  </Icon>
);
export const SkipIcon = ({ back, className = "" }: P & { back?: boolean }) => (
  <Icon className={`${className} ${back ? "-scale-x-100" : ""}`}>
    <path d="M5.5 6v12l9-6z" fill="currentColor" />
    <path d="M18.5 5.5v13" />
  </Icon>
);
// A circular arrow around "10": 10 seconds back, or with `forward` on; only the arrow turns, not the digits.
export const JumpIcon = ({ forward, className }: P & { forward?: boolean }) => (
  <Icon className={className}>
    <g transform={forward ? "matrix(-1 0 0 1 24 0)" : undefined}>
      <path d="M5.07 8.5A8 8 0 1 0 12 4.5" />
      <path d="M14.5 2 12 4.5 14.5 7" />
    </g>
    <text x="12" y="12.75" textAnchor="middle" dominantBaseline="central" fontSize="6.5" fontWeight="600" fill="currentColor" stroke="none">
      10
    </text>
  </Icon>
);
export const MoreIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="5" cy="12" r="1" fill="currentColor" />
    <circle cx="12" cy="12" r="1" fill="currentColor" />
    <circle cx="19" cy="12" r="1" fill="currentColor" />
  </Icon>
);
export const VideoIcon = (p: P) => (
  <Icon {...p}>
    <rect x="3" y="6" width="13" height="12" rx="2" />
    <path d="M16 10.5l5-3v9l-5-3z" />
  </Icon>
);
export const ShieldIcon = (p: P) => (
  <Icon {...p}>
    <path d="M12 3.5l7 2.5v5.5c0 4.2-2.8 7.4-7 9-4.2-1.6-7-4.8-7-9V6z" />
  </Icon>
);
export const ShieldCheckIcon = (p: P) => (
  <Icon {...p}>
    <path d="M12 3.5l7 2.5v5.5c0 4.2-2.8 7.4-7 9-4.2-1.6-7-4.8-7-9V6z" />
    <path d="M8.8 12l2.3 2.3 4.1-4.4" />
  </Icon>
);
export const GemIcon = (p: P) => (
  <Icon {...p}>
    <path d="M7 4.5h10l4 5-9 10-9-10z" />
    <path d="M3 9.5h18" />
  </Icon>
);
export const RibbonIcon = (p: P) => (
  <Icon {...p}>
    <circle cx="12" cy="9" r="5.5" />
    <path d="M8.5 13.5L7 20.5l5-2.5 5 2.5-1.5-7" />
  </Icon>
);
export const GiftIcon = (p: P) => (
  <Icon {...p}>
    <path d="M3.5 8h17v4h-17zM5 12v8.5h14V12M12 8v12.5" />
    <path d="M12 8c-1.5-4.5-6-5-6-2 0 1.5 2 2 6 2zm0 0c1.5-4.5 6-5 6-2 0 1.5-2 2-6 2z" />
  </Icon>
);

// The logo is a reel: its own shape, drawn a little heavier than the icons.
export const LogoMark = () => (
  <span className="inline-flex size-8 items-center justify-center rounded-lg bg-accent text-white">
    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={2} className="size-4 shrink-0" aria-hidden>
      <circle cx="12" cy="12" r="8" />
      <circle cx="12" cy="12" r="3" fill="currentColor" />
    </svg>
  </span>
);
