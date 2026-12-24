//! What the user counts as a game: the `games` file next to the config.

use std::{fs, io, path::PathBuf};

use crate::{config, detect};

#[derive(Clone, PartialEq, Debug)]
pub struct Games {
    /// Any full-screen window counts as a game.
    pub fullscreen: bool,
    /// Program ids as `detect` names them: executables on Windows, app ids on Linux.
    pub list: Vec<String>,
}

impl Default for Games {
    fn default() -> Self {
        Self {
            fullscreen: true,
            list: Vec::new(),
        }
    }
}

/// Next to the config, so the overlay's directory watch covers it too.
pub fn path() -> PathBuf {
    config::path().with_file_name("games")
}

impl Games {
    pub fn load() -> Self {
        fs::read_to_string(path()).map_or_else(|_| Self::default(), |t| Self::parse(&t))
    }

    fn parse(text: &str) -> Self {
        let mut games = Self::default();
        for (key, value) in text.lines().filter_map(|l| l.split_once('=')) {
            match key.trim() {
                "fullscreen" => games.fullscreen = value.trim() == "true",
                "game" => games.add(value),
                _ => {}
            }
        }
        games
    }

    fn to_text(&self) -> String {
        let mut text = format!("fullscreen={}\n", self.fullscreen);
        for game in &self.list {
            text += &format!("game={game}\n");
        }
        text
    }

    pub fn save(&self) -> io::Result<()> {
        let path = path();
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, self.to_text())?;
        fs::rename(tmp, path)
    }

    /// Adds a program by id; on Windows a path will do too.
    pub fn add(&mut self, program: &str) {
        let name = detect::program_id(program);
        if !name.is_empty() && !self.list.contains(&name) {
            self.list.push(name);
            self.list.sort();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trip() {
        let mut games = Games {
            fullscreen: false,
            list: Vec::new(),
        };
        games.add("cs2.exe");
        games.add(" cs2.exe ");
        games.add(" ");
        games.add("a game.exe");
        assert_eq!(games.list, ["a game.exe", "cs2.exe"]);
        assert_eq!(Games::parse(&games.to_text()), games);
        assert_eq!(Games::parse(""), Games::default());
    }
}
