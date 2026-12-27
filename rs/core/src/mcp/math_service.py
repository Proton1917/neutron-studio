"""Local MCP interoperability tests. Run with --http for a loopback endpoint, else stdio."""
import json
import math
import sys
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

GCD = {
    "name": "gcd",
    "description": "计算两个整数的最大公约数。",
    "inputSchema": {
        "type": "object",
        "properties": {
            "a": {"type": "integer"}, "b": {"type": "integer"},
            "delay": {"type": "number", "minimum": 0},
        },
        "required": ["a", "b"],
    },
}
STATS = {"uri": "math://stats", "name": "运算次数", "mimeType": "application/json"}
counts = {"calls": 0, "cancelled": 0, "completed": 0}
pending = {}
lock = threading.Lock()
sessions = set()


def encode(data):
    return json.dumps(data, ensure_ascii=False).encode()


def dispatch(request, send):
    method = request["method"]
    params = request.get("params", {})
    if method == "notifications/cancelled":
        with lock:
            event = pending.get(params["requestId"])
            if event is not None:
                counts["cancelled"] += 1
                event.set()
    if "id" not in request:
        return
    rid = request["id"]
    reply = {"id": rid, "jsonrpc": "2.0"}
    if method == "initialize":
        reply["result"] = {
            "protocolVersion": params["protocolVersion"],
            "serverInfo": {"name": "math", "version": "1.0.0"},
            "capabilities": {"tools": {}, "resources": {}},
        }
    elif method == "tools/list":
        if params.get("cursor") == "page2":
            reply["result"] = {"tools": [GCD]}
        else:
            hidden = dict(GCD, name="private", _meta={"ui": {"visibility": ["app"]}})
            reply["result"] = {"tools": [hidden], "nextCursor": "page2"}
    elif method == "resources/list":
        reply["result"] = {"resources": [STATS]}
    elif method == "resources/read" and params.get("uri") == STATS["uri"]:
        with lock:
            reply["result"] = {"contents": [dict(STATS, text=json.dumps(counts))]}
    elif method == "tools/call" and params["name"] == "gcd":
        event = threading.Event()
        with lock:
            counts["calls"] += 1
            pending[rid] = event
        try:
            args = params["arguments"]
            progress = params.get("_meta", {}).get("progressToken")
            if progress is not None:
                send({"jsonrpc": "2.0", "method": "notifications/progress", "params": {
                    "progressToken": progress, "progress": 1, "total": 2, "message": "求公约数",
                }})
            if event.wait(args.get("delay", 0)):
                return
            value = math.gcd(args["a"], args["b"])
            reply["result"] = {"content": [{"type": "text", "text": str(value)}]}
            with lock:
                counts["completed"] += 1
        except (KeyError, TypeError):
            reply["result"] = {"content": [{"type": "text", "text": "需要两个整数"}], "isError": True}
        finally:
            with lock:
                del pending[rid]
    else:
        reply["error"] = {"code": -32601, "message": "Unknown method"}
    send(reply)


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        self.send_error(405)

    def session_id(self):
        if self.headers.get("MCP-Protocol-Version") == "2025-06-18":
            return self.headers.get("MCP-Session-Id")

    def do_DELETE(self):
        with lock:
            sid = self.session_id()
            if sid not in sessions:
                return self.send_error(400)
            sessions.remove(sid)
            counts["closed"] += 1
        self.send_response(204)
        self.end_headers()

    def do_POST(self):
        if "--check-headers" in sys.argv:
            if (self.headers.get("HTTP-Referer") != "https://github.com/Proton1917/neutron-studio"
                    or self.headers.get("X-Title") != "Neutron Studio"
                    or self.headers.get("X-Example") != "public example"):
                return self.send_error(400)
        request = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if self.path.endswith("/session"):
            if request["method"] == "initialize":
                with lock:
                    counts.setdefault("closed", 0)
                    counts["opened"] = counts.get("opened", 0) + 1
                    sid = "math-" + str(counts["opened"])
                    sessions.add(sid)
                request["params"]["protocolVersion"] = "2025-06-18"
                self.send_response(200)
                self.send_header("MCP-Session-Id", sid)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                return dispatch(request, lambda data: self.wfile.write(encode(data)))
            if self.session_id() not in sessions:
                return self.send_error(400)
            if self.path.endswith("/reject/session") and request["method"] == "notifications/initialized":
                return self.send_error(403)
        if request["method"] == "resources/read" and self.path.endswith("/slow-read"):
            event = threading.Event()
            with lock:
                pending[request["id"]] = event
                counts["reading"] = 1
            stopped = event.wait(5)
            with lock:
                del pending[request["id"]]
                counts["reading"] = 0
            if stopped:
                return
        if "id" not in request:
            dispatch(request, None)
            self.send_response(202)
            self.end_headers()
        elif request["method"] == "tools/call" and self.path.endswith("/json"):
            # A server may choose application/json and withhold headers until the tool finishes.
            output = []
            dispatch(request, lambda data: output.append(data) if "id" in data else None)
            if output:
                self.send_response(200)
                self.send_header("Content-Type", "application/json")
                self.end_headers()
                self.wfile.write(encode(output[0]))
        elif request["method"] == "tools/call":
            self.send_response(200)
            self.send_header("Content-Type", "text/event-stream")
            self.end_headers()
            dispatch(request, lambda data: self.wfile.write(b"event: message\ndata: " + encode(data) + b"\n\n"))
        else:
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.end_headers()
            dispatch(request, lambda data: self.wfile.write(encode(data)))


def audited_stdio(folder):
    """Record only the public gcd exercise inside a dedicated hidden WebView profile."""
    import os
    from pathlib import Path
    import re
    import stat

    profile = Path(folder)
    if (profile.resolve() != profile or profile.parent != Path(__file__).resolve().parents[4] / ".context"
            or not re.fullmatch(r"renderer-probe-mcp-[0-9a-f]{32}", profile.name)):
        raise SystemExit("Expected an isolated MCP profile")
    path = profile / "gcd.jsonl"

    def record(event, **fields):
        fd = os.open(path, os.O_WRONLY | os.O_NOFOLLOW | os.O_CREAT | os.O_APPEND | os.O_NONBLOCK, 0o600)
        with os.fdopen(fd, "a") as stream:
            info = os.fstat(fd)
            if info.st_nlink != 1 or not stat.S_ISREG(info.st_mode):
                raise SystemExit("Expected a regular audit file")
            print(json.dumps(dict(event=event, pid=os.getpid(), ppid=os.getppid(), **fields)), file=stream)

    def emit(message):
        if method == "tools/call":
            if message.get("method") == "notifications/progress":
                record("progress", value=message["params"]["progress"], total=message["params"]["total"])
            elif "result" in message:
                record("completed", result=int(message["result"]["content"][0]["text"]))
        print(encode(message).decode(), flush=True)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "tools/list" and not request.get("params", {}).get("cursor"):
            record("discover")
        if method == "tools/call":
            params = request["params"]
            if params.get("name") != "gcd" or params.get("arguments") != dict(a=108, b=72, delay=5):
                record("invalid")
                raise SystemExit("Only the public gcd exercise is allowed")
            record("call", **params["arguments"])
        dispatch(request, emit)


if __name__ == "__main__":
    if "--http" in sys.argv:
        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            print("http://127.0.0.1:%d/mcp" % server.server_port, flush=True)
            server.serve_forever()
    elif len(sys.argv) == 3 and sys.argv[1] == "--audit":
        audited_stdio(sys.argv[2])
    else:
        for line in sys.stdin:
            dispatch(json.loads(line), lambda data: print(encode(data).decode(), flush=True))
