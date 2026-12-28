"""Exercise storage bootstrap and the packaged migration helper on a disposable Windows ZIP."""

from contextlib import closing, contextmanager
import ctypes
from ctypes import wintypes
from functools import partial
from pathlib import Path
import json
import re
import shutil
import sqlite3
import subprocess
import time
import uuid

from verify import check_no_fallback, digest, require

kernel = ctypes.WinDLL("kernel32", use_last_error=True)
user = ctypes.WinDLL("user32", use_last_error=True)
kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD, wintypes.LPVOID,
                               wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
kernel.CreateFileW.restype = wintypes.HANDLE
kernel.CloseHandle.argtypes = [wintypes.HANDLE]
callback = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user.EnumWindows.argtypes = [callback, wintypes.LPARAM]
user.EnumChildWindows.argtypes = [wintypes.HWND, callback, wintypes.LPARAM]
user.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.GetWindowTextW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user.IsWindow.argtypes = [wintypes.HWND]
user.IsWindowVisible.argtypes = [wintypes.HWND]
user.IsWindowEnabled.argtypes = [wintypes.HWND]
user.GetDlgCtrlID.argtypes = [wintypes.HWND]
user.GetParent.argtypes = [wintypes.HWND]
user.GetParent.restype = wintypes.HWND
user.SetForegroundWindow.argtypes = [wintypes.HWND]
user.SendMessageTimeoutW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM,
                                    wintypes.UINT, wintypes.UINT, ctypes.POINTER(ctypes.c_size_t)]
user.SendMessageTimeoutW.restype = wintypes.LPARAM

IDOK = 1
IDCANCEL = 2
IDYES = 6
IDNO = 7
FIRST_RUN = "首次使用 OpenCode，是否在程序旁保存"
WM_GETTEXT = 0x000D
BM_CLICK = 0x00F5
SMTO_BLOCK_ABORT_IF_HUNG = 0x0003
STORAGE_ERROR = "数据目录不可用，已停止启动。"
MOVE_ERROR = "迁移未完成，未切换数据位置。旧数据已保留。"
MOVE_SUCCESS = "数据已迁移至 "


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


def window_info(window):
    pid = wintypes.DWORD()
    thread = user.GetWindowThreadProcessId(window, ctypes.byref(pid))
    name = ctypes.create_unicode_buffer(256)
    user.GetClassNameW(window, name, len(name))
    # Diagnostics must never include the dialog text or the paths in it.
    return {"hwnd": window, "pid": pid.value, "thread": thread, "class": name.value,
            "id": user.GetDlgCtrlID(window), "visible": bool(user.IsWindowVisible(window)),
            "enabled": bool(user.IsWindowEnabled(window))}


def dialog_diagnostics(child):
    windows = []

    @callback
    def inspect(window, _):
        info = window_info(window)
        if info["pid"] == child.pid:
            windows.append(info)
        return len(windows) < 32

    @callback
    def inspect_top(window, _):
        info = window_info(window)
        if info["pid"] == child.pid:
            windows.append(info)
            if len(windows) < 32:
                user.EnumChildWindows(window, inspect, 0)
        return len(windows) < 32

    user.EnumWindows(inspect_top, 0)
    return json.dumps({"pid": child.pid, "exit": child.poll(), "windows": windows})


def confirmation_button(dialog, pid, prefix, choice=None, *, failures=None):
    buttons = []
    matched = False

    @callback
    def inspect(window, _):
        nonlocal matched
        info = window_info(window)
        if user.GetParent(window) != dialog:
            return True
        if info["class"].lower() == "button":
            buttons.append(info)
            return True
        if matched or info["pid"] != pid or info["class"].lower() != "static" or not info["visible"]:
            return True
        # GetWindowTextW cannot read another process's controls. Ask only for the
        # fixed part of the message, before any storage path or OS error details.
        def start(limit):
            text = ctypes.create_unicode_buffer(limit + 1)
            copied = ctypes.c_size_t()
            sent = user.SendMessageTimeoutW(window, WM_GETTEXT, len(text), ctypes.addressof(text),
                                            SMTO_BLOCK_ABORT_IF_HUNG, 500, ctypes.byref(copied))
            return text.value if sent and copied.value == limit else ""

        matched = start(len(prefix)) == prefix
        if not matched and failures is not None and start(len(MOVE_ERROR)) == MOVE_ERROR:
            # Never log dialog text. Only consume the fixed diagnostic before local error details.
            code = "unclassified"
            for n in range(2, 10):
                tag = start(len(MOVE_ERROR) + 5 + n).removeprefix(MOVE_ERROR)
                if re.fullmatch(r" \[M-[A-Z]{2,9}\]", tag):
                    code = tag[2:-1]
                    break
            failures.append(code)
        return True

    user.EnumChildWindows(dialog, inspect, 0)
    if choice is not None:
        if (prefix != FIRST_RUN or not matched or len(buttons) != 3
                or {button["id"] for button in buttons} != {IDYES, IDNO, IDCANCEL}
                or not all(b["pid"] == pid and b["visible"] and b["enabled"] for b in buttons)):
            return None
        return next(button["hwnd"] for button in buttons if button["id"] == choice)
    # MessageBoxW(MB_OK) returns IDOK, but its only button on windows-2025 has
    # control ID 2. Count all buttons first so OK/Cancel and Retry/Cancel never qualify.
    if not matched or len(buttons) != 1:
        return None
    button = buttons[0]
    if button["pid"] == pid and button["id"] in (IDOK, IDCANCEL) and button["visible"] and button["enabled"]:
        return button["hwnd"]
    return None


def wait_dialog(child, case, timeout, *, prefix=STORAGE_ERROR, choice=None):
    ready = None
    failures = [] if prefix == MOVE_SUCCESS or prefix.startswith(MOVE_ERROR + " ") else None

    @callback
    def inspect(window, _):
        nonlocal ready
        info = window_info(window)
        if info["pid"] != child.pid or info["class"] != "#32770" or not info["visible"] or not info["enabled"]:
            return True
        name = ctypes.create_unicode_buffer(256)
        user.GetWindowTextW(window, name, len(name))
        if name.value != "OpenCode":
            return True
        # EnumWindows can see the dialog before MessageBoxW has created its controls.
        button = confirmation_button(window, child.pid, prefix, choice, failures=failures)
        if button:
            ready = (window, button)
        return ready is None

    deadline = time.monotonic() + timeout
    while child.poll() is None and time.monotonic() < deadline:
        user.EnumWindows(inspect, 0)
        if ready is not None:
            return ready
        if failures:
            raise SystemExit(f"{case}: unexpected migration failure ({failures[0]})")
        time.sleep(0.1)
    raise SystemExit(f"{case}: missing ready Desktop dialog with expected message and single OK button; "
                     f"{dialog_diagnostics(child)}")


def first_run(child, control, *, cancel=False):
    dialog, button = wait_dialog(child, "first run", 40, prefix=FIRST_RUN, choice=IDCANCEL if cancel else IDYES)
    for name in ("desktop", "state", "share", "config", "cache", "tmp", "profile.id", "location.json"):
        require(not (control / name).exists(), "data staged before first storage choice")
    user.SetForegroundWindow(dialog)
    require(user.SendMessageTimeoutW(button, BM_CLICK, 0, 0, SMTO_BLOCK_ABORT_IF_HUNG, 3000,
                                     ctypes.byref(ctypes.c_size_t())), "first storage choice failed")
    if cancel:
        require(child.wait(timeout=10) == 0 and not (control / "profile.id").exists(), "cancel selected a profile")


def cancel_first_run(app, home, env):
    child = subprocess.Popen([app / "opencode-desktop.exe"], cwd=home, env=env,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        first_run(child, app / "data", cancel=True)
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=15)


def confirm_error(child, case, timeout=40, *, prefix=STORAGE_ERROR):
    dialog, button = wait_dialog(child, case, timeout, prefix=prefix)
    # BM_CLICK lets the real Button generate BN_CLICKED. A hand-built WM_COMMAND
    # skips that path. Activate only this supervised process's dialog; never send keys.
    foreground = user.SetForegroundWindow(dialog)
    ctypes.set_last_error(0)
    delivered = user.SendMessageTimeoutW(button, BM_CLICK, 0, 0, SMTO_BLOCK_ABORT_IF_HUNG,
                                         3000, ctypes.byref(ctypes.c_size_t()))
    win_error = ctypes.get_last_error()
    if not delivered:
        raise SystemExit(f"{case}: BM_CLICK failed (Win32 error={win_error}); {dialog_diagnostics(child)}")
    try:
        exit_code = child.wait(timeout=10)
    except subprocess.TimeoutExpired:
        stage = "storage dialog remained open" if user.IsWindow(dialog) else "dialog closed but Desktop is still running"
        raise SystemExit(f"{case}: {stage} after BM_CLICK (foreground={bool(foreground)}); "
                         f"{dialog_diagnostics(child)}") from None
    require(exit_code == 1, f"{case}: expected a Desktop storage error and exit 1, got {exit_code}")


def startup_error(exe, cwd, env, case, *, prefix=STORAGE_ERROR):
    # --version still executes the real storage bootstrap, but cannot start a service on a regression.
    child = subprocess.Popen([exe, "--version"], cwd=cwd, env=env,
                             stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    try:
        confirm_error(child, case, prefix=prefix)
        check_no_fallback(cwd)
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=10)


def reject_storage(app, home, env, case, reason, **overrides):
    test_env = {**env, **overrides}
    result = subprocess.run([app / "opencode-cli.exe", "debug", "paths"], cwd=home, env=test_env,
                            capture_output=True, timeout=40)
    require(result.returncode == 1 and b"Cannot initialize OpenCode storage." in result.stderr
            and reason.encode() in result.stderr, f"{case}: CLI did not report the expected storage error")
    startup_error(app / "opencode-desktop.exe", home, test_env, case)
    require(not (app / "data/state/opencode/service.json").exists(), f"{case}: fell back to old storage")
    print("Rejected by CLI and Desktop:", case)


def simulate_location(app, home, env):
    reject = partial(reject_storage, app, home, env)
    control = app / "data"
    target = home.parent / "移动后 数据" / "OpenCodeData"
    identity = uuid.uuid4().hex
    pointer = control / "location.json"

    def point(root, token=identity):
        pointer.write_text(json.dumps({"version": 1, "root": str(root), "id": token}), encoding="utf-8")

    # Confirm both launches released the real migration lock before changing the pointer.
    with exclusive(control):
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
    # Emulate power loss either side of the atomic pointer replacement using only this ZIP.
    # An unpublished prepared pointer is evidence to resume the previous root, never to switch.
    active = json.loads(pointer.read_bytes())
    original = pointer.read_bytes()
    pending = control / "migration.pending"
    future = {"version": 1, "root": str(missing), "id": uuid.uuid4().hex}
    candidate = control / f".location-{future['id']}.tmp"
    candidate.write_bytes(json.dumps(future, ensure_ascii=False, separators=(",", ":")).encode())
    for journal in ({"from": active, "next": future}, {"from": None, "next": active}):
        pending.write_bytes(json.dumps(journal).encode())
        cli = subprocess.run([app / "opencode-cli.exe", "debug", "paths"], cwd=home, env=env,
                             capture_output=True, timeout=40)
        require(cli.returncode == 1 and b"migration is pending" in cli.stderr, "CLI bypassed pending migration")
        subprocess.run([app / "opencode-desktop.exe", "--version"], cwd=home, env=env,
                       capture_output=True, check=True, timeout=40)
        require(pointer.read_bytes() == original and not pending.exists() and not candidate.exists()
                and not missing.exists(), "recovery changed the authoritative profile")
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
    config.parent.mkdir(exist_ok=True)
    config.write_text(json.dumps({"env": {"OPENCODE_DB": str(existing / "old.db")}}), encoding="utf-8")
    startup_error(app / "opencode-desktop.exe", home, env, "existing saved database override")
    config.write_text(json.dumps({"env": {
        "XDG_STATE_HOME": str(home / "ignored/saved-state"),
        "XDG_DATA_HOME": str(home / "ignored/saved-data"),
        "OPENCODE_PORTABLE_HOME": str(home / "ignored/saved-home"),
    }}), encoding="utf-8")
    for required in (".opencode-db-required", ".opencode-desktop-required"):
        guard = target / required
        guard.touch()
        reject(f"missing database for {required}", "Missing storage database")
        guard.unlink()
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
    main = current / "share/opencode/opencode.db"
    require(main.is_file() and main.stat().st_size >= 100, "synthetic service database was not initialized")

    def handoff():
        token = uuid.uuid4().hex
        # Use a short-lived process owned by this smoke run as the already-quit parent.
        parent = subprocess.Popen([exe, "--version"], env=env, cwd=home, stdout=subprocess.DEVNULL)
        require(parent.wait(timeout=40) == 0, "could not prepare migration parent")
        location = {"version": 1, "id": token, "root": str(target)}
        request = {"pid": parent.pid, "from": previous, "next": location, "had_service_db": True}
        (control / f".move-{token}.json").write_text(json.dumps(request), encoding="utf-8")
        return {**env, "OPENCODE_MOVE_REQUEST": token}, location

    blocked, _ = handoff()
    with exclusive(current):
        startup_error(exe, home, blocked, "another client using the source", prefix=MOVE_ERROR + " [M-LOCK]")
    require(pointer.read_bytes() == before and not target.exists(), "busy profile was migrated")
    # In this stopped, disposable profile, hold the path constant and vary only
    # the VCS marker. A registered checkout must block copying even without .git.
    config = (current / "config/opencode").as_posix()
    project = "fixture-" + uuid.uuid4().hex
    checkout = current / "desktop/Documents/默认项目 测试"
    checkout.mkdir(parents=True)
    (checkout / ".git").mkdir()
    draft = checkout / "uncommitted.txt"
    draft.write_bytes(b"keep at original path")
    with closing(sqlite3.connect(main, timeout=0)) as conn:
        locations = [Path(row[0]) for row in conn.execute("SELECT worktree FROM project WHERE vcs IS NULL")]
        print("Non-VCS service locations before fixture: config =", Path(config) in locations,
              "documents =", any(checkout.parent in path.parents for path in locations))
        conn.execute("INSERT INTO project(id, worktree, vcs, sandboxes, time_created, time_updated) "
                     "VALUES (?, ?, 'git', '[]', 1, 1)", (project, config))
        conn.commit()
    tree, _ = handoff()
    startup_error(exe, home, tree, "registered Git checkout", prefix=MOVE_ERROR + " [M-TREE]")
    require(pointer.read_bytes() == before and not target.exists(), "registered checkout was migrated")
    with closing(sqlite3.connect(main, timeout=0)) as conn:
        conn.execute("UPDATE project SET vcs=NULL WHERE id=?", (project,))
        conn.execute("INSERT INTO worktree(project_id, directory, time_created) VALUES (?, ?, 1)",
                     (project, checkout.as_posix()))
        conn.commit()
    original = {p: digest(p) for p in (draft, main, db, db.with_name(db.name + "-wal"), attachment,
                                      current / "desktop/data/rune-opencode/opencode.sqlite")}
    # A truncated WAL is not a successful checkpoint, even if SQLite opens an older snapshot.
    wal = db.with_name(db.name + "-wal")
    full = wal.read_bytes()
    wal.write_bytes(full[:-1])
    broken, _ = handoff()
    startup_error(exe, home, broken, "incomplete WAL", prefix=MOVE_ERROR + " [M-WAL]")
    require(pointer.read_bytes() == before and not target.exists(), "damaged WAL was published")
    require(wal.read_bytes() == full[:-1], "source WAL was modified")
    wal.write_bytes(full)
    ready, expected = handoff()
    helper = subprocess.Popen([exe], cwd=home, env=ready)
    try:
        wait_dialog(helper, "migration", 180, prefix=MOVE_SUCCESS)
        require(json.loads(pointer.read_bytes()) == expected, "helper committed an unexpected location")
    finally:
        # Simulate a process loss before acknowledging the success dialog. The caller restarts
        # explicitly so it can supervise the new Desktop process and stop its local service.
        if helper.poll() is None:
            helper.terminate()
            helper.wait(timeout=15)
    require(all(digest(p) == value for p, value in original.items()), "original data changed")
    require(not (target / checkout.relative_to(current)).exists(), "copied the user's default checkout")
    with closing(sqlite3.connect((target / main.relative_to(current)).as_uri() + "?mode=ro", uri=True)) as conn:
        require(conn.execute("SELECT worktree, vcs FROM project WHERE id=?", (project,)).fetchone() == (config, None),
                "non-VCS project metadata changed during copy")
        require(conn.execute("SELECT directory FROM worktree WHERE project_id=?", (project,)).fetchall()
                == [(checkout.as_posix(),)], "registered checkout path changed during copy")
    require(digest(target / attachment.relative_to(current)) == original[attachment], "missing attachment")
    mapping = json.loads((target / "state/opencode/relocations.json").read_bytes())
    require(mapping["id"] == expected["id"] and Path(mapping["roots"][-1]["data"]) == current / "share/opencode",
            "relocation history missing")
    require((target / ".opencode-db-required").exists() and (target / ".opencode-desktop-required").exists(),
            "missing database safety markers")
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
