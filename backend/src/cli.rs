//! `tapedeck <command>`: running recordings from a shell on the server, as in the web UI
//! (`docker compose exec tapedeck tapedeck stop papaplatte`). It asks the server running with the same
//! `BIND` and `CONFIG_DIR`, signed in with a short admin session it adds to the database itself.

use crate::auth;
use reqwest::{Method, Url, header};
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::path::PathBuf;

pub const USAGE: &str = "Usage: tapedeck [command]

Without a command, the server. These ask the server running with the same BIND and CONFIG_DIR:
  list                       what is being recorded or saved, and the latest saved recordings, with ids
  stop <channel> [--remove]  stop a channel's recording; --remove also deletes its schedule
  delete <id>                move a saved recording to the trash
  skip-fetch <id>            stop fetching what a recording missed; it is saved with what it has
  stop-converting <id>       stop saving a recording; it fails and keeps its parts, to delete
  transcode <id>             transcode a saved recording now, outside the set hours too
";

pub async fn run(args: &[String]) -> Result<(), String> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["list"] => list().await,
        ["stop", channel] => request(Method::POST, &["channels", channel, "stop"], None).await.map(|_| println!("{channel}: stopped")),
        ["stop", channel, "--remove"] => request(Method::POST, &["channels", channel, "stop"], Some("remove=true"))
            .await
            .map(|_| println!("{channel}: stopped, schedule deleted")),
        ["delete", id] => {
            request(Method::DELETE, &["history", id], Some("delete_file=true")).await.map(|_| println!("{id}: moved to the trash"))
        }
        ["skip-fetch", id] => {
            request(Method::POST, &["history", id, "skip-fetch"], None).await.map(|_| println!("{id}: saved without what it missed"))
        }
        ["transcode", id] => {
            request(Method::POST, &["history", id, "transcode"], None).await.map(|_| println!("{id}: transcode queued, see the jobs"))
        }
        ["stop-converting", id] => {
            request(Method::POST, &["history", id, "stop-converting"], None).await.map(|_| println!("{id}: stopped, the parts are kept"))
        }
        ["help" | "-h" | "--help"] => {
            print!("{USAGE}");
            Ok(())
        }
        _ => Err(USAGE.to_string()),
    }
}

async fn list() -> Result<(), String> {
    let recording = json(&request(Method::GET, &["recordings"], None).await?)?;
    let saving = json(&request(Method::GET, &["history"], Some("status=processing")).await?)?;
    for r in &recording {
        let state = match (r["capturing"] == true, r["held"].as_str()) {
            (_, Some(why)) => why, // on but not recordable: "private", "away" …
            (true, None) => "recording",
            (false, None) if r["pause_word"].is_string() => "paused",
            (false, None) => "reconnecting",
        };
        println!("{}", row(&r["history_id"], &r["login"], &progress(&r["progress"]).unwrap_or(state.to_string()), &r["title"]));
    }
    for h in &saving {
        println!("{}", row(&h["id"], &h["login"], &progress(&h["progress"]).unwrap_or("saving".to_string()), &h["title"]));
    }
    if recording.is_empty() && saving.is_empty() {
        println!("Nothing is being recorded or saved.");
    }
    let latest = json(&request(Method::GET, &["history"], Some("limit=10")).await?)?;
    for h in latest.iter().filter(|h| h["status"] == "done" || h["status"] == "failed") {
        println!("{}", row(&h["id"], &h["login"], if h["status"] == "done" { "saved" } else { "failed" }, &h["title"]));
    }
    Ok(())
}

fn progress(p: &Value) -> Option<String> {
    let percent = p["percent"].as_u64()?;
    Some(match p["step"].as_str() {
        Some("fetching") => format!("fetching missed parts {percent}%"),
        Some("downloading") => format!("downloading the VOD {percent}%"),
        _ => format!("converting {percent}%"),
    })
}

fn row(id: &Value, login: &Value, state: &str, title: &Value) -> String {
    let (id, login, title) = (id.as_i64().unwrap_or_default(), login.as_str().unwrap_or_default(), title.as_str().unwrap_or_default());
    // a title is the streamer's: a control character in it could run the terminal's commands, a line break fake a row
    format!("{id:>6}  {login:<28}  {state:<26}  {title}").replace(char::is_control, " ")
}

fn json(body: &str) -> Result<Vec<Value>, String> {
    serde_json::from_str(body).map_err(|e| format!("unexpected answer: {e}"))
}

async fn request(method: Method, path: &[&str], query: Option<&str>) -> Result<String, String> {
    let env = |k: &str, default: &str| std::env::var(k).unwrap_or_else(|_| default.into());
    let bind = env("BIND", "127.0.0.1:8080");
    let (host, port) = bind.rsplit_once(':').ok_or("BIND has no port")?;
    // a server listening everywhere is reached on this machine
    let host = if matches!(host, "0.0.0.0" | "[::]" | "") { "127.0.0.1" } else { host };
    let mut url = Url::parse(&format!("http://{host}:{port}/api")).map_err(|e| format!("BIND: {e}"))?;
    url.path_segments_mut().map_err(|_| "BIND: not an address")?.extend(path);
    url.set_query(query);

    let path = PathBuf::from(env("CONFIG_DIR", ".")).join("tapedeck.db");
    let db = Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_WRITE)
        .map_err(|e| format!("cannot open {} ({e}); set CONFIG_DIR as for the server", path.display()))?;
    let token = auth::cli_session(&db).map_err(|e| format!("cannot sign in: {e}"))?;
    // the server is on this machine: a proxy from the environment would get the admin's session, and not find the server
    let http = reqwest::Client::builder().no_proxy().build().map_err(|e| e.to_string())?;
    let sent = http.request(method, url).header(header::COOKIE, format!("session={token}")).send().await;
    let _ = auth::end_session(&db, &token);
    let res = sent.map_err(|e| format!("Tapedeck doesn't answer at {bind}: {e}"))?;
    let status = res.status();
    let body = res.text().await.unwrap_or_default();
    if status.is_success() { Ok(body) } else { Err(if body.is_empty() { status.to_string() } else { body }) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_title_stays_text_on_its_line() {
        let line = row(&json!(7), &json!("vexa"), "saved", &json!("Live\u{1b}]52;c;eA==\u{7}\n8 fake row"));
        assert!(line.ends_with("  Live ]52;c;eA==  8 fake row"), "{line:?}");
    }
}
