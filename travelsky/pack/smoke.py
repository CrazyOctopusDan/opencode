"""Run an extracted Rune desktop away from the checkout and probe its private service."""

import base64
import http.client
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.parse

from verify import digest, require


def probe(file, version):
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
        conn.request("GET", status, headers={"Authorization": "Basic " + auth})
        response = conn.getresponse()
        require(response.status == 200, "enterprise status failed")
        state = json.load(response)["data"]
        require(state["enabled"] and not state["authenticated"], "expected signed-out enterprise state")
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
                     "OPENCODE_PORTABLE_ROOT", "RUNE_DIRS_ROOT"):
            env[name] = str(stale / name)
    else:
        env.update(PATH="/usr/bin:/bin", RUNE_DIRS_ROOT=str(home / "desktop"), XDG_STATE_HOME=str(home / "state"),
                   XDG_CONFIG_HOME=str(home / "config"), XDG_DATA_HOME=str(home / "share"),
                   XDG_CACHE_HOME=str(home / "cache"), SHELL="/bin/sh")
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
    require(not (home / "ignored").exists(), "an inherited data path was used")
    require(not (home / "Local/OpenCode-Sapphire").exists(), "ZIP used installed storage")


def desktop_input_ready(desktop):
    required = {"frame.first.presented", "input.ready"}
    for log in desktop.rglob("launch-marks.log"):
        try:
            seen = {parts[1] for line in log.read_text(encoding="utf-8").splitlines()
                    if len(parts := line.split()) >= 2 and parts[0] == "launch-mark"}
        except (OSError, UnicodeDecodeError):
            continue
        if required <= seen:
            return True
    return False


def smoke(app, home, env, data, version, *, check_default_ui=False):
    win = sys.platform == "win32"
    exe = app / ("opencode-desktop.exe" if win else "bin/opencode")
    cli = app / ("opencode-cli.exe" if win else "share/opencode/opencode-cli")
    desktop = data / "desktop"
    registration = data / "state/opencode/service.json"
    require(not registration.exists(), "unexpected existing registration")
    for program, expected in [(exe, f"opencode-rune {version} (stable)"), (cli, f"opencode v{version}")]:
        require(output(program, home, env, "--version") == expected, f"wrong version from {program.name}")
    if win:
        check_paths(cli, home, env, data)
    argv = [exe]
    if check_default_ui:
        # Run the fresh ZIP like an ordinary launch, not in the CPU-only storage test mode.
        require(not any(desktop.rglob("launch-marks.log")), "UI smoke requires fresh launch markers")
        env = {key: value for key, value in env.items() if key != "RUNE_CPU_FIRST"}
        argv.append("--launch-marks")
    child = subprocess.Popen(argv, cwd=home, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 120
        service_ready = False
        while time.monotonic() < deadline:
            require(child.poll() is None, f"Desktop exited with {child.returncode}")
            if not service_ready:
                try:
                    service_ready = probe(registration, version)
                except (OSError, json.JSONDecodeError, http.client.HTTPException):
                    pass
            if service_ready and (not check_default_ui or desktop_input_ready(desktop)):
                break
            time.sleep(0.5)
        else:
            if not service_ready:
                raise SystemExit("Desktop did not register a healthy bundled service")
            raise SystemExit("Desktop service is healthy but default UI did not present an input-ready frame")
        if check_default_ui:
            print("Windows default UI reported first-frame and input-ready markers (not a visual check)")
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
        require(output(cli, home, env, "service", "status") == info["url"], "CLI and Desktop found different services")
        require(child.poll() is None, "Desktop exited after startup")
        print("Desktop started with the matching CLI and authenticated local service")
    finally:
        if child.poll() is None:
            child.terminate()
            child.wait(timeout=15)
        if registration.exists():
            if win:
                check_paths(cli, home, env, data)
            output(cli, home, env, "service", "stop")
        require(output(cli, home, env, "service", "status") == "stopped", "test service still running")


def main(source, standalone=None):
    version = json.loads((Path(__file__).resolve().parents[2] / "package.json").read_text())["version"]
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        home = work / "测试 profile"
        home.mkdir()
        win = sys.platform == "win32"
        env = environment(home, win)
        if not win:
            smoke(source, home, env, home, version)
            return

        from windows_storage import move_profile, simulate_location

        require({file.name for file in (source / "data").iterdir()} == {"README.txt"}, "use a fresh ZIP extraction")
        app = shutil.copytree(source, work / "解压 verification" / "win-unpacked")
        if standalone:
            check_paths(standalone / "opencode.exe", home, env, standalone / "data")
        smoke(app, home, env, app / "data", version, check_default_ui=True)
        target = simulate_location(app, home, env)
        if standalone:
            shared = {**env, "OPENCODE_PORTABLE_HOME": str(app / "data")}
            check_paths(standalone / "opencode.exe", home, shared, target)
        smoke(app, home, env, target, version)
        moved = move_profile(app, home, env, target)
        if standalone:
            check_paths(standalone / "opencode.exe", home, shared, moved)
        print("Windows storage: restart after running the packaged migration helper")
        smoke(app, home, env, moved, version)


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve(), Path(sys.argv[2]).resolve() if len(sys.argv) > 2 else None)
