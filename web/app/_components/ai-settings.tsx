import { useEffect, useState } from "react";
import { type AiSettings, api } from "../_lib/api";
import { usd } from "../_lib/format";
import { rich, useT } from "../_lib/i18n";
import { useSettingsDraft } from "./settings-draft";
import { Card, ExternalLink, field, flash, Notice, radioKeys, Row, rows, SecretField, Select, Toggle } from "./ui";

const SERVICES = [
  { name: "OpenRouter", url: "https://openrouter.ai/api/v1", model: "openai/whisper-large-v3" },
  { name: "OpenAI", url: "https://api.openai.com/v1", model: "whisper-1" },
  { name: "Groq", url: "https://api.groq.com/openai/v1", model: "whisper-large-v3" },
];

// English source strings; show them with t()
const ENGINES: [AiSettings["engine"], string, string][] = [
  ["off", "Off", "Recordings aren't transcribed."],
  ["local", "On this server", "whisper.cpp on this server's CPU: free and private, but slow on long streams."],
  ["cloud", "Cloud service", "Fast and cheap with a hosted Whisper model. The audio goes to the service below."],
];

// Transcription (local whisper.cpp or an OpenAI-compatible cloud API, OpenRouter by default) and summaries.
export function AiSection({ ai }: { ai: AiSettings }) {
  const { value, patch } = useSettingsDraft();
  const { t, lang } = useT();
  const f = value("ai");
  const update = (p: Partial<typeof f>) => patch("ai", p);
  const [models, setModels] = useState<{ transcription: string[]; chat: string[] }>({ transcription: [], chat: [] });
  const service = SERVICES.find((s) => s.url === f.base_url)?.name ?? "Custom";
  const usesService = f.engine === "cloud" || f.chat_model.trim() !== "";

  // the pickers suggest what the saved service offers; typing any model id works too
  useEffect(() => {
    const list = (transcription: boolean) => api<string[]>(`/ai/models?transcription=${transcription}`).catch(() => []);
    Promise.all([list(true), list(false)]).then(([transcription, chat]) => setModels({ transcription, chat }));
  }, [ai.base_url, ai.api_key_set]);

  return (
    <>
      <Card title={t("Transcription")}>
        <div className={rows}>
          <div id="engine" role="radiogroup" aria-label={t("Transcription")} onKeyDown={radioKeys} className={`grid gap-2 pb-4 last:pb-0 @xl:grid-cols-3 ${flash}`}>
            {ENGINES.map(([engine, label, text]) => (
              <button
                key={engine}
                type="button"
                role="radio"
                aria-checked={f.engine === engine}
                tabIndex={f.engine === engine ? 0 : -1}
                onClick={() => update({ engine })}
                className={`flex flex-col justify-start rounded-xl border p-3 text-left transition-colors ${
                  f.engine === engine ? "border-accent bg-accent-soft" : "border-border hover:border-border-strong"
                }`}
              >
                <span className="block text-sm font-medium">{t(label)}</span>
                <span className="mt-1 block text-xs text-muted">{t(text)}</span>
              </button>
            ))}
          </div>
          {f.engine === "local" && !ai.whisper_available && (
            <div className="py-4">
              <Notice
                warn
                text={t(
                  "whisper-cli isn't installed on this server yet. To build it, run the installer again (./install.sh, or tapedeck update in the Proxmox container). The Docker image already has it.",
                )}
              />
            </div>
          )}
          {f.engine === "local" && (
            <Row
              id="whisper_model"
              label={t("Whisper model")}
              hint={t("Downloaded on first use, from 75 MB (tiny) to 1.6 GB (large-v3-turbo). Bigger models are more accurate and slower.")}
            >
              <Select className="w-full @xl:w-56" value={f.whisper_model} onChange={(e) => update({ whisper_model: e.target.value })}>
                {ai.whisper_models.map((m) => (
                  <option key={m}>{m}</option>
                ))}
              </Select>
            </Row>
          )}
          {f.engine !== "off" && (
            <Row id="ai_auto" label={t("Transcribe every new recording")} hint={t("Otherwise from a recording's page.")}>
              <Toggle checked={f.auto} onChange={(auto) => update({ auto })} />
            </Row>
          )}
        </div>
      </Card>

      <Card title={t("AI service")}>
        <p className="-mt-2 mb-4 text-sm text-muted">
          {t("Any OpenAI-compatible API. It transcribes when “Cloud service” is chosen, and writes summaries when a summary model is set.")}
        </p>
        <div className={rows}>
          <Row id="ai_service" label={t("Service")}>
            <Select
              className="w-full @xl:w-56"
              value={service}
              onChange={(e) => {
                const preset = SERVICES.find((s) => s.name === e.target.value);
                update(preset ? { base_url: preset.url, transcribe_model: preset.model } : { base_url: "" });
              }}
            >
              {SERVICES.map((s) => (
                <option key={s.name}>{s.name}</option>
              ))}
              <option value="Custom">{t("Custom")}</option>
            </Select>
          </Row>
          <Row id="ai_base_url" wide label={t("API address")}>
            <input
              className={`${field} font-mono`}
              placeholder="http://whisper.local:8000/v1"
              value={f.base_url}
              onChange={(e) => update({ base_url: e.target.value })}
            />
          </Row>
          <Row id="ai_api_key" wide group label={t("API key")}>
            <SecretField
              label={t("API key")}
              saved={ai.api_key_set}
              value={f.api_key}
              onChange={(api_key) => update({ api_key, clear_api_key: false })}
              removed={f.clear_api_key}
              onRemove={(clear_api_key) => update({ api_key: "", clear_api_key })}
              placeholder={service === "OpenRouter" ? "sk-or-…" : ""}
            />
          </Row>
          {f.engine === "cloud" && (
            <Row id="ai_transcribe_model" wide label={t("Transcription model")}>
              <input
                className={`${field} font-mono`}
                list="transcription-models"
                value={f.transcribe_model}
                onChange={(e) => update({ transcribe_model: e.target.value })}
              />
              <datalist id="transcription-models">
                {models.transcription.map((m) => (
                  <option key={m} value={m} />
                ))}
              </datalist>
            </Row>
          )}
          <Row id="ai_chat_model" wide label={t("Summary model (optional)")}>
            <input
              className={`${field} font-mono`}
              list="chat-models"
              placeholder="google/gemini-2.5-flash"
              value={f.chat_model}
              onChange={(e) => update({ chat_model: e.target.value })}
            />
            <datalist id="chat-models">
              {models.chat.map((m) => (
                <option key={m} value={m} />
              ))}
            </datalist>
          </Row>
          <Row
            id="ai_budget"
            label={t("Monthly budget in USD (optional)")}
            hint={
              ai.budget_usd
                ? t("This month: {spent} of {budget}", { spent: usd(ai.spent_this_month, lang), budget: usd(ai.budget_usd, lang) })
                : t("This month: {spent}", { spent: usd(ai.spent_this_month, lang) })
            }
          >
            <input
              className={`${field} @xl:w-56`}
              type="number"
              min={0}
              step="0.01"
              placeholder={t("No limit")}
              value={f.budget}
              onChange={(e) => update({ budget: e.target.value })}
            />
          </Row>
        </div>
        {usesService && (
          <p className="mt-4 text-xs text-muted">
            {rich(
              t(
                "Audio and transcripts are sent to this service. With OpenRouter, its {privacy} decide which providers may store them. Only OpenRouter reports costs, so the budget only counts there.",
              ),
              {
                privacy: <ExternalLink href="https://openrouter.ai/settings/privacy">{t("privacy settings")}</ExternalLink>,
              },
            )}
          </p>
        )}
      </Card>
    </>
  );
}
