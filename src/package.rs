//! A release's package, downloaded and unpacked beside what it will replace.

use crate::{Installed, Release, Result, chunks, net, parts};
use std::fs::File;
use std::path::{Path, PathBuf};

/// Downloads a release, or only what changed of it, and leaves it ready to [`Installed::install`]. Returns where: the AppImage,
/// or the package's folder. `progress` is told the bytes there are and how many there will be.
pub fn fetch(release: &Release, installed: &Installed, progress: &dyn Fn(u64, u64)) -> Result<PathBuf> {
    let place = installed.place();
    std::fs::create_dir_all(&place)?;
    let (package, new) = (place.join("package"), installed.new_files());
    // (A whole package that was being downloaded is gone on with.)
    if release.files.is_some() && !package.with_added_extension("part").exists() {
        let out = place.join("unpacked");
        remove(&out)?;
        remove(&new)?;
        let done = match installed {
            Installed::Folder(folder) => parts::fetch(release, folder, &place, &out, progress),
            Installed::AppImage { file, .. } => chunks::fetch(release, file, &place, &out, progress).and_then(|()| make_executable(&out)),
        };
        match done {
            Ok(()) => {
                std::fs::rename(&out, &new)?;
                return Ok(new);
            }
            Err(e) => eprintln!("[update] the whole package is downloaded: {e}"),
        }
        let _ = remove(&out);
        let _ = remove(&place.join("pieces"));
    }
    net::download(&release.url, &release.sha256, &package, &|have| progress(have, release.bytes))?;
    match installed {
        Installed::AppImage { .. } => {
            make_executable(&package)?;
            std::fs::rename(&package, &new)?;
        }
        Installed::Folder { .. } => {
            let out = place.join("unpacked");
            remove(&out)?;
            remove(&new)?;
            unpack(&package, &out)?;
            // Every package has one folder at the top.
            let mut tops = std::fs::read_dir(&out)?.collect::<std::io::Result<Vec<_>>>()?;
            let top = tops
                .pop()
                .filter(|top| tops.is_empty() && top.path().is_dir())
                .ok_or("the package is not one folder")?;
            std::fs::rename(top.path(), &new)?;
            std::fs::remove_dir_all(&out)?;
            std::fs::remove_file(&package)?;
        }
    }
    Ok(new)
}

/// The list of a package, for its release to publish as `NAME.files`.
pub fn list(package: &Path) -> Result<String> {
    match package.extension().and_then(|end| end.to_str()) {
        Some("zip") => parts::list(package),
        Some("AppImage") => chunks::list(package),
        _ => Err("only a .zip or an .AppImage has a list".into()),
    }
}

/// What an earlier try may have left.
fn remove(what: &Path) -> std::io::Result<()> {
    if what.is_dir() {
        std::fs::remove_dir_all(what)
    } else if what.exists() {
        std::fs::remove_file(what)
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn make_executable(file: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    Ok(std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755))?)
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<()> {
    Ok(())
}

/// Takes a `.zip` or a `.tar.xz` out into `folder`. Nothing in it can land outside.
fn unpack(package: &Path, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    let mut start = [0; 6];
    std::io::Read::read_exact(&mut File::open(package)?, &mut start)?;
    let file = std::io::BufReader::new(File::open(package)?);
    if start == *b"\xFD7zXZ\0" {
        let mut archive = tar::Archive::new(lzma_rust2::XzReader::new(file, true));
        return Ok(archive.unpack(folder)?);
    }
    let mut archive = zip::ZipArchive::new(file)?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        let path = folder.join(entry.enclosed_name().ok_or("the package has a file outside its folder")?);
        if entry.is_dir() {
            std::fs::create_dir_all(&path)?;
            continue;
        }
        std::fs::create_dir_all(path.parent().ok_or("a file with no folder")?)?;
        std::io::copy(&mut entry, &mut File::create(&path)?)?;
    }
    Ok(())
}
