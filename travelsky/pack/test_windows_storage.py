"""Native MessageBox checks for the storage-smoke driver; run on the Windows runner."""

from contextlib import contextmanager
import os
import subprocess
import sys
import tempfile
import unittest


@contextmanager
def message_box(folder, *, body="数据目录不可用，已停止启动。", flags=0x10, code=1):
    # Real user32 control creation and modal dispatch, with synthetic text only.
    script = f"""
import ctypes
from ctypes import wintypes
user = ctypes.WinDLL('user32', use_last_error=True)
user.MessageBoxW.argtypes = [wintypes.HWND, wintypes.LPCWSTR, wintypes.LPCWSTR, wintypes.UINT]
result = user.MessageBoxW(None, {body!r} + '\\nsynthetic-private-body', 'OpenCode', {flags})
if result != 1:
    raise SystemExit(9)
raise SystemExit({code})
"""
    child = subprocess.Popen([sys.executable, "-c", script], cwd=folder, env=os.environ.copy())
    try:
        yield child
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=10)


@unittest.skipUnless(sys.platform == "win32", "requires real user32 dialogs")
class StorageDialog(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        import windows_storage
        cls.driver = windows_storage

    def test_real_message_box_confirmation(self):
        with tempfile.TemporaryDirectory() as folder:
            for _ in range(3):
                with message_box(folder) as child:
                    self.driver.confirm_error(child, "native fixture")
                    self.assertEqual(child.returncode, 1)

    def test_migration_error_is_distinct(self):
        with tempfile.TemporaryDirectory() as folder:
            with message_box(folder, body="迁移未完成，未切换数据位置。旧数据已保留。") as child:
                self.driver.wait_dialog(child, "migration ready", 10, prefix=self.driver.MOVE_ERROR)
                with self.assertRaisesRegex(SystemExit, "missing ready"):
                    self.driver.confirm_error(child, "wrong failure", timeout=0.5)
                self.driver.confirm_error(child, "busy source", prefix=self.driver.MOVE_ERROR)

    def test_migration_rejects_unrelated_failure_without_logging_details(self):
        with tempfile.TemporaryDirectory() as folder:
            body = self.driver.MOVE_ERROR + " [M-LOCK]"
            with message_box(folder, body=body) as child:
                for prefix in (self.driver.MOVE_SUCCESS, self.driver.MOVE_ERROR + " [M-WAL]"):
                    with self.assertRaisesRegex(SystemExit, r"unexpected migration failure \(M-LOCK\)$") as failure:
                        self.driver.wait_dialog(child, "fixture", 5, prefix=prefix)
                    self.assertNotIn("synthetic-private-body", str(failure.exception))
                    self.assertIsNone(child.poll())
                self.driver.confirm_error(child, "busy source", prefix=body)

    def test_loader_and_success_messages_are_not_storage_errors(self):
        with tempfile.TemporaryDirectory() as folder:
            for body, flags in (("Could not load DLL", 0x10), ("其他失败。数据目录不可用，已停止启动。", 0x10),
                                ("数据已迁移至 X", 0x40)):
                with self.subTest(body=body), message_box(folder, body=body, flags=flags) as child:
                    self.driver.wait_dialog(child, "decoy ready", 10, prefix=body)
                    with self.assertRaisesRegex(SystemExit, "missing ready") as failure:
                        self.driver.confirm_error(child, "wrong message", timeout=0.5)
                    self.assertNotIn("synthetic-private-body", str(failure.exception))
                    self.assertNotIn(body, str(failure.exception))
                    self.assertIsNone(child.poll())

    def test_only_exit_one_is_accepted(self):
        with tempfile.TemporaryDirectory() as folder:
            for code in (0, 2):
                with self.subTest(code=code), message_box(folder, code=code) as child:
                    with self.assertRaisesRegex(SystemExit, f"exit 1, got {code}"):
                        self.driver.confirm_error(child, "wrong exit")

    def test_exit_one_without_message_is_rejected(self):
        with subprocess.Popen([sys.executable, "-c", "raise SystemExit(1)"]) as child:
            with self.assertRaisesRegex(SystemExit, "missing ready"):
                self.driver.confirm_error(child, "no dialog", timeout=5)
            self.assertEqual(child.wait(timeout=5), 1)

    def test_multiple_buttons_and_another_process_are_rejected(self):
        with tempfile.TemporaryDirectory() as folder:
            with message_box(folder) as decoy:
                self.driver.wait_dialog(decoy, "decoy ready", 10)
                # MB_OKCANCEL, MB_YESNO, MB_RETRYCANCEL. The last has just one
                # button with a candidate control ID, but that button is Cancel.
                for flags in (0x11, 0x14, 0x15):
                    with self.subTest(flags=flags), message_box(folder, flags=flags) as child:
                        with self.assertRaisesRegex(SystemExit, "missing ready") as failure:
                            self.driver.confirm_error(child, "multiple buttons", timeout=1)
                        self.assertNotIn("synthetic-private-body", str(failure.exception))
                        self.assertIsNone(child.poll())
                        self.assertIsNone(decoy.poll())


if __name__ == "__main__":
    unittest.main()
