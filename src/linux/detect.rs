//! Tells whether the focused window is a game, and lists programs to pick from. Asks niri:
//! Wayland itself does not show other programs' windows.

use std::{
    io::{BufRead, BufReader, Write},
    os::unix::net::UnixStream,
    thread,
    time::Duration,
};

use serde_json::Value;
use smithay_client_toolkit::reexports::calloop::channel::Sender;

use crate::{games::Games, zoom::niri};

pub fn available() -> bool {
    std::env::var_os("NIRI_SOCKET").is_some()
}

/// App ids are compared as they are.
pub fn program_id(app_id: &str) -> String {
    app_id.trim().to_string()
}

/// Whether the focused window is a game.
pub fn focused(games: &Games) -> bool {
    let window = ask("FocusedWindow");
    is_game(games, &window, || ask("FocusedOutput"))
}

fn is_game(games: &Games, window: &Value, output: impl FnOnce() -> Value) -> bool {
    let app_id = window["app_id"].as_str().unwrap_or_default();
    if app_id == OWN_ID {
        return false;
    }
    if games.list.iter().any(|g| g == app_id) {
        return true;
    }
    // niri does not say "full-screen", but nothing else is as large as the whole output.
    let size = &window["layout"]["window_size"];
    games.fullscreen && size.is_array() && {
        let logical = &output()["logical"];
        size[0] == logical["width"] && size[1] == logical["height"]
    }
}

const OWN_ID: &str = "crosshair";

/// niri's answer without its `{"Ok":{"<request>":...}}` wrapping; Null on any failure.
fn ask(request: &str) -> Value {
    niri(request)
        .ok()
        .and_then(|reply| serde_json::from_str::<Value>(&reply).ok())
        .map_or(Value::Null, |mut v| v["Ok"][request].take())
}

/// Programs with a window right now: (app id, window title), one per program.
pub fn running() -> Vec<(String, String)> {
    let mut found: Vec<(String, String)> = Vec::new();
    for window in ask("Windows").as_array().into_iter().flatten() {
        let text = |key: &str| window[key].as_str().unwrap_or_default().to_string();
        let id = text("app_id");
        if !id.is_empty() && id != OWN_ID && !found.iter().any(|(i, _)| *i == id) {
            found.push((id, text("title")));
        }
    }
    found.sort();
    found
}

/// Sends a message whenever the focused window or its size may have changed.
pub fn watch(tx: Sender<()>) {
    let Some(path) = std::env::var_os("NIRI_SOCKET") else {
        return;
    };
    thread::spawn(move || {
        loop {
            if let Ok(mut socket) = UnixStream::connect(&path)
                && socket.write_all(b"\"EventStream\"\n").is_ok()
            {
                for line in BufReader::new(socket).lines().map_while(Result::ok) {
                    // Window titles come later in the line, so they can't match.
                    let relevant = ["{\"Window", "{\"Workspace"];
                    if relevant.iter().any(|r| line.starts_with(r)) && tx.send(()).is_err() {
                        return;
                    }
                }
            }
            thread::sleep(Duration::from_secs(3));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn listed_or_fullscreen() {
        let window = |id: &str, w: u32| json!({"app_id": id, "layout": {"window_size": [w, 1050]}});
        let output = || json!({"logical": {"width": 1680, "height": 1050}});
        let mut games = Games::default();
        assert!(is_game(&games, &window("a", 1680), output));
        assert!(!is_game(&games, &window("a", 828), output));
        assert!(!is_game(&games, &window(OWN_ID, 1680), output));
        assert!(!is_game(&games, &Value::Null, output));
        assert!(!is_game(&games, &window("a", 1680), || Value::Null));
        games.fullscreen = false;
        games.add("steam_app_730");
        assert!(!is_game(&games, &window("a", 1680), output));
        assert!(is_game(&games, &window("steam_app_730", 828), output));
    }
}
