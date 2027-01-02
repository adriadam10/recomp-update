//! The files of the program, and how the new ones take their place.
//!
//! An AppImage: the new one is renamed over it (the running one keeps its own file). A folder: each entry at the top of the new
//! package for the one there, renamed and not removed, which Windows allows for a program that is running. If one fails, all
//! go back. What the package does not bring (the player's data) is never touched.

use crate::Result;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The version that was replaced, to go back to it: a folder in the program's.
const PREVIOUS: &str = "update-previous";
/// In it, which version it is.
const VERSION: &str = "version";

/// What an update replaces.
#[derive(Clone, Debug, PartialEq)]
pub enum Installed {
    /// `name`: the program's, for a hidden folder beside the file, which may be among other things.
    AppImage {
        file: PathBuf,
        name: String,
    },
    Folder(PathBuf),
}

impl Installed {
    /// What there is at `path`: an AppImage's file, or a package's folder.
    pub fn at(path: &Path, name: &str) -> Installed {
        if path.is_dir() {
            Installed::Folder(path.into())
        } else {
            Installed::AppImage {
                file: path.into(),
                name: name.into(),
            }
        }
    }

    /// The running AppImage, if that is what the program whose package's folder is `folder` is running from.
    pub fn running_appimage(folder: &Path, name: &str) -> Option<Installed> {
        // (Another AppImage's variables may have been inherited.)
        let own = std::env::var_os("APPDIR").is_some_and(|dir| Path::new(&dir).canonicalize().ok() == folder.canonicalize().ok());
        let file = std::env::var_os("APPIMAGE").filter(|_| own)?;
        Some(Installed::AppImage {
            file: file.into(),
            name: name.into(),
        })
    }

    fn folder(&self) -> &Path {
        match self {
            Installed::AppImage { file, .. } => file.parent().unwrap_or(Path::new(".")),
            Installed::Folder(folder) => folder,
        }
    }

    /// Where an update waits: on the same disk as what it replaces, so that a rename is enough.
    pub fn place(&self) -> PathBuf {
        match self {
            Installed::AppImage { name, .. } => self.folder().join(format!(".{name}-update")),
            Installed::Folder(folder) => folder.join("update"),
        }
    }

    /// Where the new files are once [`crate::fetch`] ends.
    pub fn new_files(&self) -> PathBuf {
        match self {
            Installed::AppImage { .. } => self.place().join("new.AppImage"),
            Installed::Folder(_) => self.place().join("new"),
        }
    }

    /// Whether an update can be put in place from here.
    pub fn writable(&self) -> bool {
        let place = self.place();
        let there = place.exists();
        let probe = place.join("probe");
        let can = std::fs::create_dir_all(&place)
            .and_then(|()| std::fs::write(&probe, ""))
            .and_then(|()| std::fs::remove_file(&probe));
        if !there {
            let _ = std::fs::remove_dir(&place);
        }
        can.is_ok()
    }

    /// Removes what an update left. (On Windows, not what is still running: the next time.)
    pub fn clean(&self) {
        let _ = std::fs::remove_dir_all(self.place());
    }

    /// Puts the files that [`crate::fetch`] left ready in place. With `keep`, the version there is now, that one is kept to
    /// [`Installed::undo`].
    pub fn install(&self, keep: Option<&str>) -> Result<()> {
        let new = self.new_files();
        match self {
            Installed::AppImage { file, .. } => {
                let Some(version) = keep else {
                    return Ok(std::fs::rename(new, file)?);
                };
                let (previous, its_version) = kept_appimage(file);
                std::fs::rename(file, &previous)?;
                if let Err(e) = std::fs::rename(new, file) {
                    std::fs::rename(&previous, file)?;
                    return Err(e.into());
                }
                note(std::fs::write(its_version, version));
            }
            Installed::Folder(folder) => {
                let old = self.place().join("old");
                swap(&new, folder, &old)?;
                if let Some(version) = keep {
                    note(self.keep_folder(&old, version));
                }
            }
        }
        Ok(())
    }

    /// The version kept by the last update, if there is one.
    pub fn previous(&self) -> Option<String> {
        let (files, version) = match self {
            Installed::AppImage { file, .. } => kept_appimage(file),
            Installed::Folder(folder) => (folder.join(PREVIOUS), folder.join(PREVIOUS).join(VERSION)),
        };
        let version = std::fs::read_to_string(version).ok()?.lines().next()?.trim().to_string();
        (files.exists() && !version.is_empty()).then_some(version)
    }

    /// Puts the version kept back in place, and keeps this one, `version`, so that this can be undone too.
    pub fn undo(&self, version: &str) -> Result<()> {
        self.previous().ok_or("no version is kept")?;
        match self {
            Installed::AppImage { file, .. } => {
                let (previous, its_version) = kept_appimage(file);
                let next = file.with_added_extension("next");
                if next.exists() {
                    return Err(format!("{} is in the way", next.display()).into());
                }
                std::fs::rename(file, &next)?;
                if let Err(e) = std::fs::rename(&previous, file) {
                    std::fs::rename(&next, file)?;
                    return Err(e.into());
                }
                if let Err(e) = std::fs::rename(&next, &previous) {
                    // The kept one goes back first, so that this one is not written over it.
                    std::fs::rename(file, &previous)?;
                    std::fs::rename(&next, file)?;
                    return Err(e.into());
                }
                note(std::fs::write(its_version, version));
            }
            Installed::Folder(folder) => {
                let old = self.place().join("old");
                swap(&folder.join(PREVIOUS), folder, &old)?;
                note(self.keep_folder(&old, version));
            }
        }
        Ok(())
    }

    /// `old`'s entries become the version kept. One by one: a program that is running can be moved on Windows, its folder
    /// cannot. The one kept until now goes where [`Installed::clean`] removes it, at the next start and with nobody waiting:
    /// its thousands of files took seconds here.
    fn keep_folder(&self, old: &Path, version: &str) -> std::io::Result<()> {
        let (previous, gone) = (self.folder().join(PREVIOUS), self.place().join("gone"));
        if previous.exists() {
            if gone.exists() {
                std::fs::remove_dir_all(&gone)?;
            }
            std::fs::rename(&previous, &gone).or_else(|_| std::fs::remove_dir_all(&previous))?;
        }
        std::fs::create_dir_all(&previous)?;
        for name in names(old)? {
            std::fs::rename(old.join(&name), previous.join(&name))?;
        }
        std::fs::write(previous.join(VERSION), version)
    }
}

/// The files are in place by now: that the old ones are not kept as they should is told, and stops nothing.
fn note(done: std::io::Result<()>) {
    if let Err(e) = done {
        eprintln!("[update] the version before is not kept: {e}");
    }
}

fn kept_appimage(file: &Path) -> (PathBuf, PathBuf) {
    let previous = file.with_added_extension("previous");
    let version = previous.with_added_extension("version");
    (previous, version)
}

fn names(folder: &Path) -> std::io::Result<Vec<OsString>> {
    let names = std::fs::read_dir(folder)?
        .map(|entry| Ok(entry?.file_name()))
        .collect::<std::io::Result<Vec<_>>>()?;
    Ok(names
        .into_iter()
        .filter(|name| name != VERSION || !folder.ends_with(PREVIOUS))
        .collect())
}

/// Puts each entry of `new` in `folder`; those in its place go to `old`. If one cannot, all is left as it was.
fn swap(new: &Path, folder: &Path, old: &Path) -> Result<()> {
    if old.exists() {
        std::fs::remove_dir_all(old)?;
    }
    std::fs::create_dir_all(old)?;
    let names = names(new)?;
    if names.is_empty() {
        return Err("the new package is empty".into());
    }
    // What was moved, from where to where.
    let mut moved: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut rename = |from: PathBuf, to: PathBuf| std::fs::rename(&from, &to).map(|()| moved.push((from, to)));
    let done = names.iter().try_for_each(|name| {
        let place = folder.join(name);
        if place.symlink_metadata().is_ok() {
            rename(place.clone(), old.join(name))?;
        }
        rename(new.join(name), place)
    });
    if let Err(e) = done {
        for (from, to) in moved.iter().rev() {
            let _ = std::fs::rename(to, from);
        }
        return Err(e.into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let folder = std::env::temp_dir().join(format!("recomp-update-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    fn write(file: PathBuf, text: &str) {
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    fn read(file: PathBuf) -> String {
        std::fs::read_to_string(file).unwrap()
    }

    #[test]
    fn a_folder_is_updated_and_undone_and_the_data_stays() {
        let root = folder("folder");
        let installed = Installed::at(&root, "game");
        write(root.join("game.exe"), "1");
        write(root.join("setup/tool"), "1");
        write(root.join("data/save"), "mine");
        write(installed.new_files().join("game.exe"), "2");
        write(installed.new_files().join("setup/tool"), "2");
        write(installed.new_files().join("more.dll"), "2");
        assert_eq!(installed.previous(), None);
        installed.install(Some("1.0.0")).unwrap();
        let now = || {
            [
                read(root.join("game.exe")),
                read(root.join("setup/tool")),
                read(root.join("data/save")),
            ]
        };
        assert_eq!(
            (now(), installed.previous()),
            (["2".into(), "2".into(), "mine".into()], Some("1.0.0".into()))
        );

        installed.undo("2.0.0").unwrap();
        assert_eq!(
            (now(), installed.previous()),
            (["1".into(), "1".into(), "mine".into()], Some("2.0.0".into()))
        );
        installed.undo("1.0.0").unwrap();
        assert_eq!(
            (now(), installed.previous()),
            (["2".into(), "2".into(), "mine".into()], Some("1.0.0".into()))
        );
        assert_eq!(read(root.join("more.dll")), "2");
        installed.clean();
        assert!(!installed.place().exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_version_kept_before_is_removed_by_the_next_start_and_not_by_the_update() {
        let root = folder("gone");
        let installed = Installed::at(&root, "game");
        write(root.join("setup/tool"), "1");
        for (version, before) in [("2", "1"), ("3", "2"), ("4", "3")] {
            write(installed.new_files().join("setup/tool"), version);
            installed.install(Some(before)).unwrap();
            assert_eq!(read(root.join("setup/tool")), version);
            assert_eq!(read(root.join(PREVIOUS).join("setup/tool")), before);
            assert_eq!(installed.previous(), Some(before.into()));
        }
        // (No start cleaned between them: one is left all the same, and the last.)
        assert_eq!(read(installed.place().join("gone/setup/tool")), "2");
        installed.clean();
        assert!(!installed.place().exists());
        assert_eq!(read(root.join(PREVIOUS).join("setup/tool")), "3");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_appimage_is_updated_and_undone() {
        let root = folder("appimage");
        let file = root.join("Game.AppImage");
        write(file.clone(), "1");
        let installed = Installed::at(&file, "game");
        assert!(installed.writable() && !installed.place().exists());
        assert!(installed.undo("1").is_err());
        write(installed.new_files(), "2");
        installed.install(Some("1.0.0")).unwrap();
        assert_eq!((read(file.clone()), installed.previous()), ("2".into(), Some("1.0.0".into())));
        installed.undo("2.0.0").unwrap();
        assert_eq!((read(file.clone()), installed.previous()), ("1".into(), Some("2.0.0".into())));
        // A file of an undo that was cut is not written over.
        write(root.join("Game.AppImage.next"), "earlier");
        assert!(installed.undo("1.0.0").is_err());
        assert_eq!(
            (read(file.clone()), read(root.join("Game.AppImage.next"))),
            ("1".into(), "earlier".into())
        );
        // Nothing to put in place: all as it was.
        assert!(installed.install(Some("1.0.0")).is_err());
        assert_eq!(read(file), "1");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn if_one_file_cannot_be_replaced_all_stay() {
        let root = folder("back");
        let new = root.join("update/new");
        for name in ["a.dll", "b.dll", "game.exe"] {
            write(root.join(name), "old");
            write(new.join(name), "new");
        }
        // `old` inside one of the entries that has to move there: that one cannot.
        let old = root.join("c/old");
        write(new.join("c/file"), "new");
        assert!(swap(&new, &root, &old).is_err());
        for name in ["a.dll", "b.dll", "game.exe"] {
            assert_eq!((read(root.join(name)), read(new.join(name))), ("old".into(), "new".into()));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
