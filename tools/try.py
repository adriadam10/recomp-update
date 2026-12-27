#!/usr/bin/env python3
"""Tries an update of a real program from one package to another, here or on a Windows machine through ssh, and says whether it took.

Why: each recomp had a try of its own, and each fell into another trap: a port where another try's server answered, an end taken
for a success with the old program still there, a full disk found an hour later, a log that was the run's before.
Usage: tools/try.py VERSION PACKAGE --file FILE [--log FILE] [--ssh HOST] [...] -- COMMAND...
  COMMAND starts the older program and may end at once. It gets RECOMP_UPDATE_API, where PACKAGE is offered as VERSION: a server
  of this try alone, on a free port, which HOST reaches at the same address. Making the program take the offer is COMMAND's part.
  FILE is the program that has to change: with it, PACKAGE's own (the AppImage, or the file of that name in the .zip or .tar.xz).
  --log FILE      the program's log: a new line with `update: error` ends the try, and --until is looked for in it
  --until REGEX   a line the log has to have once the file is the new one, as what the new version says when it is ready
  --need GB       room there has to be beside FILE before starting (default: four times the package)
  --ssh HOST      FILE and --log are of that Windows machine (its shell is PowerShell); COMMAND runs here all the same
  --timeout S     1800
Ends with UPDATED (exit code 0) or NOT UPDATED and why (1). What was started is COMMAND's to stop.
"""

import argparse
import base64
import functools
import hashlib
import http.server
import os
import re
import shutil
import subprocess
import sys
import tarfile
import threading
import time
import urllib.request
import zipfile
from pathlib import Path, PurePosixPath, PureWindowsPath

sys.path.insert(0, str(Path(__file__).resolve().parent))
from serve import Handler  # noqa: E402

LOG_ERROR = re.compile(r"\bupdate: error\b.*")


class Quiet(Handler):
    def log_message(self, *_) -> None:
        pass


class Here:
    def sha256(self, file: str) -> str | None:
        try:
            with open(file, "rb") as f:
                return hashlib.file_digest(f, "sha256").hexdigest()
        except OSError:  # being put in place
            return None

    def text(self, file: str) -> str:
        try:
            return Path(file).read_text(errors="replace")
        except OSError:
            return ""

    def free(self, file: str) -> int:
        return shutil.disk_usage(Path(file).parent).free


class Windows:
    def __init__(self, host: str) -> None:
        self.host = host

    def ask(self, script: str) -> str:
        """What a PowerShell script says; nothing if the machine does not answer this time."""
        whole = "$ProgressPreference='SilentlyContinue'; [Console]::OutputEncoding=[Text.Encoding]::UTF8; " + script + "; exit 0"
        coded = base64.b64encode(whole.encode("utf-16-le")).decode()
        command = ["ssh", "-o", "BatchMode=yes", "-o", "LogLevel=ERROR", self.host, "powershell", "-NoProfile", "-EncodedCommand", coded]
        try:
            return subprocess.run(command, stdin=subprocess.DEVNULL, capture_output=True, timeout=60).stdout.decode(errors="replace")
        except subprocess.TimeoutExpired:
            return ""

    @staticmethod
    def quoted(text: str) -> str:
        return "'" + text.replace("'", "''") + "'"

    def sha256(self, file: str) -> str | None:
        return self.ask(f"(Get-FileHash -LiteralPath {self.quoted(file)} -EA 0).Hash").strip().lower() or None

    def text(self, file: str) -> str:
        # (written, not returned: PowerShell ends what is returned with a line of its own, and the log would not begin as before)
        content = f"(Get-Content -Raw -Encoding UTF8 -LiteralPath {self.quoted(file)} -EA 0)"
        return self.ask(f"[Console]::Out.Write({content})").replace("\r\n", "\n")

    def free(self, file: str) -> int:
        said = self.ask(f"(Get-PSDrive {PureWindowsPath(file).drive[:1]}).Free").strip()
        if not said:
            sys.exit(f"try: {self.host} does not answer")
        return int(said)

    def reaches(self, api: str) -> bool:
        return self.ask(f"(Invoke-WebRequest -UseBasicParsing {self.quoted(api + '/releases/latest')}).StatusCode").strip() == "200"


def digest(inside: dict, package: Path, name: str) -> str:
    found = [n for n in inside if PurePosixPath(n).name == name and len(PurePosixPath(n).parts) == 2]
    if len(found) != 1:
        sys.exit(f"try: {package.name} has not one {name} in its folder")
    with inside[found[0]]() as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def new_program(package: Path, name: str) -> str:
    """The SHA-256 the file has once it is the package's."""
    if package.suffix == ".zip":
        with zipfile.ZipFile(package) as z:
            return digest({n: functools.partial(z.open, n) for n in z.namelist()}, package, name)
    if package.name.endswith(".tar.xz"):
        with tarfile.open(package) as t:
            return digest({m.name: functools.partial(t.extractfile, m) for m in t.getmembers() if m.isfile()}, package, name)
    with package.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def tunnel(host: str, port: int) -> subprocess.Popen:
    """HOST's own PORT leads to this machine's: its firewall lets nothing in."""
    options = ["-o", "BatchMode=yes", "-o", "LogLevel=ERROR", "-o", "ExitOnForwardFailure=yes", "-S", "none"]
    return subprocess.Popen(["ssh", "-N", *options, "-R", f"{port}:127.0.0.1:{port}", host], stdin=subprocess.DEVNULL)


def attempt(args: argparse.Namespace, where: Here | Windows, api: str) -> str | None:
    """Starts the program and waits; why it was not updated, or nothing."""
    path = PureWindowsPath if isinstance(where, Windows) else Path
    want = new_program(args.package, path(args.file).name)
    if where.sha256(args.file) == want:
        return "the file is the new one before starting: install the older package"
    need = args.need * 1e9 if args.need is not None else 4 * args.package.stat().st_size
    free = where.free(args.file)
    print(f"try: {free / 1e9:.1f} GB free, {need / 1e9:.1f} asked for", flush=True)
    if free < need:
        return "not enough room"
    if isinstance(where, Windows) and not where.reaches(api):
        return f"{where.host} does not reach {api}"
    before = where.text(args.log) if args.log else ""
    if code := subprocess.run(args.command, env={**os.environ, "RECOMP_UPDATE_API": api}).returncode:
        return f"the command ended with {code}"
    until, last, updated = time.monotonic() + args.timeout, "", False
    while time.monotonic() < until:
        log = where.text(args.log) if args.log else ""
        new = log.removeprefix(before) if log.startswith(before) else log  # (another file, or begun again)
        last = next(iter(reversed(new.strip().splitlines())), last)
        if error := LOG_ERROR.search(new):
            return error[0]
        updated = updated or where.sha256(args.file) == want
        if updated and (not args.until or re.search(args.until, new, re.M)):
            return None
        time.sleep(args.every)
    what = f"the file is the new one, but the log has no «{args.until}»" if updated else "the file is still the older one"
    return f"{what} after {args.timeout} s; the log's last line: {last or '(none)'}"


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("version")
    parser.add_argument("package", type=Path)
    parser.add_argument("--file", required=True)
    parser.add_argument("--log")
    parser.add_argument("--until")
    parser.add_argument("--need", type=float)
    parser.add_argument("--ssh")
    parser.add_argument("--timeout", type=int, default=1800)
    parser.add_argument("--every", type=float, help=argparse.SUPPRESS)
    parser.add_argument("command", nargs="+")
    args = parser.parse_args()
    if args.until and not args.log:
        parser.error("--until needs --log")
    if args.every is None:
        args.every = 10 if args.ssh else 1
    with args.package.open("rb") as f:
        packages = {args.package.name: (args.package, hashlib.file_digest(f, "sha256").hexdigest())}
    handler = functools.partial(Quiet, args.version.removeprefix("v"), packages)
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    api = f"http://127.0.0.1:{server.server_port}"
    urllib.request.urlopen(f"{api}/releases/latest").close()
    way = tunnel(args.ssh, server.server_port) if args.ssh else None
    try:
        if way:
            time.sleep(2)
        why = attempt(args, Windows(args.ssh) if args.ssh else Here(), api)
    finally:
        if way:
            way.terminate()
    print(f"NOT UPDATED: {why}" if why else f"UPDATED to {args.version}")
    return 1 if why else 0


if __name__ == "__main__":
    sys.exit(main())
