//! The program against a server of our own that answers as GitHub does: what it offers, that a cut download goes on, that
//! nothing damaged is put in place, and an update of each kind of package from end to end.

use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

const APPIMAGE: &str = "-linux-x86_64.AppImage";
const TAR: &str = "-linux-x86_64.tar.xz";
const ZIP: &str = "-windows-x86_64.zip";
const APPIMAGE_FILES: &str = "-linux-x86_64.AppImage.files";
const ZIP_FILES: &str = "-windows-x86_64.zip.files";

struct Server {
    api: String,
    /// What each question asked for, with where it went on from.
    asked: Arc<Mutex<Vec<String>>>,
}

/// How the server misbehaves.
#[derive(Clone, Copy, PartialEq)]
enum Fault {
    None,
    /// The first answer with the package stops halfway.
    Cut,
    Damaged,
    /// It wants no more questions.
    Limited,
    /// It gives no parts of a file.
    Whole,
    /// A part of the package comes damaged, the whole of it does not.
    DamagedPart,
}

/// What no compression makes smaller, and no two calls make different.
fn noise(length: usize) -> Vec<u8> {
    let mut x = 1u32;
    let next = |_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as u8
    };
    (0..length).map(next).collect()
}

/// A `.zip` with a large file between two small ones, and its list.
fn listed_package() -> Vec<(&'static str, Vec<u8>)> {
    let mut zipped = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let big = noise(2 << 20);
    for (file, text) in [
        ("game", b"new".as_slice()),
        ("setup/big", &big),
        ("setup/tool", b"new"),
        ("empty", b""),
    ] {
        let plain = zip::write::SimpleFileOptions::default();
        let way = if file == "setup/tool" {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        zipped
            .start_file(format!("game-1.2.0/{file}"), plain.compression_method(way))
            .unwrap();
        zipped.write_all(text).unwrap();
    }
    let package = zipped.finish().unwrap().into_inner();
    let list = list_of(&package, "zip");
    vec![(ZIP, package), (ZIP_FILES, list)]
}

fn list_of(package: &[u8], end: &str) -> Vec<u8> {
    let (process, thread) = (std::process::id(), std::thread::current().id());
    let file = std::env::temp_dir().join(format!("recomp-update-list-{process}-{thread:?}.{end}"));
    std::fs::write(&file, package).unwrap();
    let list = recomp_update::list(&file).unwrap();
    std::fs::remove_file(file).unwrap();
    list.into_bytes()
}

/// An AppImage that is the one of `noise(4 << 20)` with something more at the start, other bytes in two places and another end,
/// and its list.
fn listed_appimage() -> Vec<(&'static str, Vec<u8>)> {
    let mut image = [b"new".as_slice(), &noise(4 << 20), b"new"].concat();
    image[1 << 20] ^= 1;
    image[3 << 20] ^= 1;
    let list = list_of(&image, "AppImage");
    vec![(APPIMAGE, image), (APPIMAGE_FILES, list)]
}

fn packages() -> Vec<(&'static str, Vec<u8>)> {
    let image: Vec<u8> = (0..100_000u32).flat_map(u32::to_le_bytes).collect();
    let mut zipped = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let mut tar = tar::Builder::new(lzma_rust2::XzWriter::new(Vec::new(), lzma_rust2::XzOptions::default()).unwrap());
    for (file, text) in [("game", "new"), ("setup/tool", "new"), ("more", "new")] {
        zipped
            .start_file(format!("game-1.2.0/{file}"), zip::write::SimpleFileOptions::default())
            .unwrap();
        zipped.write_all(text.as_bytes()).unwrap();
        let mut header = tar::Header::new_gnu();
        header.set_size(text.len() as u64);
        header.set_mode(0o755);
        tar.append_data(&mut header, format!("game-1.2.0/{file}"), text.as_bytes()).unwrap();
    }
    let tar = tar.into_inner().unwrap().finish().unwrap();
    vec![(APPIMAGE, image), (TAR, tar), (ZIP, zipped.finish().unwrap().into_inner())]
}

fn serve(fault: Fault) -> Server {
    serve_these(fault, packages())
}

fn serve_these(fault: Fault, packages: Vec<(&'static str, Vec<u8>)>) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let assets: Vec<_> = packages
        .iter()
        .map(|(end, body)| {
            let digest: String = Sha256::digest(body).iter().map(|byte| format!("{byte:02x}")).collect();
            serde_json::json!({"name": format!("game-1.2.0{end}"), "size": body.len(), "digest": format!("sha256:{digest}"),
                "browser_download_url": format!("{api}/file/{end}")})
        })
        .collect();
    let release = serde_json::json!({"tag_name": "v1.2.0", "published_at": "2026-12-01T00:00:00Z", "body": "Better", "assets": assets});
    let asked = Arc::new(Mutex::new(Vec::new()));
    let (log, sent) = (asked.clone(), AtomicUsize::new(0));
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let lines: Vec<String> = BufReader::new(stream.try_clone().unwrap())
                .lines()
                .map_while(Result::ok)
                .take_while(|line| !line.is_empty())
                .collect();
            let Some(path) = lines.first().and_then(|line| line.split(' ').nth(1)) else {
                continue;
            };
            let range = lines
                .iter()
                .find_map(|line| line.to_lowercase().strip_prefix("range: bytes=").map(str::to_string));
            let range = range.filter(|_| fault != Fault::Whole);
            let (from, to) = range.as_ref().map_or((0, None), |range| {
                range
                    .split_once('-')
                    .map(|(a, b)| (a.parse().unwrap(), b.parse::<usize>().ok()))
                    .unwrap()
            });
            let to_text = to.map_or(String::new(), |to| format!("-{to}"));
            log.lock().unwrap().push(format!("{path} {from}{to_text}"));
            let file = path
                .strip_prefix("/file/")
                .map(|end| packages.iter().find(|p| p.0 == end).unwrap().1.clone());
            let mut status = if range.is_some() { "206 Partial Content" } else { "200 OK" };
            let is_file = file.is_some();
            let mut body = file.unwrap_or_else(|| {
                let list = path.starts_with("/releases?");
                if list { serde_json::json!([release]) } else { release.clone() }
                    .to_string()
                    .into_bytes()
            });
            if fault == Fault::Limited {
                (status, body) = ("429 Too Many Requests\r\nRetry-After: 120", Vec::new());
            }
            if is_file && fault == Fault::Damaged {
                *body.last_mut().unwrap() ^= 1;
            }
            if to.is_some() && fault == Fault::DamagedPart {
                body[from] ^= 1;
            }
            let rest = &body[from..to.map_or(body.len(), |to| to + 1)];
            let cut = is_file && fault == Fault::Cut && sent.fetch_add(1, Ordering::Relaxed) == 0;
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                rest.len()
            );
            let _ = stream.write_all(if cut { &rest[..rest.len() / 2] } else { rest });
        }
    });
    Server { api, asked }
}

struct Try {
    root: PathBuf,
    at: PathBuf,
    end: &'static str,
    api: String,
}

impl Try {
    /// The version 1.0.0 of a game, in the kind of package whose name ends in `end`.
    fn new(name: &str, end: &'static str, server: &Server) -> Try {
        let root = std::env::temp_dir().join(format!("recomp-update-{name}{end}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        // (With what a player's folder may have in its name.)
        let folder = root.join("my gamés");
        std::fs::create_dir_all(folder.join("setup")).unwrap();
        std::fs::create_dir_all(folder.join("data")).unwrap();
        for file in ["game", "setup/tool", "data/save", "Game.AppImage"] {
            std::fs::write(folder.join(file), "old").unwrap();
        }
        let at = if end == APPIMAGE { folder.join("Game.AppImage") } else { folder };
        Try {
            root,
            at,
            end,
            api: server.api.clone(),
        }
    }

    fn run_as(&self, program: &Path, words: &[&str]) -> (bool, String) {
        let at = self.at.to_str().unwrap();
        let common = ["--repo", "a/game", "--package", self.end, "--at", at, "--name", "game"];
        let done = Command::new(program)
            .args(words)
            .args(common)
            .env("RECOMP_UPDATE_API", &self.api)
            .output()
            .unwrap();
        (
            done.status.success(),
            String::from_utf8(done.stdout).unwrap().trim().replace("\r\n", "\n"),
        )
    }

    fn run(&self, words: &[&str]) -> (bool, String) {
        self.run_as(Path::new(env!("CARGO_BIN_EXE_recomp-update")), words)
    }

    fn read(&self, file: &str) -> Vec<u8> {
        std::fs::read(if self.end == APPIMAGE {
            self.at.clone()
        } else {
            self.at.join(file)
        })
        .unwrap()
    }
}

impl Drop for Try {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn ok(text: &str) -> (bool, String) {
    (true, text.into())
}

#[test]
fn only_a_newer_one_is_offered() {
    let server = serve(Fault::None);
    let game = Try::new("offer", APPIMAGE, &server);
    assert_eq!(game.run(&["check", "--version", "1.1.9"]), ok("update v1.2.0 400000 1"));
    for version in ["1.2.0", "v1.10.0", "2.0.0", "dev"] {
        assert_eq!(game.run(&["check", "--version", version]), ok("latest"));
    }
    assert!(!game.at.parent().unwrap().join(".game-update").exists(), "looking leaves nothing");
}

#[test]
fn each_kind_of_package_is_updated_and_undone() {
    let server = serve(Fault::None);
    for (end, new) in packages() {
        let game = Try::new("whole", end, &server);
        let (done, said) = game.run(&["fetch", "--tag", "v1.2.0"]);
        assert!(
            done && said.contains("progress ") && said.lines().last().unwrap().starts_with("ready "),
            "{said}"
        );
        let new = if end == APPIMAGE { new } else { b"new".into() };
        assert_eq!(game.read("game"), b"old", "nothing changes until it is installed");
        assert_eq!(game.run(&["install", "--keep", "1.0.0"]), ok("installed"));
        assert_eq!(
            (game.read("game"), game.read("setup/tool"), game.run(&["previous"])),
            (new.clone(), new.clone(), ok("previous 1.0.0"))
        );
        assert_eq!(game.run(&["undo", "--version", "1.2.0"]), ok("installed"));
        assert_eq!(
            (game.read("game"), game.read("setup/tool"), game.run(&["previous"])),
            (b"old".into(), b"old".into(), ok("previous 1.2.0"))
        );
        assert_eq!(game.run(&["clean"]), ok("cleaned"));
        let folder = if end == APPIMAGE { game.at.parent().unwrap() } else { &game.at };
        assert_eq!(std::fs::read(folder.join("data/save")).unwrap(), b"old");
        assert!(!folder.join("update").exists() && !folder.join(".game-update").exists());
    }
}

#[test]
fn it_can_be_in_the_folder_it_replaces() {
    let server = serve(Fault::None);
    let game = Try::new("inside", ZIP, &server);
    let own = game
        .at
        .join("setup")
        .join(Path::new(env!("CARGO_BIN_EXE_recomp-update")).file_name().unwrap());
    std::fs::copy(env!("CARGO_BIN_EXE_recomp-update"), &own).unwrap();
    assert!(game.run_as(&own, &["fetch", "--tag", "v1.2.0", "--has", "game"]).0);
    assert_eq!(game.run_as(&own, &["install", "--keep", "1.0.0"]), ok("installed"));
    assert_eq!(
        (game.read("setup/tool"), game.run(&["previous"])),
        (b"new".into(), ok("previous 1.0.0"))
    );
}

/// The version 1.0.0 with the large file the new one has too.
fn with_big(name: &str, server: &Server) -> Try {
    let game = Try::new(name, ZIP, server);
    std::fs::write(game.at.join("setup/big"), noise(2 << 20)).unwrap();
    game
}

#[test]
fn only_what_changed_is_downloaded() {
    let packages = listed_package();
    let whole = packages[0].1.len();
    for fault in [Fault::None, Fault::Cut] {
        let server = serve_these(fault, packages.clone());
        let game = with_big("parts", &server);
        let date = game.at.join("setup/big").metadata().unwrap().modified().unwrap();
        let (done, said) = game.run(&["fetch", "--tag", "v1.2.0", "--has", "game"]);
        assert!(done, "{said}");
        let asked = server.asked.lock().unwrap().join(", ");
        assert!(
            !asked.contains(&format!("{ZIP} 0,")) && asked.contains(&format!("{ZIP} ")),
            "{asked}"
        );
        let total: usize = said.lines().next().unwrap().split(' ').nth(2).unwrap().parse().unwrap();
        assert!(total < whole / 10, "{total} of {whole}");
        let left: Vec<_> = std::fs::read_dir(game.at.join("update"))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["new"]);
        assert_eq!(game.run(&["install", "--keep", "1.0.0"]), ok("installed"));
        assert_eq!(
            (game.read("game"), game.read("setup/tool"), game.read("empty")),
            (b"new".into(), b"new".into(), b"".into())
        );
        assert!(game.read("setup/big") == noise(2 << 20));
        assert_eq!(
            game.at.join("setup/big").metadata().unwrap().modified().unwrap(),
            date,
            "what did not change keeps its date"
        );
        assert_eq!(game.run(&["undo", "--version", "1.2.0"]), ok("installed"));
        assert_eq!((game.read("game"), game.read("setup/tool")), (b"old".into(), b"old".into()));
        assert!(game.read("setup/big") == noise(2 << 20));
    }
}

#[test]
fn without_the_parts_the_whole_package_is_downloaded() {
    let mut other_list = listed_package();
    other_list[1].1 = b"recomp-update files 7\n".into();
    let tries = [
        ("whole-server", Fault::Whole, listed_package(), true),
        ("damaged-part", Fault::DamagedPart, listed_package(), true),
        ("other-list", Fault::None, other_list, true),
        ("much", Fault::None, listed_package(), false),
    ];
    for (name, fault, packages, has_big) in tries {
        let server = serve_these(fault, packages);
        let game = if has_big {
            with_big(name, &server)
        } else {
            Try::new(name, ZIP, &server)
        };
        let (done, said) = game.run(&["fetch", "--tag", "v1.2.0"]);
        assert!(done, "{name}: {said}");
        assert!(server.asked.lock().unwrap().contains(&format!("/file/{ZIP} 0")), "{name}");
        assert!(game.run(&["install"]).0);
        assert_eq!(
            (game.read("game"), game.read("setup/tool")),
            (b"new".into(), b"new".into()),
            "{name}"
        );
        assert!(game.read("setup/big") == noise(2 << 20), "{name}");
    }
}

#[test]
fn only_what_changed_of_an_appimage_is_downloaded() {
    let packages = listed_appimage();
    let new = packages[0].1.clone();
    let mut other_list = packages.clone();
    other_list[1].1 = b"recomp-update chunks 7\n".into();
    let tries = [
        ("chunks", Fault::None, packages.clone(), 4 << 20, true),
        ("chunks-cut", Fault::Cut, packages.clone(), 4 << 20, true),
        ("chunks-whole-server", Fault::Whole, packages.clone(), 4 << 20, false),
        ("chunks-damaged", Fault::DamagedPart, packages.clone(), 4 << 20, false),
        ("chunks-other-list", Fault::None, other_list, 4 << 20, false),
        ("chunks-much", Fault::None, packages, 1 << 20, false),
    ];
    for (name, fault, packages, had, parts) in tries {
        let server = serve_these(fault, packages);
        let game = Try::new(name, APPIMAGE, &server);
        let old = noise(had);
        std::fs::write(&game.at, &old).unwrap();
        let (done, said) = game.run(&["fetch", "--tag", "v1.2.0"]);
        assert!(done, "{name}: {said}");
        let asked = server.asked.lock().unwrap().contains(&format!("/file/{APPIMAGE} 0"));
        assert_eq!(asked, !parts, "{name}");
        if parts {
            let total: usize = said.lines().next().unwrap().split(' ').nth(2).unwrap().parse().unwrap();
            assert!(total < new.len() / 2, "{total} of {}", new.len());
        }
        let left = std::fs::read_dir(game.at.parent().unwrap().join(".game-update")).unwrap();
        let left: Vec<_> = left.map(|entry| entry.unwrap().file_name()).collect();
        assert_eq!(left, ["new.AppImage"], "{name}");
        assert!(game.read("game") == old, "nothing changes until it is installed");
        assert_eq!(game.run(&["install", "--keep", "1.0.0"]), ok("installed"));
        assert!(game.read("game") == new, "{name}");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(game.at.metadata().unwrap().permissions().mode() & 0o111, 0o111, "{name}");
        }
        assert_eq!(game.run(&["undo", "--version", "1.2.0"]), ok("installed"));
        assert!(game.read("game") == old, "{name}");
    }
}

#[test]
fn a_download_cut_short_goes_on() {
    let server = serve(Fault::Cut);
    let game = Try::new("cut", APPIMAGE, &server);
    assert!(game.run(&["fetch", "--tag", "v1.2.0"]).0);
    let asked = server.asked.lock().unwrap().join(", ");
    assert_eq!(asked, format!("/releases/latest 0, /file/{APPIMAGE} 0, /file/{APPIMAGE} 200000"));
    assert!(game.run(&["install"]).0);
    assert_eq!((game.read("game"), game.run(&["previous"])), (packages()[0].1.clone(), ok("none")));
}

#[test]
fn what_is_wrong_is_never_put_in_place() {
    for (end, _) in packages() {
        let server = serve(Fault::Damaged);
        let game = Try::new("damaged", end, &server);
        let (done, said) = game.run(&["fetch", "--tag", "v1.2.0"]);
        assert!(!done && said.lines().last().unwrap().starts_with("error "), "{said}");
        assert!(!game.run(&["install"]).0);
        assert_eq!((game.read("game"), game.read("setup/tool")), (b"old".into(), b"old".into()));
    }
    let server = serve(Fault::None);
    let game = Try::new("other", ZIP, &server);
    assert!(!game.run(&["fetch", "--tag", "v1.1.0"]).0, "another release came out meanwhile");
    assert!(
        !game.run(&["fetch", "--tag", "v1.2.0", "--has", "other.exe"]).0,
        "another program's package"
    );
    assert!(!game.run(&["install"]).0 && !game.run(&["undo", "--version", "1"]).0);
    assert_eq!(game.read("game"), b"old");
}

#[test]
fn a_server_that_does_not_answer_is_an_error_and_not_a_wait() {
    let server = serve(Fault::Limited);
    let mut game = Try::new("limited", APPIMAGE, &server);
    assert_eq!(
        game.run(&["check", "--version", "1.0.0"]),
        (
            false,
            "error GitHub answers no more questions from this network for 2 minutes".into()
        )
    );
    game.api = "http://127.0.0.1:9".into();
    let (done, said) = game.run(&["check", "--version", "1.0.0"]);
    assert!(!done && said.starts_with("error "), "{said}");
}

#[test]
fn the_notes_are_written() {
    let server = serve(Fault::None);
    let game = Try::new("notes", APPIMAGE, &server);
    let out = game.root.join("cache/notes");
    assert!(game.run(&["notes", "--out", out.to_str().unwrap()]).0);
    assert_eq!(std::fs::read_to_string(out).unwrap(), "release\tv1.2.0\t2026-12-01\t0\n|Better\n");
}
