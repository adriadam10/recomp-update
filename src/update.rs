//! For a program in Rust: the look for a newer version, and what the player did about it.

use crate::{Installed, Release, Result, Source, fetch, newer};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Nothing newer, or it is not known.
    None,
    Available,
    /// How much is done, from 0 to 1.
    Downloading(f32),
    Ready,
    Failed(String),
}

struct Inner {
    state: State,
    release: Option<Release>,
    writable: bool,
}

/// Its work is done in threads of its own.
#[derive(Clone)]
pub struct Update {
    installed: Installed,
    inner: Arc<Mutex<Inner>>,
}

impl Update {
    /// Removes what the last update left, and starts looking for a version newer than `version`.
    pub fn look(source: Source, installed: Installed, version: &str) -> Update {
        let inner = Inner {
            state: State::None,
            release: None,
            writable: false,
        };
        let update = Update {
            installed,
            inner: Arc::new(Mutex::new(inner)),
        };
        let (own, version) = (update.clone(), version.to_string());
        std::thread::spawn(move || {
            own.installed.clean();
            // Without a network there is no news, and that is none for the player.
            let release = match source.latest() {
                Ok(release) if newer(&release.tag, &version) => release,
                Ok(_) => return,
                Err(e) => return eprintln!("[update] {e}"),
            };
            eprintln!("[update] {} is out", release.tag);
            let writable = own.installed.writable();
            let mut inner = own.inner.lock().unwrap();
            (inner.state, inner.release, inner.writable) = (State::Available, Some(release), writable);
        });
        update
    }

    pub fn state(&self) -> State {
        self.inner.lock().unwrap().state.clone()
    }

    /// The newer version (`1.2.0`), and whether it can be put in place from here.
    pub fn version(&self) -> Option<(String, bool)> {
        let inner = self.inner.lock().unwrap();
        inner
            .release
            .as_ref()
            .map(|release| (release.tag.trim_start_matches('v').to_string(), inner.writable))
    }

    /// The player wants it: downloads it.
    pub fn download(&self) {
        let release = {
            let mut inner = self.inner.lock().unwrap();
            let can = inner.writable && matches!(inner.state, State::Available | State::Failed(_));
            let Some(release) = inner.release.clone().filter(|_| can) else {
                return;
            };
            inner.state = State::Downloading(0.0);
            release
        };
        let own = self.clone();
        std::thread::spawn(move || {
            let progress = |have: u64, total: u64| own.set(State::Downloading(have as f32 / total.max(1) as f32));
            own.set(match fetch(&release, &own.installed, &progress) {
                Ok(_) => State::Ready,
                Err(e) => State::Failed(e.to_string()),
            });
        });
    }

    /// The program to start once the new version is in place. Asked before: on Windows, this one is moved.
    pub fn program(&self) -> Result<PathBuf> {
        match &self.installed {
            Installed::AppImage { file, .. } => Ok(file.clone()),
            Installed::Folder(_) => Ok(std::env::current_exe()?),
        }
    }

    /// Puts the new version in place. The program then starts it and ends. (The player's saves are the program's to copy before.)
    pub fn install(&self, keep: Option<&str>) -> Result<()> {
        if self.state() != State::Ready {
            return Err("there is no update to put in place".into());
        }
        self.installed.install(keep)
    }

    pub fn failed(&self, why: String) {
        self.set(State::Failed(why));
    }

    fn set(&self, state: State) {
        self.inner.lock().unwrap().state = state;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_news_there_is_nothing_to_do() {
        let folder = std::env::temp_dir().join(format!("recomp-update-none-{}", std::process::id()));
        std::fs::create_dir_all(folder.join(".game-update")).unwrap();
        let file = folder.join("Game.AppImage");
        std::fs::write(&file, "old").unwrap();
        let source = Source {
            repo: "a/b".into(),
            package: ".AppImage".into(),
            cache: Some(folder.join("cache")),
        };
        // (Until when GitHub wants no questions: this test asks it none.)
        std::fs::create_dir_all(folder.join("cache")).unwrap();
        let soon = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs()
            + 600;
        for name in ["github-retry", "github-retry-auth"] {
            std::fs::write(folder.join("cache").join(name), soon.to_string()).unwrap();
        }
        let update = Update::look(source, Installed::at(&file, "game"), "1.0.0");
        for _ in 0..200 {
            if !folder.join(".game-update").exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!folder.join(".game-update").exists(), "what the last one left is gone");
        update.download();
        assert_eq!((update.state(), update.version()), (State::None, None));
        assert!(update.install(None).is_err());
        assert_eq!(update.program().unwrap(), file);
        std::fs::remove_dir_all(folder).unwrap();
    }
}
