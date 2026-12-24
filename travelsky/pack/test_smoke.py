"""Check smoke-driver failures via its command-line entry point, without building an app."""

import io
import json
import os
from pathlib import Path, PureWindowsPath
import subprocess
import sys
import tempfile
import unittest

import smoke
from verify import check_no_fallback


class PortableStorage(unittest.TestCase):
    def test_extraction_requires_non_system_drive(self):
        system = PureWindowsPath(r"E:\Windows")
        smoke.check_drive(PureWindowsPath(r"D:\解压 verification\win-unpacked"), system)
        for path in (r"c:\portable", r"e:\portable", r"\\host\share\portable", r"relative\portable", r"D:relative"):
            with self.subTest(path=path), self.assertRaisesRegex(SystemExit, "non-system drive"):
                smoke.check_drive(PureWindowsPath(path), system)

    def test_installed_or_inherited_directories_are_rejected(self):
        for path in ("ignored", "Local/OpenCode-Sapphire", "Local/rune-opencode.stable", "Roaming/rune-opencode"):
            with self.subTest(path=path), tempfile.TemporaryDirectory() as folder:
                home = Path(folder)
                check_no_fallback(home)
                (home / path).mkdir(parents=True)
                with self.assertRaises(SystemExit):
                    check_no_fallback(home)


class SmokeDiagnostics(unittest.TestCase):
    def test_tail_is_bounded_and_omits_credentials(self):
        log = io.BytesIO(b"password=" + b"x" * 20000 + b"private-value\npassword=private-value\nTOKEN=private-value\n"
                         b"Basic private-value\nBearer private-value\nwss://example.invalid/private\n"
                         b"::warning::private-value\n##[error]private-value\n"
                         b"failed at /synthetic/profile/cache https://example.invalid/private\n")
        tail = smoke.log_tail(log, "/synthetic/profile")
        self.assertLessEqual(len(tail.encode()), 8192)
        self.assertNotIn("private-value", tail)
        self.assertNotIn("example.invalid", tail)
        self.assertNotIn("/synthetic/profile", tail)
        self.assertIn("failed at <profile>/cache <url>", tail)

    def test_login_controls_must_be_visible_in_the_same_launch(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            first = root / "launch-marks.log"
            second = root / "other/launch-marks.log"
            second.parent.mkdir()
            first.write_text("launch-mark frame.first.presented 123\n")
            second.write_text("launch-mark input.ready 456\n")
            self.assertFalse(smoke.desktop_input_ready(root))
            first.write_text("launch-mark frame.first.presented 123\nlaunch-mark input.ready 456\n")
            self.assertFalse(smoke.desktop_input_ready(root))
            second.write_text("launch-mark travelsky.form.visible 789\n")
            self.assertFalse(smoke.desktop_input_ready(root))
            with first.open("a") as log:
                log.write("launch-mark travelsky.retry.visible 567\n")
            self.assertFalse(smoke.desktop_input_ready(root))
            with first.open("a") as log:
                log.write("launch-mark travelsky.form.visible 789\n")
            self.assertTrue(smoke.desktop_input_ready(root))
            self.assertFalse(smoke.desktop_input_ready(root, signed_in=True))
            first.write_text("launch-mark frame.first.presented 1\nlaunch-mark input.ready 2\n"
                             "launch-mark travelsky.signed-in 3\n")
            self.assertFalse(smoke.desktop_input_ready(root))
            self.assertTrue(smoke.desktop_input_ready(root, signed_in=True))

    @unittest.skipIf(sys.platform == "win32", "POSIX executable fixture")
    def test_linux_environment_isolated_runtime(self):
        with tempfile.TemporaryDirectory() as folder:
            home = Path(folder)
            env = smoke.environment(home, False)
            self.assertEqual(env["XDG_RUNTIME_DIR"], str(home / "runtime"))
            self.assertEqual((home / "runtime").stat().st_mode & 0o777, 0o700)
            self.assertNotIn("WAYLAND_DISPLAY", env)
            self.assertNotIn("WAYLAND_SOCKET", env)
            self.assertEqual(env["RUNE_UNIX_BACKEND"], "x11")
            self.assertEqual(env["RUNE_CPU_FIRST"], "only")

    @unittest.skipIf(sys.platform == "win32", "POSIX executable fixture")
    def test_cold_start_failure_stays_failure_and_reports_stderr(self):
        pack = Path(__file__).resolve().parent
        version = json.loads((pack.parents[1] / "package.json").read_text())["version"]
        with tempfile.TemporaryDirectory() as folder:
            app = Path(folder)
            desktop = app / "bin/opencode"
            cli = app / "share/opencode/opencode-cli"
            for file, banner in ((desktop, f"opencode-rune {version} (stable)"), (cli, f"opencode v{version}")):
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(f"""#!{sys.executable}
import sys
if sys.argv[1:] == ['--version']:
    print({banner!r})
elif sys.argv[1:] == ['service', 'status']:
    print('stopped')
elif sys.argv[1:] == ['--launch-marks']:
    import os
    assert os.environ['RUNE_UNIX_BACKEND'] == 'x11'
    assert os.environ['RUNE_CPU_FIRST'] == 'only'
    assert os.environ['DISPLAY'] == ':101'
    assert os.environ['XAUTHORITY'] == 'synthetic-authority'
    assert not ('WAYLAND_SOCKET' in os.environ or 'WAYLAND_DISPLAY' in os.environ)
    print('synthetic display initialization failed', file=sys.stderr)
    print('Authorization: private-value', file=sys.stderr)
    raise SystemExit(1)
""")
                file.chmod(0o755)
            result = subprocess.run([sys.executable, "-B", str(pack / "smoke.py"), str(app)],
                                    env={**os.environ, "DISPLAY": ":101", "XAUTHORITY": "synthetic-authority",
                                         "WAYLAND_DISPLAY": "wayland-fake", "WAYLAND_SOCKET": "42"},
                                    cwd=folder, capture_output=True, text=True, timeout=15)
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertIn("Desktop exited with 1", result.stderr)
            self.assertIn("synthetic display initialization failed", result.stderr)
            self.assertIn('"registration": false', result.stderr)
            self.assertNotIn("private-value", result.stderr)
            self.assertNotIn("Desktop started", result.stdout)


if __name__ == "__main__":
    unittest.main()
