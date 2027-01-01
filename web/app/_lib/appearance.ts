// What a browser shows of Settings › Appearance. The server keeps it for each person (GET /appearance) and the browser a
// copy, for the first paint and the pages without a login; after the viewer password the browser's is the only one.
import type { Appearance, KeptAppearance } from "./api";

// until something is picked
export const DEFAULTS: Required<Appearance> = {
  theme: "system",
  accent: "#7c3aed",
  language: "auto",
  length: "stream",
  volume_boost: true,
  player_keys: true,
};

// What to show once the server said who is asking and what it keeps for them: `copy` is what the browser has, `owner` the
// person whose copy that is ("": nobody's, so the viewer password's or from before the server kept any), `own` what it had
// before it was somebody's. `take`: the server has nothing of theirs yet and takes the copy over.
export function settle({ person, settings }: KeptAppearance, copy: Appearance, owner: string, own: Appearance): { show: Appearance; take: boolean } {
  if (person == null) return { show: owner ? own : copy, take: false };
  if (settings) return { show: settings, take: false };
  // somebody else's
  if (owner && owner !== person) return { show: {}, take: false };
  return { show: copy, take: Object.keys(copy).length > 0 };
}
