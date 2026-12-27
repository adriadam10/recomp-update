#!/usr/bin/env python3
"""Tests of try.py, with a shell for a program. Usage: python3 tools/test_try.py"""

import subprocess
import sys
import tempfile
import unittest
import zipfile
from pathlib import Path

TRY = Path(__file__).with_name("try.py")
TAKE = 'curl -fsS "$RECOMP_UPDATE_API/releases/latest" | grep -q v1.2.0 && '


class Try(unittest.TestCase):
    def setUp(self) -> None:
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.package = self.folder / "game-1.2.0-linux.zip"
        with zipfile.ZipFile(self.package, "w") as z:
            z.writestr("game-1.2.0/game", "new")
            z.writestr("game-1.2.0/data/game", "not this one")
        (self.folder / "app").mkdir()
        self.file, self.log = self.folder / "app/game", self.folder / "log"
        self.file.write_text("old")
        self.log.write_text("update: error of the run before\n")

    def attempt(self, script: str, *more: str) -> tuple[int, str]:
        command = [sys.executable, str(TRY), "1.2.0", str(self.package), "--file", str(self.file), "--log", str(self.log)]
        command += ["--timeout", "2", "--every", "0.1", *more, "--", "sh", "-c", script]
        done = subprocess.run(command, capture_output=True, text=True, cwd=self.folder)
        return done.returncode, done.stdout.strip().splitlines()[-1]

    def test_the_file_is_the_new_one(self) -> None:
        self.assertEqual(self.attempt(f"{TAKE} printf new > app/game"), (0, "UPDATED to 1.2.0"))

    def test_an_end_that_changed_nothing(self) -> None:
        code, said = self.attempt("echo quit >> log")
        self.assertEqual(code, 1)
        self.assertIn("NOT UPDATED: the file is still the older one", said)
        self.assertIn("quit", said)

    def test_an_error_ends_it_at_once(self) -> None:
        code, said = self.attempt("echo 'update: error fetch No space left' >> log", "--timeout", "60")
        self.assertEqual((code, said), (1, "NOT UPDATED: update: error fetch No space left"))

    def test_what_the_new_one_has_to_say(self) -> None:
        self.assertEqual(self.attempt("printf new > app/game", "--until", "ready$")[0], 1)
        self.file.write_text("old")
        self.assertEqual(self.attempt("printf new > app/game; echo ready >> log", "--until", "ready$")[0], 0)

    def test_no_room_and_nothing_to_update(self) -> None:
        self.assertEqual(self.attempt("touch started", "--need", "1e9"), (1, "NOT UPDATED: not enough room"))
        self.assertFalse((self.folder / "started").exists())
        self.file.write_text("new")
        self.assertIn("before starting", self.attempt("true")[1])


if __name__ == "__main__":
    unittest.main()
