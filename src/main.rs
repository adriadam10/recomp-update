//! The update for a program that is not in Rust: it runs this one and reads its lines. See `USAGE`.

// (Not a console program on Windows: started by a game, it would open a window. Its lines come through a pipe all the same.)
#![cfg_attr(windows, windows_subsystem = "windows")]

use recomp_update::{Installed, Result, Source, fetch, list, newer};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

const USAGE: &str = "\
recomp-update: the self-update of a program released on GitHub

  recomp-update check    --repo OWNER/NAME --package END --version V [--at PATH --name NAME]
      update TAG BYTES CAN    a newer release; CAN is 1 if it can be put in place at PATH, 0 if not or without PATH
      latest                  nothing newer
  recomp-update fetch    --repo OWNER/NAME --package END --tag TAG --at PATH --name NAME [--has FILE]
      progress DONE TOTAL     bytes
      ready PATH              the new files: an AppImage, or the package's folder
  recomp-update install  --at PATH --name NAME [--keep V]
      installed               the program can start the new one and end
  recomp-update previous --at PATH --name NAME
      previous V | none       the version kept, to go back to
  recomp-update undo     --at PATH --name NAME --version V
      installed               the version kept is back, and V is the one kept now
  recomp-update clean    --at PATH --name NAME
      cleaned                 what an update left is gone
  recomp-update notes    --repo OWNER/NAME --out FILE [--count N]
      notes FILE              the notes of the newest releases, as lines
  recomp-update list     --package FILE --out FILE
      listed FILE             what a .zip or an .AppImage is made of: published as NAME.files, only what
                              changed is downloaded

Any of them: `error WHY` and exit code 1.

END      how the name of this system's package ends: -linux-x86_64.AppImage, -windows-x86_64.zip, -linux-x86_64.tar.xz
PATH     what the update replaces: the AppImage's file, or the package's folder
NAME     the program's, for the hidden folder beside an AppImage
V        a version: 1.2.0, v1.2.0
FILE     --has: a file the new package must have; --out: written whole or not at all
--cache FOLDER, with --repo: remembers there until when GitHub wants no more questions

RECOMP_UPDATE_API=http://127.0.0.1:PORT asks another server instead of GitHub (to try an update)
RECOMP_UPDATE_TOKEN is sent to GitHub, for a player whose network asks too much";

/// Set for the copy of this program that works from outside the folder it replaces.
const OUTSIDE: &str = "RECOMP_UPDATE_OUTSIDE";

struct Args(HashMap<String, String>);

impl Args {
    fn read(words: impl Iterator<Item = String>) -> Result<Args> {
        const KNOWN: [&str; 11] = [
            "repo", "package", "version", "tag", "at", "name", "has", "keep", "out", "count", "cache",
        ];
        let (mut args, mut words) = (HashMap::new(), words);
        while let Some(word) = words.next() {
            let name = word
                .strip_prefix("--")
                .filter(|name| KNOWN.contains(name))
                .ok_or_else(|| format!("what is {word}?"))?;
            args.insert(name.into(), words.next().ok_or_else(|| format!("{word} of what?"))?);
        }
        Ok(Args(args))
    }

    fn maybe(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    fn get(&self, name: &str) -> Result<&str> {
        self.maybe(name).ok_or_else(|| format!("--{name} is missing").into())
    }

    fn source(&self, package: &str) -> Result<Source> {
        Ok(Source {
            repo: self.get("repo")?.into(),
            package: package.into(),
            cache: self.maybe("cache").map(PathBuf::from),
        })
    }

    fn installed(&self) -> Result<Installed> {
        let (path, name) = (std::path::absolute(self.get("at")?)?, self.get("name")?);
        if !path.exists() {
            return Err(format!("{} is not there", path.display()).into());
        }
        Ok(Installed::at(&path, name))
    }
}

fn run(command: &str, args: &Args) -> Result<()> {
    match command {
        "check" => {
            let version = args.get("version")?.to_string();
            let release = args.source(args.get("package")?)?.latest()?;
            if !newer(&release.tag, &version) {
                println!("latest");
                return Ok(());
            }
            let can = args.maybe("at").is_some() && args.installed()?.writable();
            println!("update {} {} {}", release.tag, release.bytes, u8::from(can));
        }
        "fetch" => {
            let (tag, installed) = (args.get("tag")?, args.installed()?);
            let release = args.source(args.get("package")?)?.latest()?;
            if release.tag != tag {
                return Err(format!("the latest release is now {}", release.tag).into());
            }
            // Some two hundred lines, however big it is.
            let told = Cell::new((u64::MAX, 0));
            let progress = |have: u64, total: u64| {
                let now = (have / (total / 200).max(1), total);
                if told.replace(now) != now {
                    println!("progress {have} {total}");
                }
            };
            let new = fetch(&release, &installed, &progress)?;
            if let Some(file) = args.maybe("has").filter(|file| !new.join(file).exists()) {
                std::fs::remove_dir_all(&new)?;
                return Err(format!("the new package has no {file}").into());
            }
            println!("ready {}", new.display());
        }
        "install" | "undo" => {
            let installed = args.installed()?;
            if let Some(done) = from_outside(command, args, &installed)? {
                return done;
            }
            match command {
                "install" => installed.install(args.maybe("keep"))?,
                _ => installed.undo(args.get("version")?)?,
            }
            println!("installed");
        }
        "previous" => match args.installed()?.previous() {
            Some(version) => println!("previous {version}"),
            None => println!("none"),
        },
        "clean" => {
            args.installed()?.clean();
            println!("cleaned");
        }
        "notes" => {
            let out = Path::new(args.get("out")?);
            write_whole(out, &args.source("")?.notes(args.maybe("count").unwrap_or("20").parse()?)?)?;
            println!("notes {}", out.display());
        }
        "list" => {
            let out = Path::new(args.get("out")?);
            write_whole(out, &list(Path::new(args.get("package")?))?)?;
            println!("listed {}", out.display());
        }
        _ => return Err(format!("what is {command}? See recomp-update --help").into()),
    }
    Ok(())
}

/// Written whole or not at all.
fn write_whole(out: &Path, text: &str) -> Result<()> {
    std::fs::create_dir_all(std::path::absolute(out)?.parent().ok_or("--out is a folder")?)?;
    let part = out.with_added_extension("part");
    std::fs::write(&part, text)?;
    Ok(std::fs::rename(&part, out)?)
}

/// Windows does not rename a folder whose program is running, and this one may be in a folder that has to move: then a copy
/// of it, from where the update waits, does the work. None if this one can.
fn from_outside(command: &str, args: &Args, installed: &Installed) -> Result<Option<Result<()>>> {
    let Installed::Folder(folder) = installed else { return Ok(None) };
    let own = std::env::current_exe()?.canonicalize()?;
    if !cfg!(windows) || std::env::var_os(OUTSIDE).is_some() || !own.starts_with(folder.canonicalize()?) {
        return Ok(None);
    }
    let copy = installed.place().join("recomp-update.exe");
    std::fs::create_dir_all(installed.place())?;
    std::fs::copy(&own, &copy)?;
    let mut again = std::process::Command::new(&copy);
    // (Nor a folder that is some program's current one.)
    again.arg(command).env(OUTSIDE, "1").current_dir(installed.place());
    for (name, value) in &args.0 {
        let value = if name == "at" {
            std::path::absolute(value)?.into_os_string()
        } else {
            value.into()
        };
        again.arg(format!("--{name}")).arg(value);
    }
    let done = again.status()?;
    // It has said what went wrong by itself.
    Ok(Some(if done.success() { Ok(()) } else { Err("".into()) }))
}

fn main() -> ExitCode {
    let mut words = std::env::args().skip(1);
    let command = words.next().unwrap_or_default();
    if matches!(command.as_str(), "" | "-h" | "--help" | "help") {
        println!("{USAGE}");
        return ExitCode::from(if command.is_empty() { 2 } else { 0 });
    }
    if command == "--version" {
        println!("recomp-update {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }
    match Args::read(words).and_then(|args| run(&command, &args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let why = e.to_string().replace(['\n', '\r'], " ");
            if !why.is_empty() {
                println!("error {why}");
            }
            ExitCode::FAILURE
        }
    }
}
