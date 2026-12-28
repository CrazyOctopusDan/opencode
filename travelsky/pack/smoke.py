"""Run an extracted Rune desktop away from the checkout and probe its private service."""

import base64
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.parse

from enterprise import check_session, request, synthetic
from verify import check_no_fallback, digest, require


def log_tail(stream, home):
    size = stream.seek(0, os.SEEK_END)
    stream.seek(max(0, size - 8193))
    tail = stream.read(8193)
    # A truncated first line may have lost the field name that identifies a secret.
    if len(tail) > 8192:
        tail = tail.partition(b"\n")[2]
    text = tail.decode("utf-8", errors="replace").replace(str(home), "<profile>")
    # Keep credentials and Actions workflow commands out of the failure output.
    lines = [line for line in text.splitlines()
             if not re.search(r"password|passwd|authorization|cookie|token|secret|api.?key|credential|"
                              r"\b(?:basic|bearer)\s|^\s*::|##\[", line, re.I)]
    clean = re.sub(r"(?:https?|wss?)://\S+", "<url>", "\n".join(lines), flags=re.I)
    return clean.encode("utf-8")[-8192:].decode("utf-8", errors="ignore")


def probe(file, version, *, signed_in=False):
    info = json.loads(file.read_text(encoding="utf-8"))
    url = urllib.parse.urlsplit(info["url"])
    require(url.hostname in ("127.0.0.1", "localhost", "::1"), "expected loopback")
    require(info.get("password"), "local service has no password")
    auth = base64.b64encode(("opencode:" + info["password"]).encode()).decode()
    conn = http.client.HTTPConnection(url.hostname, url.port, timeout=3)
    try:
        conn.request("GET", "/api/info", headers={"Authorization": "Basic " + auth})
        response = conn.getresponse()
        if response.status != 200:
            return False
        body = json.load(response)
        require(body["pid"] == info["pid"] and body["version"] == version, "wrong service")
        status = "/api/experimental/travelsky/status"
        conn.request("GET", status)
        response = conn.getresponse()
        require(response.status == 401, "service accepted an anonymous request")
        response.read()
        # On restart let Rune perform the slow refresh first, without warming its cache.
        if not signed_in:
            state = request(file, "status")
            require(state["enabled"] is True and state["authenticated"] is False, "expected signed-out enterprise state")
        return True
    finally:
        conn.close()


def environment(home, win):
    env = {k: v for k, v in os.environ.items() if not k.upper().startswith(("XDG_", "OPENCODE_", "RUNE_", "BUN_"))}
    temp = home / "tmp"
    temp.mkdir()
    env.update(HOME=str(home), USERPROFILE=str(home), TEMP=str(temp), TMP=str(temp), TMPDIR=str(temp),
               RUNE_CPU_FIRST="only", RUNE_CREDENTIALS="memory")
    if win:
        system = Path(env["SYSTEMROOT"])
        env.update(PATH=os.pathsep.join([str(system / "System32"), str(system)]),
                   HOMEDRIVE=home.drive, HOMEPATH=str(home)[len(home.drive):],
                   APPDATA=str(home / "Roaming"), LOCALAPPDATA=str(home / "Local"))
        for key in ("APPDATA", "LOCALAPPDATA"):
            Path(env[key]).mkdir()
        # Old, empty overrides must not pull any managed directory away from the selected root.
        stale = home / "ignored"
        for name in ("XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_STATE_HOME", "XDG_CACHE_HOME",
                     "OPENCODE_DB", "OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "OPENCODE_TEST_HOME",
                     "OPENCODE_PORTABLE_ROOT", "RUNE_DIRS_ROOT", "BUN_TMPDIR", "BUN_INSTALL_CACHE_DIR",
                     "NPM_CONFIG_CACHE"):
            env[name] = str(stale / name)
    else:
        runtime = home / "runtime"
        runtime.mkdir(mode=0o700)
        env.update(PATH="/usr/bin:/bin", RUNE_UNIX_BACKEND="x11", RUNE_DIRS_ROOT=str(home / "desktop"),
                   XDG_STATE_HOME=str(home / "state"),
                   XDG_CONFIG_HOME=str(home / "config"), XDG_DATA_HOME=str(home / "share"),
                   XDG_CACHE_HOME=str(home / "cache"), XDG_RUNTIME_DIR=str(runtime), SHELL="/bin/sh")
        # This entry point runs under Xvfb. Do not select an inherited Wayland session.
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("WAYLAND_SOCKET", None)
    return env


def output(program, home, env, *args):
    return subprocess.check_output([program, *args], cwd=home, env=env, timeout=40,
                                   encoding="utf-8", stderr=subprocess.PIPE).strip()


def check_paths(cli, home, env, data):
    lines = output(cli, home, env, "debug", "paths").splitlines()
    paths = dict(line.split(None, 1) for line in lines if line.strip())
    for key, path in (("data", "share/opencode"), ("config", "config/opencode"), ("cache", "cache/opencode"),
                      ("state", "state/opencode"), ("tmp", "tmp/opencode"), ("db", "share/opencode/opencode.db")):
        require(key in paths and Path(paths[key]).resolve() == (data / path).resolve(), f"unexpected CLI {key} root")
    check_no_fallback(home)


def desktop_marks(desktop):
    for log in desktop.rglob("launch-marks.log"):
        try:
            yield {parts[1] for line in log.read_text(encoding="utf-8").splitlines()
                   if len(parts := line.split()) >= 2 and parts[0] == "launch-mark"}
        except (OSError, UnicodeDecodeError):
            continue


def desktop_input_ready(desktop, *, signed_in=False):
    gate = "travelsky.signed-in" if signed_in else "travelsky.form.visible"
    return any({"frame.first.presented", "input.ready", gate} <= seen for seen in desktop_marks(desktop))


def smoke(app, home, env, data, version, *, check_ui=False, company=None, signed_in=False):
    win = sys.platform == "win32"
    exe = app / ("opencode-desktop.exe" if win else "bin/opencode")
    cli = app / ("opencode-cli.exe" if win else "share/opencode/opencode-cli")
    desktop = data / "desktop"
    registration = data / "state/opencode/service.json"
    require(not registration.exists(), "unexpected existing registration")
    fresh = win and not (app / "data/profile.id").exists()
    argv = [exe]
    if check_ui:
        require(not any(desktop.rglob("launch-marks.log")), "UI smoke requires fresh launch markers")
        if win:
            # Use the default Windows renderer for the first ZIP launch. Xvfb stays CPU-only.
            env = {key: value for key, value in env.items() if key != "RUNE_CPU_FIRST"}
        argv.append("--launch-marks")
    launch_log = tempfile.TemporaryFile(dir=env["TMP"])
    child = subprocess.Popen(argv, cwd=home, env=env, stdout=launch_log, stderr=subprocess.STDOUT)
    try:
        if fresh:
            from windows_storage import first_run
            first_run(child, app / "data")
        deadline = time.monotonic() + 120
        service_ready = False
        while time.monotonic() < deadline:
            require(child.poll() is None, f"Desktop exited with {child.returncode}")
            if not service_ready:
                try:
                    service_ready = probe(registration, version, signed_in=signed_in)
                except (OSError, json.JSONDecodeError, http.client.HTTPException):
                    pass
            if service_ready and (not check_ui or desktop_input_ready(desktop, signed_in=signed_in)):
                break
            time.sleep(0.5)
        else:
            if not service_ready:
                raise SystemExit("Desktop did not register a healthy bundled service")
            raise SystemExit("Desktop service is healthy but Rune did not reach the expected login state")
        if check_ui:
            print("Windows default UI" if win else "Linux X11 CPU renderer",
                  "reported first frame, input ready and",
                  "signed-in gate" if signed_in else "visible username, password and login controls")
        for program, expected in [(exe, f"opencode-rune {version} (stable)"), (cli, f"opencode v{version}")]:
            require(output(program, home, env, "--version") == expected, f"wrong version from {program.name}")
        staged = list(desktop.rglob("cli/*/" + cli.name))
        require(len(staged) == 1 and digest(staged[0]) == digest(cli), "wrong staged CLI")
        if win:
            require(digest(staged[0].with_name("vcruntime140.dll")) == digest(app / "vcruntime140.dll"),
                    "wrong staged VC runtime")
            check_paths(cli, home, env, data)
            for name in ("desktop", "share", "state", "config", "cache", "tmp"):
                folder = data / name
                require(folder.is_dir() and folder.resolve() == folder, f"redirected or missing {name}")
            if data != app / "data":
                require(not (app / "data/state/opencode/service.json").exists(), "service returned to old root")
        require((data / "share/opencode").is_dir(), "unexpected service data root")
        info = json.loads(registration.read_text(encoding="utf-8"))
        if win and company is not None:
            require(urllib.parse.urlsplit(info["url"]).port != 0x70DE, "used the occupied Windows default port")
            # Launch a real contender against an active portable registration.
            output(cli, home, env, "serve", "--service")
            require(json.loads(registration.read_bytes())["pid"] == info["pid"], "duplicate service replaced the owner")
        require(output(cli, home, env, "service", "status") == info["url"], "CLI and Desktop found different services")
        require(child.poll() is None, "Desktop exited after startup")
        print("Desktop started with the matching CLI and authenticated local service")
        if company is not None:
            check_session(company, registration, signed_in=signed_in)
    except (SystemExit, Exception):
        print("Desktop startup diagnostics:", json.dumps({
            "pid": child.pid, "exit": child.poll(), "registration": registration.exists(),
            "staged_cli_count": len(list(desktop.rglob("cli/*/" + cli.name))),
            "display": bool(env.get("DISPLAY")), "wayland": bool(env.get("WAYLAND_DISPLAY")),
            "ui": [sorted(seen & {"frame.first.presented", "input.ready", "server.answered", "server.failed",
                                    "travelsky.form.visible", "travelsky.signed-in", "travelsky.retry.visible"})
                   for seen in desktop_marks(desktop)],
            "runtime_dir": bool(env.get("XDG_RUNTIME_DIR")),
            "cpu_first": env.get("RUNE_CPU_FIRST"),
        }), file=sys.stderr)
        print(log_tail(launch_log, home), file=sys.stderr)
        raise
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=15)
        launch_log.close()
        if registration.exists():
            if win:
                check_paths(cli, home, env, data)
            output(cli, home, env, "service", "stop")
        require(output(cli, home, env, "service", "status") == "stopped", "test service still running")


def check_drive(folder, system):
    require(folder.is_absolute() and re.fullmatch(r"[a-zA-Z]:", folder.drive)
            and folder.drive.casefold() not in ("c:", system.drive.casefold()),
            "Windows portable smoke requires an extraction on a non-system drive")


def main(source, standalone=None):
    version = json.loads((Path(__file__).resolve().parents[2] / "package.json").read_text())["version"]
    win = sys.platform == "win32"
    if win:
        system = Path(os.environ["SYSTEMROOT"])
        check_drive(source, system)
        if standalone:
            check_drive(standalone, system)
    # On Windows the default TEMP is commonly C: even when Actions checks out on D:.
    # Keep the copied app, isolated profile and its TEMP on the archive's drive.
    with tempfile.TemporaryDirectory(dir=source.parent if win else None) as tmp:
        work = Path(tmp).resolve()
        home = work / "测试 profile"
        home.mkdir()
        env = environment(home, win)
        if not win:
            smoke(source, home, env, home, version, check_ui=True)
            return

        from windows_storage import cancel_first_run, move_profile, reject_storage, simulate_location

        require({file.name for file in (source / "data").iterdir()} == {"README.txt"}, "use a fresh ZIP extraction")
        # Exercise missing bootstrap before first use. Windows can deny renaming a used profile tree.
        app = shutil.copytree(source, work / "解压 verification" / "win-unpacked",
                              ignore=lambda folder, _: {"data"} if Path(folder) == source else set())
        reject_storage(app, home, env, "missing portable bootstrap", "ENOENT")
        require(not (app / "data").exists(), "missing portable bootstrap was silently recreated")
        shutil.copytree(source / "data", app / "data")
        cancel_first_run(app, home, env)
        if standalone:
            check_paths(standalone / "opencode.exe", home, env, standalone / "data")
        with synthetic() as company, socket.socket() as occupied:
            # Neither Desktop nor CLI should touch this unrelated port with a local credential.
            try:
                occupied.bind(("127.0.0.1", 0x70DE))
                occupied.listen()
                listening = True
            except OSError as error:
                if error.winerror not in (10048, 10013):
                    raise
                listening = False
                print("Windows default port already in use or excluded")
            # An inherited proxy must not intercept Desktop's private service or the loopback fixture.
            isolated = {**env, "OPENCODE_TEMPO_ENV": "test", "OPENCODE_TEMPO_BASE_URL": company.url,
                        "HTTP_PROXY": "http://127.0.0.1:1", "HTTPS_PROXY": "http://127.0.0.1:1", "NO_PROXY": ""}
            smoke(app, home, isolated, app / "data", version, check_ui=True, company=company)
            for log in (app / "data/desktop").rglob("launch-marks.log"):
                log.rename(log.with_suffix(".first"))
            company.mode = "slow"
            company.calls = 0
            smoke(app, home, isolated, app / "data", version, check_ui=True, company=company, signed_in=True)
            if listening:
                occupied.setblocking(False)
                try:
                    unexpected, _ = occupied.accept()
                except BlockingIOError:
                    pass
                else:
                    unexpected.close()
                    raise SystemExit("unexpected connection to unrelated port during first launch or restart")
            print("Occupied Windows default port, authenticated registration and single service verified")
        target = simulate_location(app, home, env)
        if standalone:
            output(standalone / "opencode.exe", home, env, "storage", "link", str(app / "data"))
            check_paths(standalone / "opencode.exe", home, env, target)
        with synthetic() as company:
            isolated = {**env, "OPENCODE_TEMPO_ENV": "test", "OPENCODE_TEMPO_BASE_URL": company.url}
            smoke(app, home, isolated, target, version, check_ui=True, company=company)
            for log in (target / "desktop").rglob("launch-marks.log"):
                log.rename(log.with_suffix(".before-move"))
            moved = move_profile(app, home, isolated, target)
            if standalone:
                check_paths(standalone / "opencode.exe", home, env, moved)
                output(standalone / "opencode.exe", home, env, "storage", "unlink")
                check_paths(standalone / "opencode.exe", home, env, standalone / "data")
            print("Windows storage: restart with the migrated login and history")
            company.mode = "slow"
            company.calls = 0
            smoke(app, home, isolated, moved, version, check_ui=True, company=company, signed_in=True)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None)
