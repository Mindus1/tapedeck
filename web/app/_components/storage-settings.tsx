import { api, type StorageSettings } from "../_lib/api";
import { size } from "../_lib/format";
import { useT } from "../_lib/i18n";
import { useActions } from "./actions";
import { FolderField } from "./folder-picker";
import { useSettingsDraft } from "./settings-draft";
import { ActionButton, button, Card, field, Row, rows, Select, Toggle } from "./ui";

// English source strings; show them with t()
export const CODECS: [StorageSettings["transcode_codec"], string][] = [
  ["", "Off"],
  ["av1", "AV1 (smallest)"],
  ["hevc", "HEVC (H.265)"],
];

// Media-server files, night transcodes and the archive folder.
export function LibrarySection({ storage }: { storage: StorageSettings }) {
  const { value, patch } = useSettingsDraft();
  const { t, lang } = useT();
  const s = value("settings");
  const f = value("storage");
  const index = storage.chat_index;
  const encoders = f.transcode_codec ? storage.encoders[f.transcode_codec] : [];
  const picked = encoders.includes(f.transcode_encoder) ? f.transcode_encoder : "";
  const [from, to] = f.transcode_hours;
  const when = f.transcode_when === "after" ? t("Right after each recording") : t("Between {from}:00 and {to}:00", { from, to });
  const hour = (i: 0 | 1, value: string) =>
    patch("storage", { transcode_hours: (i === 0 ? [Number(value), to] : [from, Number(value)]) as [number, number] });
  return (
    <>
      <Card title={t("Media servers")}>
        <div className={rows}>
          <Row
          id="nfo_export"
          label={t("Write .nfo files for Jellyfin, Plex and Kodi")}
          hint={t("Each channel folder becomes a show, each recording an episode.")}
        >
            <Toggle checked={s.nfo_export} onChange={(nfo_export) => patch("settings", { nfo_export })} />
          </Row>
        </div>
      </Card>
      <Card title={t("Storage")}>
        <div className={rows}>
          <Row
            id="transcode_codec"
            label={t("Transcode recordings")}
            hint={`${
              !f.transcode_codec
                ? t("Recordings stay as they were recorded.")
                : encoders.length > 0
                  ? t(
                      "{when}, one at a time, with {encoders}. A recording is only replaced when the new file is as long and smaller. Activity shows the space saved.",
                      { when, encoders: picked || encoders.join(t(" or ")) },
                    )
                  : t("This server's ffmpeg has no encoder for it.")
            } ${t("A service's default rules and a channel's rules can set their own codec, encoder and arguments.")}`}
          >
            <Select
              className="w-full @xl:w-56"
              value={f.transcode_codec}
              onChange={(e) => patch("storage", { transcode_codec: e.target.value as StorageSettings["transcode_codec"], transcode_encoder: "" })}
            >
              {CODECS.map(([codec, label]) => (
                <option key={codec} value={codec}>
                  {t(label)}
                </option>
              ))}
            </Select>
          </Row>
          <Row
            id="transcode_auto"
            label={t("Transcode every recording")}
            hint={`${f.transcode_codec ? "" : `${t("With no codec picked above, this applies only where rules set one.")} `}${t(
              "Off: only with Transcode now in a recording's menu, and for channels whose rules turn it on.",
            )}`}
          >
            <Toggle checked={f.transcode_auto} onChange={(transcode_auto) => patch("storage", { transcode_auto })} />
          </Row>
          <Row id="transcode_when" label={t("When")}>
            <Select
              className="w-full @xl:w-56"
              value={f.transcode_when}
              onChange={(e) => patch("storage", { transcode_when: e.target.value as StorageSettings["transcode_when"] })}
            >
              <option value="night">{t("Between set hours")}</option>
              <option value="after">{t("Right after recording")}</option>
            </Select>
          </Row>
          {f.transcode_when === "night" && (
            <Row id="transcode_hours" label={t("Between")} hint={t("Local time. A window like 22 to 6 runs past midnight.")}>
              <div className="flex items-center gap-2 @xl:w-56">
                <input
                  className={field}
                  type="number"
                  min={0}
                  max={23}
                  aria-label={t("From")}
                  value={from}
                  onChange={(e) => hour(0, e.target.value)}
                />
                <span className="text-sm text-muted">{t("and")}</span>
                <input className={field} type="number" min={1} max={24} aria-label={t("To")} value={to} onChange={(e) => hour(1, e.target.value)} />
                <span className="shrink-0 text-sm text-muted">{t("o'clock")}</span>
              </div>
            </Row>
          )}
          {encoders.length > 0 && (
            <>
              <Row id="transcode_encoder" label={t("Encoder")} hint={t("Automatic tries the hardware encoders first.")}>
                <Select className="w-full @xl:w-56" value={picked} onChange={(e) => patch("storage", { transcode_encoder: e.target.value })}>
                  <option value="">{t("Automatic")}</option>
                  {encoders.map((e) => (
                    <option key={e}>{e}</option>
                  ))}
                </Select>
              </Row>
              <Row
                id="transcode_same"
                label={t("Also re-encode videos already in this codec")}
                hint={t("A stream's own HEVC or AV1 often gets much smaller. Off: those stay as they were recorded.")}
              >
                <Toggle checked={f.transcode_same} onChange={(transcode_same) => patch("storage", { transcode_same })} />
              </Row>
              {picked && (
                <Row
                  id="transcode_args"
                  wide
                  label={t("Quality arguments for ffmpeg")}
                  hint={t(
                    "Replace the encoder's defaults, e.g. a lower -crf for better quality or a slower -preset for smaller files. -fpsmax 30 brings faster sources down to 30 fps (-g counts frames, so its keyframes are then further apart in time). Only quality options, each with one value. Empty: the defaults.",
                  )}
                >
                  <input
                    className={`${field} font-mono`}
                    aria-label={t("Quality arguments for ffmpeg")}
                    placeholder={storage.encoder_args[picked]}
                    value={f.transcode_args}
                    onChange={(e) => patch("storage", { transcode_args: e.target.value })}
                  />
                </Row>
              )}
            </>
          )}
          <Row
            id="archive_path"
            wide
            group
            label={t("Archive folder (optional)")}
            hint={t("Moved each night, with their thumbnails, chat, subtitles and clips. They stay in the library and play as before.")}
          >
            <FolderField
              label={t("Archive folder (optional)")}
              placeholder={t("e.g. a NAS share mounted on the server")}
              value={f.archive_path}
              onChange={(archive_path) => patch("storage", { archive_path, archive_after_days: f.archive_after_days || 30 })}
            />
          </Row>
          {f.archive_path.trim() && (
            <Row id="archive_after_days" label={t("Move recordings after")}>
              <span className="flex items-center gap-2">
                <input
                  className={`${field} w-24`}
                  type="number"
                  min={1}
                  value={f.archive_after_days || ""}
                  onChange={(e) => patch("storage", { archive_after_days: Number(e.target.value) })}
                />
                <span className="text-sm text-muted">{t("days")}</span>
              </span>
            </Row>
          )}
          <Row
            id="previews_path"
            wide
            group
            label={t("Previews folder (optional)")}
            hint={t("Thumbnails and scrubbing previews go here, one folder per recording, for example on a fast disk. Empty: next to each video.")}
          >
            <FolderField
              label={t("Previews folder (optional)")}
              placeholder={t("Next to each video")}
              value={f.previews_path}
              onChange={(previews_path) => patch("storage", { previews_path })}
            />
          </Row>
          <Row
            id="previews_hq"
            label={t("Large previews")}
            hint={t(
              "Sharper thumbnails and scrubbing previews, for a TV. They take about three times the space. Switching this makes the previews of every recording again.",
            )}
          >
            <Toggle checked={f.previews_hq} onChange={(previews_hq) => patch("storage", { previews_hq })} />
          </Row>
          <Row
            id="chat_search"
            label={t("Search across all chats")}
            hint={
              !f.chat_search
                ? t("Ctrl K doesn't search the chats, and no index of them is kept. A recording's own chat search works either way.")
                : !index || !storage.chat_search
                  ? t("Ctrl K also finds what was written in chat, from an index of the saved chats in the config folder.")
                  : index.indexed < index.total
                    ? t("Ctrl K also finds what was written in chat. Still reading in the saved chats: {done} of {total}.", {
                        done: index.indexed.toLocaleString(lang),
                        total: index.total.toLocaleString(lang),
                      })
                    : t("Ctrl K also finds what was written in chat. Its index has {messages} messages and takes {size} in the config folder.", {
                        messages: index.messages.toLocaleString(lang),
                        size: size(index.bytes, lang),
                      })
            }
          >
            <Toggle checked={f.chat_search} onChange={(chat_search) => patch("storage", { chat_search })} />
          </Row>
          <SoundRepair gaps={storage.sound_gaps} />
        </div>
      </Card>
    </>
  );
}

// Recordings saved before a part's segments kept their timestamps: their sound runs ahead of the picture. Gone once
// none is left.
function SoundRepair({ gaps }: { gaps: StorageSettings["sound_gaps"] }) {
  const { act } = useActions();
  const { t, lang } = useT();
  if (gaps.recordings === 0) return null;
  const left = gaps.recordings - gaps.queued;
  return (
    <Row
      id="fix_sound"
      group
      label={t("Repair the sound of older recordings")}
      hint={
        left > 0
          ? t(
              "Recordings saved before version 0.1.9rc8 have a short gap every 6 seconds, so the sound runs ahead of the picture as they play, and after 0.1.9rc8's repair the chat does. This closes the gaps, one recording at a time, so picture, sound, chat and chapters fit again. The picture is copied as it is, the sound too where it can be. Affected: {n} ({size}).",
              { n: gaps.recordings, size: size(gaps.bytes, lang) },
            )
          : t("Queued or being repaired: {n}. Activity › Jobs shows how far the sound repair is.", { n: gaps.queued })
      }
    >
      <ActionButton className={button.secondary} disabled={left === 0} onClick={() => act(() => api("/storage/sound", "POST"))}>
        {t("Repair the sound")}
      </ActionButton>
    </Row>
  );
}
