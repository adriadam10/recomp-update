//! Only what changed of a package (of an AppImage, `chunks.rs`): a release may publish, beside a `.zip`, the list of its files (`NAME.zip.files`, which
//! `recomp-update list` writes). What is already installed is taken from there, and the rest of the package by ranges.
//!
//! The list comes checked against the SHA-256 that GitHub gives of it, and each file, also those that were there, against the
//! one in the list. Whatever goes wrong here is no failure: the whole package is downloaded instead.

use crate::{Release, Result, net};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const FIRST_LINE: &str = "recomp-update files 1";
/// Between two files that are wanted, as much as this is downloaded too: another question takes longer.
const GAP: u64 = 512 * 1024;

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    sha256: String,
    size: u64,
    /// Where its bytes are in the package, and how many, compressed or not.
    at: u64,
    stored: u64,
    deflated: bool,
    /// From the package's top folder.
    path: PathBuf,
}

/// A piece of the package, and which of the wanted files are in it.
#[derive(Debug, PartialEq)]
struct Span {
    from: u64,
    to: u64,
    files: Vec<Entry>,
}

/// The list of a `.zip`'s files, for its release.
pub fn list(package: &Path) -> Result<String> {
    let mut archive = zip::ZipArchive::new(std::io::BufReader::new(File::open(package)?))?;
    let mut out = format!("{FIRST_LINE}\n");
    let mut top: Option<String> = None;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i)?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name()?.to_string();
        let (folder, path) = name.split_once('/').ok_or("the package is not one folder")?;
        if top.get_or_insert_with(|| folder.into()) != folder {
            return Err("the package is not one folder".into());
        }
        inside(path)?;
        let method = match entry.compression() {
            zip::CompressionMethod::Stored => 0,
            zip::CompressionMethod::Deflated => 8,
            other => return Err(format!("{name} is compressed with {other}").into()),
        };
        let (size, stored) = (entry.size(), entry.compressed_size());
        let at = entry.data_start().ok_or("a file with no place")?;
        let sha256 = net::sha256_from(&mut entry)?;
        out += &format!("{sha256}\t{size}\t{at}\t{stored}\t{method}\t{path}\n");
    }
    Ok(out)
}

/// A path that cannot land outside of the folder it is joined to.
fn inside(path: &str) -> Result<PathBuf> {
    let found = PathBuf::from(path);
    let plain = found.components().all(|part| matches!(part, Component::Normal(_)));
    if path.is_empty() || !plain || path.contains(['\\', ':', '\0']) {
        return Err(format!("the list has a file outside its folder: {path}").into());
    }
    Ok(found)
}

fn parse(text: &str) -> Result<Vec<Entry>> {
    let mut lines = text.lines();
    if lines.next() != Some(FIRST_LINE) {
        return Err("the list is of another kind".into());
    }
    lines
        .map(|line| {
            let words: Vec<&str> = line.splitn(6, '\t').collect();
            let [sha256, size, at, stored, method, path] = words[..] else {
                return Err("the list has a broken line".into());
            };
            Ok(Entry {
                sha256: sha256.into(),
                size: size.parse()?,
                at: at.parse()?,
                stored: stored.parse()?,
                deflated: match method {
                    "0" => false,
                    "8" => true,
                    _ => return Err("the list has a compression that is not known".into()),
                },
                path: inside(path)?,
            })
        })
        .collect()
}

/// The pieces of the package that hold these files.
fn spans(mut files: Vec<Entry>) -> Vec<Span> {
    files.sort_by_key(|entry| entry.at);
    let mut spans: Vec<Span> = Vec::new();
    for entry in files {
        let end = entry.at + entry.stored;
        match spans.last_mut() {
            Some(span) if entry.at <= span.to + GAP => {
                span.to = span.to.max(end);
                span.files.push(entry);
            }
            _ => spans.push(Span {
                from: entry.at,
                to: end,
                files: vec![entry],
            }),
        }
    }
    spans
}

/// Runs `work` on each of them, in as many threads as the machine has; the first error stops it.
fn each<T: Sync>(all: &[T], work: impl Fn(&T) -> Result<()> + Sync) -> Result<()> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).min(16);
    let (next, failed) = (AtomicUsize::new(0), Mutex::new(None));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(one) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    if let Err(e) = work(one) {
                        next.store(all.len(), Ordering::Relaxed);
                        failed.lock().unwrap().get_or_insert(e);
                    }
                }
            });
        }
    });
    failed.into_inner().unwrap().map_or(Ok(()), Err)
}

/// The same file in another folder: a link, which costs nothing and keeps its date, or a copy where there can be none. A
/// program or a library that is running is copied: the two versions are removed at different times, and not every Windows
/// may let one of its names go meanwhile. The others are linked too: the antivirus reads a copy whole at its first run.
fn same(from: &Path, to: &Path) -> Result<()> {
    if running(from) || std::fs::hard_link(from, to).is_err() {
        std::fs::copy(from, to)?;
        let date = from.metadata()?.modified()?;
        File::options().write(true).open(to)?.set_modified(date)?;
    }
    Ok(())
}

/// Whether it is a program or a library in use: no system lets it be opened to write then. (One that cannot be written for
/// another reason is taken for one.)
fn running(file: &Path) -> bool {
    let runs = file
        .extension()
        .is_some_and(|end| ["exe", "dll", "pyd"].iter().any(|name| end.eq_ignore_ascii_case(name)));
    runs && File::options().write(true).open(file).is_err()
}

/// The list that the release has of its package, checked. `place`: where it is downloaded to.
pub fn listed(release: &Release, place: &Path) -> Result<String> {
    let listed = release.files.as_ref().ok_or("the release has no list of its package")?;
    let file = place.join("files");
    net::download(&listed.url, &listed.sha256, &file, &|_| ())?;
    let text = std::fs::read_to_string(&file)?;
    std::fs::remove_file(file)?;
    Ok(text)
}

/// Whether so few bytes changed that the whole package is not better.
pub fn worth_it(changed: u64, release: &Release) -> Result<()> {
    if changed > release.bytes / 4 * 3 {
        return Err(format!("{changed} of its {} bytes changed", release.bytes).into());
    }
    Ok(())
}

/// The new version's files in `new`, from the version in `folder` and what is not in it, downloaded to `place`.
pub fn fetch(release: &Release, folder: &Path, place: &Path, new: &Path, progress: &dyn Fn(u64, u64)) -> Result<()> {
    let entries = parse(&listed(release, place)?)?;
    std::fs::create_dir_all(new)?;
    let mut folders: Vec<_> = entries.iter().filter_map(|entry| entry.path.parent()).collect();
    folders.sort();
    folders.dedup();
    for name in folders {
        std::fs::create_dir_all(new.join(name))?;
    }
    let missing = Mutex::new(Vec::new());
    each(&entries, |entry| {
        let there = folder.join(&entry.path);
        let size = there.metadata().ok().filter(|m| m.is_file()).map(|m| m.len());
        if size == Some(entry.size) && net::sha256_of(&there).is_ok_and(|found| found == entry.sha256) {
            return same(&there, &new.join(&entry.path));
        }
        missing.lock().unwrap().push(entry.clone());
        Ok(())
    })?;
    let spans = spans(missing.into_inner().unwrap());
    let total: u64 = spans.iter().map(|span| span.to - span.from).sum();
    worth_it(total, release)?;
    let pieces = place.join("pieces");
    std::fs::create_dir_all(&pieces)?;
    let mut before = 0;
    for span in &spans {
        let (piece, length) = (pieces.join(format!("{}-{}", span.from, span.to)), span.to - span.from);
        net::piece(&release.url, span.from, length, &piece, &|have| progress(before + have, total))?;
        before += length;
        each(&span.files, |entry| {
            take_out(entry, &piece, entry.at - span.from, &new.join(&entry.path))
        })?;
        std::fs::remove_file(piece)?;
    }
    Ok(std::fs::remove_dir_all(pieces)?)
}

/// The file whose bytes start at `at` of `piece`, if it is the one the list says.
fn take_out(entry: &Entry, piece: &Path, at: u64, to: &Path) -> Result<()> {
    let mut from = File::open(piece)?;
    from.seek(SeekFrom::Start(at))?;
    let stored = from.take(entry.stored);
    // (One byte more than it should have is enough to know that it is another.)
    let mut from: Box<dyn Read> = if entry.deflated {
        Box::new(flate2::read::DeflateDecoder::new(stored).take(entry.size + 1))
    } else {
        Box::new(stored)
    };
    let (mut out, mut hash, mut buffer) = (BufWriter::new(File::create(to)?), Sha256::new(), vec![0; 1 << 16]);
    loop {
        let read = from.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        out.write_all(&buffer[..read])?;
    }
    out.flush()?;
    if net::hex(&hash.finalize()) != entry.sha256 {
        return Err(format!("{} is not the file expected", entry.path.display()).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(at: u64, stored: u64) -> Entry {
        Entry {
            sha256: "aa".into(),
            size: 1,
            at,
            stored,
            deflated: true,
            path: "a".into(),
        }
    }

    #[test]
    fn near_files_come_together() {
        let found = spans(vec![entry(GAP * 3, 7), entry(50, 10), entry(100, 5)]);
        let ends: Vec<_> = found.iter().map(|span| (span.from, span.to, span.files.len())).collect();
        assert_eq!(ends, [(50, 105, 2), (GAP * 3, GAP * 3 + 7, 1)]);
        assert!(spans(Vec::new()).is_empty());
    }

    #[test]
    fn a_program_is_linked_unless_it_runs() {
        let folder = std::env::temp_dir().join(format!("recomp-update-same-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir_all(&folder).unwrap();
        // This test's own program is a real one that runs, and a copy of it one that does not.
        let (program, copy) = (folder.join("running.exe"), folder.join("still.exe"));
        std::fs::copy(std::env::current_exe().unwrap(), &program).unwrap();
        std::fs::copy(&program, &copy).unwrap();
        let mut child = std::process::Command::new(&program)
            .args(["--ignored", "--exact", "parts::tests::waits"])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        for (from, linked) in [(&program, false), (&copy, true)] {
            let to = folder.join("new.exe");
            same(from, &to).unwrap();
            assert_eq!(std::fs::read(&to).unwrap(), std::fs::read(from).unwrap());
            assert_eq!(
                to.metadata().unwrap().modified().unwrap(),
                from.metadata().unwrap().modified().unwrap()
            );
            // A link is the same file: what is written by one name is read by the other.
            File::options().append(true).open(&to).unwrap().write_all(b"more").unwrap();
            let same_size = to.metadata().unwrap().len() == from.metadata().unwrap().len();
            assert_eq!(same_size, linked, "{}", from.display());
            std::fs::remove_file(&to).unwrap();
        }
        drop(child.stdin.take());
        child.wait().unwrap();
        std::fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    #[ignore = "the program that a_program_is_linked_unless_it_runs starts"]
    fn waits() {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
    }

    #[test]
    fn a_list_that_reaches_outside_is_refused() {
        for path in ["../a", "/a", "a/../../b", "C:\\a", "c:a", "a\\..\\b", "", "."] {
            assert!(parse(&format!("{FIRST_LINE}\naa\t1\t2\t3\t8\t{path}\n")).is_err(), "{path}");
        }
        assert_eq!(
            parse(&format!("{FIRST_LINE}\naa\t1\t2\t3\t8\tb/a c\n")).unwrap()[0].path,
            Path::new("b/a c")
        );
        for text in [
            "",
            "recomp-update files 2\n",
            "recomp-update files 1\naa\t1\n",
            "recomp-update files 1\naa\t1\t2\t3\t9\ta\n",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
