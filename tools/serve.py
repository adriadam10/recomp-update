#!/usr/bin/env python3
"""Answers as GitHub does about the latest release, with packages that are here, to try an update from one package to another.

Why: a program asks a repository for its latest release, and there is none to test with before it is published.
Usage: tools/serve.py VERSION PORT PACKAGE...    then run the older package with RECOMP_UPDATE_API=http://127.0.0.1:PORT
       --host ADDRESS    to try it from another machine
"""

import argparse
import functools
import hashlib
import http.server
import json
from pathlib import Path


class Handler(http.server.BaseHTTPRequestHandler):
    def __init__(self, version: str, packages: dict[str, tuple[Path, str]], *args):
        self.version, self.packages = version, packages
        super().__init__(*args)

    def release(self) -> dict:
        base = f"http://{self.headers['Host']}"
        assets = [
            {"name": name, "size": path.stat().st_size, "digest": f"sha256:{digest}", "browser_download_url": f"{base}/{name}"}
            for name, (path, digest) in self.packages.items()
        ]
        return {"tag_name": f"v{self.version}", "published_at": "2000-01-01T00:00:00Z", "body": "A try", "assets": assets}

    def do_GET(self) -> None:
        package = self.packages.get(self.path.removeprefix("/"))
        if package:
            body = package[0].read_bytes()
        elif self.path == "/releases/latest":
            body = json.dumps(self.release()).encode()
        elif self.path.startswith("/releases?"):
            body = json.dumps([self.release()]).encode()
        else:
            return self.send_error(404)
        start, end = 0, len(body)
        if have := self.headers.get("Range"):  # (a download that goes on, or a part)
            first, _, last = have.removeprefix("bytes=").partition("-")
            start, end = int(first), min(int(last) + 1, len(body)) if last else len(body)
        if start and start >= len(body):
            return self.send_error(416)
        self.send_response(206 if have else 200)
        if have:
            self.send_header("Content-Range", f"bytes {start}-{end - 1}/{len(body)}")
        self.send_header("Content-Length", str(end - start))
        self.end_headers()
        self.wfile.write(body[start:end])


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("version")
    parser.add_argument("port", type=int)
    parser.add_argument("package", type=Path, nargs="+")
    parser.add_argument("--host", default="127.0.0.1")
    args = parser.parse_args()
    packages = {p.name: (p, hashlib.sha256(p.read_bytes()).hexdigest()) for p in args.package}
    handler = functools.partial(Handler, args.version.removeprefix("v"), packages)
    server = http.server.ThreadingHTTPServer((args.host, args.port), handler)
    print(f"http://{args.host}:{server.server_port}", flush=True)
    server.serve_forever()


if __name__ == "__main__":
    main()
