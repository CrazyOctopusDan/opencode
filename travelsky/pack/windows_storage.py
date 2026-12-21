"""Exercise storage bootstrap and the packaged migration helper on a disposable Windows ZIP."""

from contextlib import contextmanager
import ctypes
from ctypes import wintypes
import json
import shutil
import sqlite3
import subprocess
import time
import uuid

from verify import digest, require

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
user = ctypes.WinDLL("user32", use_last_error=True)
kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                               wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
kernel.CreateFileW.restype = wintypes.HANDLE
kernel.CloseHandle.argtypes = [wintypes.HANDLE]
callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user.EnumWindows.argtypes = [callback, wintypes.LPARAM]
user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.GetDlgItem.argtypes = [wintypes.HWND, ctypes.c_int]
user.GetDlgItem.restype = wintypes.HWND
user.IsWindow.argtypes = [wintypes.HWND]
user.SendMessageTimeoutW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM,
                                    wintypes.UINT, wintypes.UINT, ctypes.POINTER(ctypes.c_size_t)]
user.SendMessageTimeoutW.restype = wintypes.LPARAM

IDOK = 1
WM_COMMAND = 0x0111
SMTO_BLOCK_ABORT_IF_HUNG = 0x0003


@contextmanager
def exclusive(root):
    # GENERIC_READ | GENERIC_WRITE, no sharing, OPEN_ALWAYS. A migration takes this same lock.
    handle = kernel.CreateFileW(str(root / "use.lock"), 0xC0000000, 0, None, 4, 0x80, None)
    if handle == wintypes.HANDLE(-1).value:
        raise ctypes.WinError(ctypes.get_last_error())
    try:
        yield
    finally:
        kernel.CloseHandle(handle)


def wait_dialog(child, case, timeout):
    dialog = None

    @callback
    def inspect(window, _):
        nonlocal dialog
        pid = wintypes.DWORD()
        user.GetWindowThreadProcessId(window, ctypes.byref(pid))
        if pid.value != child.pid:
            return True
        name = ctypes.create_unicode_buffer(256)
        user.GetClassNameW(window, name, len(name))
        if name.value != "#32770":
            return True
        user.GetWindowTextW(window, name, len(name))
        if name.value == "OpenCode":
            dialog = window
        return dialog is None

    deadline = time.monotonic() + timeout
    while child.poll() is None and time.monotonic() < deadline:
        user.EnumWindows(inspect, 0)
        if dialog is not None:
            return dialog
        time.sleep(0.1)
    raise SystemExit(f"{case}: missing Desktop storage dialog")


def startup_error(exe, cwd, env, case):
    # --version still executes the real storage bootstrap, but cannot start a service on a regression.
    child = subprocess.Popen([exe, "--version"], cwd=cwd, env=env,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    try:
        dialog = wait_dialog(child, case, 40)
        button = user.GetDlgItem(dialog, IDOK)
        name = ctypes.create_unicode_buffer(32)
        require(button and user.GetClassNameW(button, name, len(name)) and name.value == "Button",
                f"{case}: storage dialog has no OK button")

        # Deliver BN_CLICKED with the real control HWND instead of posting a menu-style
        # command with a null LPARAM. This does not depend on which window has focus.
        ctypes.set_last_error(0)
        delivered = user.SendMessageTimeoutW(dialog, WM_COMMAND, IDOK, button, SMTO_BLOCK_ABORT_IF_HUNG,
                                             3000, ctypes.byref(ctypes.c_size_t()))
        win_error = ctypes.get_last_error()
        try:
            exit_code = child.wait(timeout=10)
        except subprocess.TimeoutExpired:
            stage = "storage dialog remained open" if user.IsWindow(dialog) else "dialog closed but Desktop is still running"
            raise SystemExit(f"{case}: {stage} (OK delivered={bool(delivered)}, Win32 error={win_error})") from None
        require(exit_code == 1, f"{case}: expected a Desktop storage error and exit 1, got {exit_code}")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=10)


def simulate_location(app, home, env):
    control = app / "data"
    target = home.parent / "移动后 数据" / "OpenCodeData"
    identity = uuid.uuid4().hex
    pointer = control / "location.json"

    def point(root, token=identity):
        pointer.write_text(json.dumps({"version": 1, "root": str(root), "id": token}), encoding="utf-8")

    def reject(case, reason, **overrides):
        test_env = {**env, **overrides}
        result = subprocess.run([app / "opencode-cli.exe", "debug", "paths"], cwd=home, env=test_env,
                                capture_output=True, timeout=40)
        require(result.returncode == 1 and b"Cannot initialize OpenCode storage." in result.stderr
                and reason.encode() in result.stderr, f"{case}: CLI did not report the expected storage error")
        startup_error(app / "opencode-desktop.exe", home, test_env, case)
        require(not (control / "state/opencode/service.json").exists(), f"{case}: fell back to old storage")
        print("Rejected by CLI and Desktop:", case)

    (control / "location.required").write_text("1", encoding="ascii")
    reject("missing required pointer", "Missing storage location.json")
    missing = home.parent / "未连接的磁盘" / "OpenCodeData"
    point(missing)
    reject("unavailable data root", "ENOENT")
    require(not missing.exists(), "missing target was silently recreated")

    target.mkdir(parents=True)
    marker = target / ".opencode-id"
    marker.write_text(identity, encoding="utf-8")
    for folder in ("desktop", "share", "state", "config", "cache", "tmp"):
        (target / folder).mkdir()
    point(target, uuid.uuid4().hex)
    reject("mismatched data identity", "identity mismatch")
    point(target)
    for root in (control, target):
        with exclusive(root):
            reject(f"exclusive lock on {root.name}", "Cannot lock storage")

    existing = home / "已有的设置"
    existing.mkdir()
    for name, filename in (("OPENCODE_DB", "old.db"), ("OPENCODE_CONFIG", "old.json")):
        file = existing / filename
        file.write_bytes(b"{}")
        reject(f"existing {name}", name, **{name: str(file)})
        require(file.read_bytes() == b"{}", f"{name}: existing data was modified")
    reject("existing OPENCODE_CONFIG_DIR", "OPENCODE_CONFIG_DIR", OPENCODE_CONFIG_DIR=str(existing))
    # Saved service overrides are read by the Desktop bootstrap, not by CLI debug paths.
    config = target / "config/opencode/service.json"
    config.parent.mkdir()
    config.write_text(json.dumps({"env": {"OPENCODE_DB": str(existing / "old.db")}}), encoding="utf-8")
    startup_error(app / "opencode-desktop.exe", home, env, "existing saved database override")
    config.write_text(json.dumps({"env": {
        "XDG_STATE_HOME": str(home / "ignored/saved-state"),
        "XDG_DATA_HOME": str(home / "ignored/saved-data"),
        "OPENCODE_PORTABLE_HOME": str(home / "ignored/saved-home"),
    }}), encoding="utf-8")
    require(marker.read_text(encoding="utf-8") == identity, "storage identity was modified")
    require(not (target / "state/opencode/service.json").exists(), "invalid startup created a service")
    print("Testing a simulated post-migration pointer")
    return target


def move_profile(app, home, env, current):
    """Start at the handoff after quit. Never use a real profile or automate a user's window."""
    control = app / "data"
    pointer = control / "location.json"
    before = pointer.read_bytes()
    previous = json.loads(before)
    require(previous["root"] == str(current), "unexpected starting profile")
    exe = app / "opencode-desktop.exe"
    target = home.parent / "第二次迁移 测试" / "OpenCodeData"
    target.parent.mkdir()
    fixture = current / "share/opencode/fixture"
    fixture.mkdir()
    attachment = fixture / "附件 01.txt"
    attachment.write_bytes(b"keep both copies")
    db = fixture / "opencode-history.db"
    # Snapshot the main file and a committed WAL before closing the last connection.
    source = home / "snapshot.db"
    conn = sqlite3.connect(source)
    try:
        conn.execute("PRAGMA journal_mode=WAL")
        conn.execute("CREATE TABLE history(body TEXT)")
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        conn.execute("INSERT INTO history VALUES ('只在 WAL 中')")
        conn.commit()
        for suffix in ("", "-wal"):
            shutil.copyfile(str(source) + suffix, str(db) + suffix)
    finally:
        conn.close()
    original = {p: digest(p) for p in (db, db.with_name(db.name + "-wal"), attachment,
                                      current / "desktop/data/rune-opencode/opencode.sqlite")}

    def handoff():
        token = uuid.uuid4().hex
        # Use a short-lived process owned by this smoke run as the already-quit parent.
        parent = subprocess.Popen([exe, "--version"], env=env, cwd=home, stdout=subprocess.DEVNULL)
        require(parent.wait(timeout=40) == 0, "could not prepare migration parent")
        location = {"version": 1, "id": token, "root": str(target)}
        request = {"pid": parent.pid, "from": previous, "next": location}
        (control / f".move-{token}.json").write_text(json.dumps(request), encoding="utf-8")
        return {**env, "OPENCODE_MOVE_REQUEST": token}, location

    blocked, _ = handoff()
    with exclusive(current):
        startup_error(exe, home, blocked, "another client using the source")
    require(pointer.read_bytes() == before and not target.exists(), "busy profile was migrated")
    ready, expected = handoff()
    helper = subprocess.Popen([exe], cwd=home, env=ready)
    try:
        wait_dialog(helper, "migration", 180)
        require(json.loads(pointer.read_bytes()) == expected, "helper committed an unexpected location")
    finally:
        # Simulate a process loss before acknowledging the success dialog. The caller restarts
        # explicitly so it can supervise the new Desktop process and stop its local service.
        if helper.poll() is None:
            helper.terminate()
            helper.wait(timeout=15)
    require(all(digest(p) == value for p, value in original.items()), "original data changed")
    require(digest(target / attachment.relative_to(current)) == original[attachment], "missing attachment")
    copied = target / db.relative_to(current)
    require(copied.is_file(), "history database missing")
    conn = sqlite3.connect(copied)
    try:
        require(conn.execute("PRAGMA integrity_check").fetchall() == [("ok",)], "damaged history")
        require(conn.execute("SELECT body FROM history").fetchall() == [("只在 WAL 中",)], "lost WAL row")
    finally:
        conn.close()
    print("Packaged migration helper preserved the source, attachment and committed WAL history")
    return target
