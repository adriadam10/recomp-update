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
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let api = format!("http://{}", listener.local_addr().unwrap());
    let packages = packages();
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
            let from: usize = range.as_ref().map_or(0, |range| range.trim_end_matches('-').parse().unwrap());
            log.lock().unwrap().push(format!("{path} {from}"));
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
            let rest = &body[from..];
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
