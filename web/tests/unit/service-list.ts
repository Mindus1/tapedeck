import type { Service } from "../../app/_lib/api.ts";

const service = (id: string, name: string, prefix: string, hosts: string[], channel_url: string | null, able: Partial<Service>): Service => ({
  id,
  name,
  prefix,
  hosts,
  channel_url,
  qualities: ["best", "720p", "worst"],
  built_in: true,
  chat: false,
  vods: false,
  search: false,
  announced: false,
  from_start: false,
  categories: false,
  problem: null,
  update: null,
  ...able,
});

// The built-in services as GET /services lists them (`lists_the_services_and_what_they_can_do` in the backend).
export const BUILT_IN: Service[] = [
  service("twitch", "Twitch", "", ["twitch.tv"], "https://www.twitch.tv/{channel}", { chat: true, vods: true, search: true, announced: true, categories: true }),
  service("youtube", "YouTube", "yt:", ["youtube.com", "youtu.be"], "https://www.youtube.com/channel/{channel}", {
    chat: true,
    vods: true,
    announced: true,
    from_start: true,
    categories: true,
  }),
  service("kick", "Kick", "kick:", ["kick.com"], "https://kick.com/{channel}", { chat: true, vods: true, search: true, categories: true }),
  service("other", "Other", "web:", [], null, { categories: true }),
];

// One that was added, with nothing but recording.
export const DEMO = service("demo", "Demo", "dm:", ["demo.example"], "https://demo.example/{channel}/", { built_in: false });
