# recomp-update

The self-update of a native port of a console game (a static recompilation), so that each one does not have to write its own: it
asks GitHub for the latest release of one repository and, if the player accepts, downloads its package, checks its SHA-256, puts
it in the place of the one there and can go back to the version before.

- **AppImages and folders**: `.AppImage`, and `.zip` or `.tar.xz` with one folder inside. On Linux and Windows, also while the
  program is running.
- **All or nothing**: if one file cannot be replaced, all go back. What the package does not bring (saves, settings) is not touched.
- **A download that is cut goes on** from where it was, and one that came damaged is thrown away.
- **Only what changed**, where the release has the list of a `.zip`'s files or of an AppImage's chunks: the rest is taken from
  the version there, and all of it checked. Without the list, or if anything goes wrong with it, the whole package.
- **It only answers when asked**: no service, no telemetry. The one request is for the public list of releases, and without a
  network there is just no news.
- One program of some 2 MB with nothing to install, or a Rust library.

It carries nothing of any game.

## From any language

Put the program in the package and read its lines, one for each thing that happens:

```console
$ recomp-update check --repo owner/game --package -linux-x86_64.AppImage --version 1.1.0 --at Game.AppImage --name game
update v1.2.0 48211968 1
$ recomp-update fetch --repo owner/game --package -linux-x86_64.AppImage --tag v1.2.0 --at Game.AppImage --name game
progress 241059 48211968
...
ready /home/me/.game-update/new.AppImage
$ recomp-update install --at Game.AppImage --name game --keep 1.1.0
installed
```

The program then starts the new one and ends. `undo` puts back the version that `--keep` kept, and `clean`, at the next start,
removes what is left. On Windows it is not a console program, so that no window opens over the game: its lines come through a pipe
(from a terminal, `recomp-update --help | more`). Anything that goes wrong is `error WHY` and exit code 1. `recomp-update --help` has every command.

## From Rust

```rust
let source = Source { repo: "owner/game".into(), package: "-linux-x86_64.AppImage".into(), cache: None };
let update = Update::look(source, Installed::at(&file, "game"), "1.1.0");  // in the background
// each frame: update.state(), update.version(); when the player accepts, update.download() and then update.install(None)
```

## Trying an update before there is a release

`tools/try.py VERSION PACKAGE --file FILE -- COMMAND` offers the package to the older program that `COMMAND` starts, here or on a
Windows machine through ssh, and says `UPDATED` or `NOT UPDATED` and why: by the program's file, not by how the try ended.

`tools/serve.py VERSION PORT PACKAGE...` only answers as GitHub does with packages that are on this machine. Run the older package with
`RECOMP_UPDATE_API=http://127.0.0.1:PORT`.

## In a package

Take the program of the system from [a release](https://github.com/adriadam10/recomp-update/releases), pinned by its SHA-256, and
`recomp-update-licences.txt` with it: the licences of the libraries inside.

## What it needs of a release

- A tag like `v1.2.0`, published: drafts and betas are not offered.
- A package for each system, its name always ending the same way. GitHub gives the SHA-256 by itself.
- In a `.zip` or `.tar.xz`, one folder at the top, with the program's files in it.
- If it is a `.zip` or an AppImage, better with its list beside it: `recomp-update list --package NAME.zip --out NAME.zip.files`,
  published as one more file of the release. An older program does not look at it.

## Building

`cargo build --release`; `cargo test` tries every kind of package against a server of its own.

## Licence

[MIT](LICENSE). The behaviour comes from the updates of [mkw-recomp](https://github.com/adriadam10/mkw-recomp),
[layton-recomp](https://github.com/adriadam10/layton-recomp) and [lo12-recomp](https://github.com/adriadam10/lo12-recomp).
