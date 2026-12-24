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

    def test_loader_and_success_messages_are_not_storage_errors(self):
        with tempfile.TemporaryDirectory() as folder:
            for body in ("Could not load DLL", "其他失败。数据目录不可用，已停止启动。", "数据已迁移至 X"):
                with self.subTest(body=body), message_box(folder, body=body) as child:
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

    def test_missing_idok_cannot_click_another_process(self):
        with tempfile.TemporaryDirectory() as folder:
            with message_box(folder) as decoy, message_box(folder, flags=0x14) as child:
                # MB_YESNO has no IDOK. An identically titled dialog in another PID
                # must neither satisfy the wait nor receive the confirmation.
                self.driver.wait_dialog(decoy, "decoy ready", 10)
                with self.assertRaisesRegex(SystemExit, "missing ready") as failure:
                    self.driver.confirm_error(child, "no IDOK", timeout=1)
                self.assertNotIn("synthetic-private-body", str(failure.exception))
                self.assertIsNone(child.poll())
                self.assertIsNone(decoy.poll())


if __name__ == "__main__":
    unittest.main()
