# Guide for coding agents

Read this before changing recomp-update with an AI agent. What it is and how it is used: [README.md](README.md).

## Hard rules

- **Nothing of a game.** No names, addresses or settings of any one: the program that uses it gives them.
- **Only what was asked.** It never looks, downloads or installs by itself, and sends nothing but the request.
- **Nothing unchecked is put in place**, and a failure at any point leaves the old version working.
- **The lines and the folders are a contract**: an old version installs the new one, and the new one cleans after it. Changing
  the lines, `.NAME-update`, `update/`, `update-previous/` or `.previous` breaks players who update from an old release. A change
  of them is `feat!:`, and says how the old ones are still understood.
- **Licences.** Name the project, its licence and the commit of any code taken from it. Only what MIT allows.

## Testing

`cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test && python3 tools/test_try.py`. The tests start a server of their own. The CI
also runs them on Windows, where files that are in use are the hard part.

## Conventions

Everything in English: code, comments, docs, commits (Conventional Commits) and pull requests.
