"""Loopback-only company service and sidecar client for an isolated portable profile."""

import base64
from contextlib import contextmanager
from http.client import HTTPConnection, HTTPException
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import threading
import time
from urllib.parse import urlsplit

from verify import require


class Company(ThreadingHTTPServer):
    mode = "reject"
    calls = 0

    def handle_error(self, request, client_address):
        # Never dump request details or exceptions to Actions logs.
        pass


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        mode = self.server.mode
        if self.headers.get("Authorization"):
            return self.send_error(403)
        if self.path == "/ai/data/api/auth/login":
            if (body.get("username") != "smoke-user" or body.get("plugin") != "OpenCode"
                    or not re.fullmatch(r"[0-9a-fA-F]{191,}", body.get("enPasswd", ""))
                    or "password" in body or self.headers.get("Cookie")):
                return self.send_error(400)
            if mode == "reject":
                return self.reply({"success": False, "message": "synthetic rejection"})
            return self.reply({"success": True, "data": {"token": "smoke-session"}})
        if self.path != "/ai/data/api/llm/list":
            return self.send_error(404)
        if body != {"plugin": "open-code"} or self.headers.get("Cookie") != "crowd.token_key=smoke-session":
            return self.send_error(403)
        self.server.calls += 1
        if mode == "offline":
            self.close_connection = True
            return
        if mode == "expired":
            return self.reply({"success": False, "code": 401, "message": "token校验失败，失败原因：过期"})
        if mode == "malformed":
            return self.reply(b"not JSON")
        if mode == "slow":
            time.sleep(8)
        self.reply({"success": True, "data": [{"provider": "synthetic", "model": "smoke",
                                              "apiBase": self.server.url + "/v1", "apiKey": "smoke-model"}]})

    def reply(self, data):
        raw = data if isinstance(data, bytes) else json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)


@contextmanager
def synthetic():
    with Company(("127.0.0.1", 0), Handler) as fake:
        fake.url = f"http://127.0.0.1:{fake.server_port}"
        worker = threading.Thread(target=fake.serve_forever, daemon=True)
        worker.start()
        try:
            yield fake
        finally:
            fake.shutdown()
            worker.join()


def request(registration: Path, action: str, *, expect=200):
    require(action in ("status", "login", "logout"), "unexpected company action")
    try:
        info = json.loads(registration.read_bytes())
        url = urlsplit(info["url"])
        require(url.scheme == "http" and url.hostname in ("127.0.0.1", "::1", "localhost")
                and url.port and url.username is None and url.path in ("", "/") and not url.query and not url.fragment,
                "expected local sidecar origin")
        require(isinstance(info["password"], str) and info["password"], "missing sidecar password")
        auth = base64.b64encode(("opencode:" + info["password"]).encode()).decode()
        headers = {"Authorization": "Basic " + auth}
        body = None
        if action == "login":
            headers["Content-Type"] = "application/json"
            body = json.dumps({"username": "smoke-user", "password": "synthetic-only"})
        # Use numeric addresses and a direct connection, without proxy or redirect handling.
        conn = HTTPConnection("::1" if url.hostname == "::1" else "127.0.0.1", url.port, timeout=25)
        try:
            conn.request("GET" if action == "status" else "POST", "/api/experimental/travelsky/" + action,
                         body=body, headers=headers)
            response = conn.getresponse()
            require(response.status == expect, f"company {action}: expected HTTP {expect}, got {response.status}")
            return json.load(response)["data"] if expect == 200 else None
        finally:
            conn.close()
    except (OSError, HTTPException, ValueError, TypeError, KeyError, AttributeError):
        raise SystemExit(f"company {action}: invalid registration, transport or response") from None


def check_session(company, registration, *, signed_in):
    if not signed_in:
        require(company.calls == 0, "unexpected model request before login")
        request(registration, "login", expect=400)
        require(request(registration, "status")["authenticated"] is False, "failed login granted access")
        company.mode = "ok"
        require(request(registration, "login")["authenticated"] is True, "retry failed")
        print("Synthetic company login rejected, then accepted on retry")
        return

    require(company.calls > 0, "missing model check on restart")
    company.mode = "offline"
    state = request(registration, "status")
    require(state["authenticated"] is True and state.get("message"), "outage discarded an unexpired login")
    company.mode = "malformed"
    state = request(registration, "status")
    require(state["authenticated"] is True and state.get("message"), "malformed model response misclassified")
    company.mode = "ok"
    state = request(registration, "status")
    require(state["authenticated"] is True and not state.get("message"), "model refresh did not recover")
    company.mode = "expired"
    require(request(registration, "status")["authenticated"] is False, "expired session still authorized")
    company.mode = "ok"
    require(request(registration, "status")["authenticated"] is False, "expired session returned")
    require(request(registration, "login")["authenticated"] is True, "relogin failed")
    require(request(registration, "logout")["authenticated"] is False, "logout failed")
    print("Restart, slow refresh, offline, malformed response, recovery, expiry, relogin and logout passed")
