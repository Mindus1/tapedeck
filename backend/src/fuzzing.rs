//! What the fuzz targets (fuzz/) feed with anything at all: the functions that read what others write, such as chat
//! lines, playlists, titles and the services' answers. None of them may panic.
use crate::{
    ai, capture, chat, kick, naming,
    services::{Platform, extension},
    sites, transcribe, twitch, youtube,
};
use serde_json::Value;
use std::path::Component;

/// A line of a chat or a log, a playlist, an address, a title.
pub fn text(input: &str) {
    ai::parse_json_reply(input);
    ai::parse_clock(input);
    capture::parse_playlist(input);
    capture::parse_streamlink_line(input);
    chat::parse_privmsg(input);
    let _ = extension::store::address(input);
    kick::parse_input(input);
    kick::parse_frame(input);
    let _ = sites::read_streamlink(input);
    let _ = sites::read_ytdlp(input, input, true);
    transcribe::parse_chunk_list(input);
    twitch::eventsub::parse(input);
    youtube::parse_input(input);
    youtube::segment_template(input);
    file_name(input);
}

/// Whoever streams chooses the title: the path it becomes stays below the download folder.
fn file_name(title: &str) {
    let fields = naming::Fields {
        platform: Platform::Twitch,
        channel: title,
        login: title,
        title,
        game: title,
        stream_id: title,
        quality: title,
        at: crate::local(0),
    };
    let path = naming::relative("{channel}/{game}", "{title}", &fields);
    assert!(path.components().all(|part| matches!(part, Component::Normal(name) if name.len() <= 255)), "{title:?} becomes {path:?}");
}

/// A service's answer.
pub fn json(input: &Value) {
    ai::parse_summary(input);
    ai::parse_transcription(input, 60.0);
    let _ = kick::parse_channel("kick:anna", input);
    extension::parse_message(input, "demo", 0);
    extension::store::check_catalog(input);
    kick::parse_followed(input);
    kick::parse_search(input);
    kick::parse_video(input);
    kick::parse_videos(input);
    transcribe::parse_whisper_json(input);
    youtube::parse_past(input);
    youtube::parse_past_streams(input, 0);
    youtube::parse_player(input);
    youtube::parse_resolved(input);
    youtube::parse_streams_tab(input);
    youtube::parse_viewers(input);
    youtube::chat::parse_chat(input, 0);
    youtube::chat::parse_chat_start(input);
    youtube::chat::parse_replay(input);
}
