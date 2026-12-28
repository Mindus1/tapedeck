//! Cloud AI through any OpenAI-compatible API, OpenRouter by default: transcription
//! (`/audio/transcriptions`) and summaries (`/chat/completions`). The base URL and key are settings, so a
//! local server (a whisper server, Ollama) works the same way.

use crate::{
    St,
    jobs::{Job, JobError, add_cost},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

pub const OPENROUTER: &str = "https://openrouter.ai/api/v1";

/// The settings rows this module and transcription read; exported with the other settings.
pub const SETTING_KEYS: &[&str] =
    &["ai_engine", "whisper_model", "ai_base_url", "ai_api_key", "ai_transcribe_model", "ai_chat_model", "ai_budget_usd", "ai_auto"];

/// One stretch of speech, seconds from the start of the audio it came from.
#[derive(Debug, PartialEq)]
pub struct Speech {
    pub start: f64,
    pub end: f64,
    pub text: String,
}

/// Segments from a transcription reply. `verbose_json` has them with times; a model that only returns
/// text gets one segment for the whole chunk.
pub fn parse_transcription(reply: &Value, chunk_secs: f64) -> Vec<Speech> {
    if let Some(segments) = reply["segments"].as_array().filter(|s| !s.is_empty()) {
        return segments
            .iter()
            .filter_map(|seg| {
                let text = seg["text"].as_str()?.trim().to_string();
                Some(Speech { start: seg["start"].as_f64()?, end: seg["end"].as_f64()?, text }).filter(|s| !s.text.is_empty())
            })
            .collect();
    }
    let text = reply["text"].as_str().unwrap_or_default().trim();
    if text.is_empty() { Vec::new() } else { vec![Speech { start: 0.0, end: chunk_secs, text: text.to_string() }] }
}

/// What a request cost, as OpenRouter reports it (others report nothing: free as far as the budget goes).
fn cost(reply: &Value) -> f64 {
    reply["usage"]["cost"].as_f64().unwrap_or(0.0)
}

struct Api {
    base: String,
    key: String,
}

fn api(s: &St) -> Api {
    let base = s.setting("ai_base_url").filter(|b| !b.is_empty()).unwrap_or_else(|| OPENROUTER.into());
    Api { base: base.trim_end_matches('/').to_string(), key: s.setting("ai_api_key").unwrap_or_default() }
}

/// A job's error is there for viewers too, and the service's address, which reqwest puts into its own, is the admin's.
fn unanswered(e: reqwest::Error) -> JobError {
    warn!("The AI service didn't answer: {e:?}");
    JobError::Retry("The AI service didn't answer. The server's log says why.".into())
}

/// Sends a request and reads the JSON reply; rate limits, server errors and network trouble are worth a retry.
async fn send(req: reqwest::RequestBuilder) -> Result<Value, JobError> {
    let res = req.timeout(Duration::from_secs(300)).send().await.map_err(unanswered)?;
    let status = res.status();
    let body = res.text().await.map_err(unanswered)?;
    match status.as_u16() {
        200..=299 => serde_json::from_str(&body).map_err(|e| JobError::Fatal(format!("Unexpected reply: {e}"))),
        401 | 403 => Err(JobError::Fatal(format!("The AI service refused the API key ({status})"))),
        408 | 429 | 500.. => Err(JobError::Retry(format!("{status}: {}", body.chars().take(300).collect::<String>()))),
        _ => Err(JobError::Fatal(format!("{status}: {}", body.chars().take(300).collect::<String>()))),
    }
}

fn post(s: &St, path: &str) -> reqwest::RequestBuilder {
    let Api { base, key } = api(s);
    let req = s.http.post(format!("{base}/{path}"));
    if key.is_empty() { req } else { req.bearer_auth(key) }
}

/// Transcribes one audio chunk. Asks for segment times; a model that refuses `verbose_json` is asked
/// again for plain text.
pub async fn transcribe_chunk(s: &St, job: &Job, file: &Path, chunk_secs: f64, language: Option<&str>) -> Result<Vec<Speech>, JobError> {
    let model = s.setting("ai_transcribe_model").filter(|m| !m.is_empty()).unwrap_or_else(|| "openai/whisper-large-v3".into());
    let audio = std::fs::read(file)?;
    let form = |format: &str| -> Result<reqwest::multipart::Form, JobError> {
        let part = reqwest::multipart::Part::bytes(audio.clone()).file_name("chunk.mp3").mime_str("audio/mpeg")?;
        let mut form =
            reqwest::multipart::Form::new().part("file", part).text("model", model.clone()).text("response_format", format.to_string());
        if format == "verbose_json" {
            form = form.text("timestamp_granularities[]", "segment");
        }
        if let Some(language) = language {
            form = form.text("language", language.to_string());
        }
        Ok(form)
    };
    let reply = match send(post(s, "audio/transcriptions").multipart(form("verbose_json")?)).await {
        Err(JobError::Fatal(e)) if e.contains("response_format") || e.contains("verbose_json") => {
            send(post(s, "audio/transcriptions").multipart(form("json")?)).await?
        }
        other => other?,
    };
    add_cost(s, job, cost(&reply));
    Ok(parse_transcription(&reply, chunk_secs))
}

/// The model's answer to a chat prompt, parsed as JSON. Asks for a JSON reply; a model that doesn't
/// support that option is asked again without it.
async fn chat_json(s: &St, job: &Job, system: &str, user: &str) -> Result<Value, JobError> {
    let model = s.setting("ai_chat_model").filter(|m| !m.is_empty()).ok_or(JobError::Fatal("No chat model set".into()))?;
    let mut body = json!({
        "model": model,
        "messages": [{ "role": "system", "content": system }, { "role": "user", "content": user }],
        "response_format": { "type": "json_object" },
    });
    let reply = match send(post(s, "chat/completions").json(&body)).await {
        Err(JobError::Fatal(e)) if e.contains("response_format") => {
            body.as_object_mut().unwrap().remove("response_format");
            send(post(s, "chat/completions").json(&body)).await?
        }
        other => other?,
    };
    add_cost(s, job, cost(&reply));
    let content = reply["choices"][0]["message"]["content"].as_str().unwrap_or_default();
    parse_json_reply(content).ok_or_else(|| JobError::Retry("The model's reply wasn't the JSON asked for".into()))
}

/// A JSON object from a model's reply, which may wrap it in a Markdown code fence or text.
pub fn parse_json_reply(content: &str) -> Option<Value> {
    let start = content.find('{')?;
    let end = content.rfind('}')?;
    serde_json::from_str(content.get(start..=end)?).ok().filter(Value::is_object)
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Summary {
    pub summary: String,
    pub moments: Vec<Moment>,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Moment {
    /// Seconds into the video.
    pub at: i64,
    pub text: String,
}

/// "1:02:14", "2:05" or a number of seconds.
pub fn parse_clock(text: &str) -> Option<i64> {
    let parts: Vec<i64> = text.trim().split(':').map(|p| p.trim().parse().ok()).collect::<Option<_>>()?;
    parts.iter().try_fold(0i64, |acc, p| acc.checked_mul(60)?.checked_add(*p))
}

/// The summary from the model's JSON: moments with unreadable times are left out, the rest sorted.
pub fn parse_summary(reply: &Value) -> Option<Summary> {
    let summary = reply["summary"].as_str()?.trim().to_string();
    let mut moments: Vec<Moment> = reply["moments"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let at = m["at"].as_i64().or_else(|| m["at"].as_str().and_then(parse_clock))?;
            Some(Moment { at, text: m["text"].as_str()?.trim().to_string() })
        })
        .collect();
    moments.sort_by_key(|m| m.at);
    Some(Summary { summary, moments })
}

/// The transcript as `[h:mm:ss] text` lines, thinned out evenly to fit `max_chars` (a 6-hour stream is
/// more than most models take).
pub fn transcript_digest(segments: &[(i64, String)], max_chars: usize) -> String {
    let line = |(ms, text): &(i64, String)| {
        let s = ms / 1000;
        format!("[{}:{:02}:{:02}] {}\n", s / 3600, s % 3600 / 60, s % 60, text)
    };
    let total: usize = segments.iter().map(|seg| line(seg).len()).sum();
    let keep_every = total.div_ceil(max_chars.max(1)).max(1);
    let mut out = String::new();
    for l in segments.iter().step_by(keep_every).map(line) {
        if out.len() + l.len() > max_chars {
            break;
        }
        out += &l;
    }
    out
}

const SUMMARY_PROMPT: &str = "You summarize recorded live streams for the person who recorded them. \
Reply with JSON only, in this shape: {\"summary\": \"3 to 5 sentences on what happened\", \
\"moments\": [{\"at\": \"h:mm:ss\", \"text\": \"one line\"}]} with 5 to 8 notable moments in time order, \
their times taken from the transcript. Write in the language of the transcript.";

/// Summarizes a transcribed recording and stores it with the recording.
pub async fn summarize(s: &St, job: &Job) -> Result<(), JobError> {
    let (title, name, segments) = {
        let db = s.db.lock().unwrap();
        let (title, name): (String, String) =
            db.query_row("SELECT COALESCE(title, ''), COALESCE(display_name, login) FROM history WHERE id = ?1", [job.history_id], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })?;
        let segments: Vec<(i64, String)> = db
            .prepare("SELECT start_ms, text FROM transcript_segments WHERE history_id = ?1 ORDER BY start_ms")?
            .query_map([job.history_id], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        (title, name, segments)
    };
    if segments.is_empty() {
        return Err(JobError::Fatal("There is no transcript to summarize".into()));
    }
    let user = format!("Channel: {name}\nStream title: {title}\n\nTranscript:\n{}", transcript_digest(&segments, 300_000));
    let reply = chat_json(s, job, SUMMARY_PROMPT, &user).await?;
    let summary = parse_summary(&reply).ok_or(JobError::Retry("The summary had no text".into()))?;
    s.db.lock()
        .unwrap()
        .execute("UPDATE history SET summary = ?2 WHERE id = ?1", rusqlite::params![job.history_id, serde_json::to_string(&summary)?])?;
    s.changed("history");
    crate::library::write_nfo(s, job.history_id).await; // the summary becomes the episode's plot
    Ok(())
}

/// Model ids the configured service offers: transcription models, or the ones that chat. OpenRouter
/// filters by output; other services list everything.
pub async fn models(s: &St, transcription: bool) -> Result<Vec<String>, String> {
    let Api { base, key } = api(s);
    let mut req = s.http.get(format!("{base}/models")).timeout(Duration::from_secs(30));
    if transcription {
        req = req.query(&[("output_modalities", "transcription")]);
    }
    if !key.is_empty() {
        req = req.bearer_auth(key);
    }
    let reply: Value = req
        .send()
        .await
        .map_err(|e| e.to_string())?
        .error_for_status()
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|e| e.to_string())?;
    let mut ids: Vec<String> = reply["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect();
    ids.sort();
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_transcription_replies() {
        let verbose = json!({"text": "hi there", "segments": [{"start": 0.0, "end": 2.5, "text": " hi"}, {"start": 2.5, "end": 4.0, "text": " there "}]});
        assert_eq!(parse_transcription(&verbose, 600.0)[1], Speech { start: 2.5, end: 4.0, text: "there".into() });
        let plain = json!({"text": "only text", "usage": {"cost": 0.0021}});
        assert_eq!(parse_transcription(&plain, 600.0), [Speech { start: 0.0, end: 600.0, text: "only text".into() }]);
        assert_eq!(cost(&plain), 0.0021);
        assert!(parse_transcription(&json!({"text": "  "}), 600.0).is_empty());
    }

    #[test]
    fn reads_summaries_from_model_replies() {
        let content = "Sure!\n```json\n{\"summary\": \"Day 3: Messmer falls.\", \"moments\": [{\"at\": \"2:47:09\", \"text\": \"Messmer down\"}, {\"at\": \"0:58:21\", \"text\": \"First look\"}, {\"at\": \"soon\", \"text\": \"?\"}]}\n```";
        let summary = parse_summary(&parse_json_reply(content).unwrap()).unwrap();
        assert_eq!(summary.summary, "Day 3: Messmer falls.");
        let at: Vec<i64> = summary.moments.iter().map(|m| m.at).collect();
        assert_eq!(at, [3501, 10029]); // sorted, the unreadable time left out
        assert_eq!(parse_json_reply("no json here"), None);
    }

    #[test]
    fn thins_long_transcripts_evenly() {
        let segments: Vec<(i64, String)> = (0..100).map(|i| (i * 1000, "word".to_string())).collect();
        let all = transcript_digest(&segments, 1_000_000);
        assert_eq!(all.lines().count(), 100);
        assert!(all.starts_with("[0:00:00] word\n[0:00:01] word\n"));
        let thin = transcript_digest(&segments, 500);
        assert!(thin.len() <= 500 && thin.lines().count() >= 20);
    }

    #[test]
    fn reads_clock_times() {
        assert_eq!([parse_clock("1:02:14"), parse_clock(" 2:05"), parse_clock("75")], [Some(3734), Some(125), Some(75)]);
        // the model may write anything
        assert_eq!([parse_clock(""), parse_clock("2:x"), parse_clock("22222222222222222:2222:20000000000")], [None; 3]);
    }
}

/// The AI client against a stand-in for OpenRouter (an OpenAI-compatible API on a local port).
#[cfg(test)]
pub(crate) mod mock_tests {
    use super::{summarize, transcribe_chunk};
    use crate::jobs::JobError;
    use axum::{Json, Router, extract::Multipart, http::StatusCode, routing::post};
    use serde_json::{Value, json};
    use std::sync::{Arc, Mutex};

    /// Serves `/audio/transcriptions` and `/chat/completions`; `replies` are returned in order, each
    /// `(status, body)`. The `response_format` of each transcription request is recorded.
    pub(crate) async fn mock(replies: Vec<(u16, Value)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let replies = Arc::new(Mutex::new(replies.into_iter()));
        let formats: Arc<Mutex<Vec<String>>> = Default::default();
        let (r1, r2, f1) = (replies.clone(), replies, formats.clone());
        let next = |r: &Arc<Mutex<std::vec::IntoIter<(u16, Value)>>>| {
            let (status, body) = r.lock().unwrap().next().expect("an unexpected request");
            (StatusCode::from_u16(status).unwrap(), Json(body))
        };
        let app = Router::new()
            .route(
                "/audio/transcriptions",
                post(move |mut form: Multipart| async move {
                    while let Ok(Some(field)) = form.next_field().await {
                        if field.name() == Some("response_format") {
                            let format = field.text().await.unwrap();
                            f1.lock().unwrap().push(format);
                        }
                    }
                    next(&r1)
                }),
            )
            .route("/chat/completions", post(move |Json(_): Json<Value>| async move { next(&r2) }));
        (crate::test_serve(app).await, formats)
    }

    pub(crate) fn state(base: &str) -> crate::St {
        let s = crate::test_state();
        s.set_setting("ai_base_url", base).unwrap();
        s.set_setting("ai_api_key", "test-key").unwrap();
        s.set_setting("ai_chat_model", "test/chat").unwrap();
        crate::seed(
            &s,
            "INSERT INTO history(id, login, started_at, status, title) VALUES (7, 'chan', 0, 'done', 'Day 3');
                 INSERT INTO jobs(id, kind, history_id, created_at, updated_at) VALUES (1, 'transcribe', 7, 0, 0);",
        );
        s
    }

    fn audio() -> std::path::PathBuf {
        let file = crate::test_path("chunk.mp3");
        std::fs::write(&file, b"not really audio").unwrap();
        file
    }

    fn cost(s: &crate::St) -> f64 {
        s.db.lock().unwrap().query_row("SELECT cost_usd FROM jobs WHERE id = 1", [], |r| r.get(0)).unwrap()
    }

    #[tokio::test]
    async fn transcribes_with_segment_times_and_counts_cost() {
        let reply = json!({"text": "hi chat", "segments": [{"start": 1.0, "end": 2.0, "text": "hi chat"}], "usage": {"cost": 0.003}});
        let (url, formats) = mock(vec![(200, reply)]).await;
        let s = state(&url);
        let speech = transcribe_chunk(&s, &crate::job("transcribe", 7), &audio(), 600.0, Some("en")).await.unwrap();
        assert_eq!((speech.len(), speech[0].start, speech[0].text.as_str()), (1, 1.0, "hi chat"));
        assert_eq!(*formats.lock().unwrap(), ["verbose_json"]);
        assert_eq!(cost(&s), 0.003);
    }

    #[tokio::test]
    async fn falls_back_to_plain_text_when_the_model_has_no_timestamps() {
        let refused = json!({"error": {"message": "response_format 'verbose_json' is not supported by this model"}});
        let (url, formats) = mock(vec![(400, refused), (200, json!({"text": "only text"}))]).await;
        let s = state(&url);
        let speech = transcribe_chunk(&s, &crate::job("transcribe", 7), &audio(), 600.0, None).await.unwrap();
        assert_eq!((speech[0].start, speech[0].end), (0.0, 600.0)); // one segment for the whole chunk
        assert_eq!(*formats.lock().unwrap(), ["verbose_json", "json"]);
    }

    #[tokio::test]
    async fn retries_rate_limits_and_gives_up_on_bad_keys() {
        let (url, _) = mock(vec![(429, json!({"error": "slow down"})), (401, json!({"error": "bad key"}))]).await;
        let s = state(&url);
        assert!(matches!(transcribe_chunk(&s, &crate::job("transcribe", 7), &audio(), 600.0, None).await, Err(JobError::Retry(_))));
        assert!(matches!(transcribe_chunk(&s, &crate::job("transcribe", 7), &audio(), 600.0, None).await, Err(JobError::Fatal(_))));
    }

    #[tokio::test]
    async fn an_error_viewers_read_keeps_the_services_address_out() {
        let (base, _) = crate::hangs_up().await;
        let failed = transcribe_chunk(&state(&base), &crate::job("transcribe", 7), &audio(), 600.0, None).await;
        assert!(matches!(failed, Err(JobError::Retry(e)) if e == "The AI service didn't answer. The server's log says why."));
    }

    #[tokio::test]
    async fn stores_summaries() {
        let content = "```json\n{\"summary\": \"Messmer falls.\", \"moments\": [{\"at\": \"0:00:01\", \"text\": \"hello\"}]}\n```";
        let reply = json!({"choices": [{"message": {"content": content}}], "usage": {"cost": 0.01}});
        let (url, _) = mock(vec![(200, reply)]).await;
        let s = state(&url);
        crate::seed(&s, "INSERT INTO transcript_segments(history_id, start_ms, end_ms, text) VALUES (7, 1000, 2000, 'hello')");
        summarize(&s, &crate::job("transcribe", 7)).await.unwrap();
        let stored: String = s.db.lock().unwrap().query_row("SELECT summary FROM history WHERE id = 7", [], |r| r.get(0)).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&stored).unwrap(),
            json!({"summary": "Messmer falls.", "moments": [{"at": 1, "text": "hello"}]})
        );
        assert_eq!(cost(&s), 0.01);
    }
}
