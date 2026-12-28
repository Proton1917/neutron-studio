"""127.0.0.1 only. Synthetic provider fixtures, never a live inference service."""

import argparse
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import threading
import time

from scenarios import SCENARIOS, Session
from wire import STREAMS, Pause, encode, frame

HOST = "127.0.0.1"
PORT = 18934
PATHS = {prefix + path: kind
         for prefix in ("", "/v1", "/api/v1")
         for path, kind in (("/chat/completions", "chat"), ("/responses", "responses"),
                            ("/messages", "messages"))}


class Server(ThreadingHTTPServer):
    def __init__(self, port, scenario="text", limit=None, whole=False):
        self.lock = threading.Lock()
        self.session = Session(scenario, limit=limit)
        self.whole = whole
        super().__init__((HOST, port), Handler)


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    disable_nagle_algorithm = True
    timeout = 15

    def log_message(self, *args):
        pass

    def headers_for(self, status, kind):
        self.close_connection = True
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Connection", "close")
        self.send_header("Cache-Control", "no-store")
        self.send_header("X-RS-Fixture", "synthetic")

    def json_reply(self, status, data):
        payload = encode(data).encode()
        self.headers_for(status, "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def fail(self, status):
        self.json_reply(status, dict(synthetic=True, error=dict(code="fixture_error", message="RS synthetic fixture")))

    def allowed(self):
        # Reject credential-bearing requests without reading, retaining or logging values.
        return (self.headers.get("Host") == f"{HOST}:{self.server.server_port}"
                and "Origin" not in self.headers
                and "Authorization" not in self.headers
                and "Proxy-Authorization" not in self.headers
                and "x-api-key" not in self.headers)

    def do_GET(self):
        if not self.allowed():
            return self.fail(403)
        if self.path != "/status":
            return self.fail(404)
        with self.server.lock:
            self.json_reply(200, self.server.session.status())

    def do_POST(self):
        if not self.allowed():
            return self.fail(403)
        if self.path not in PATHS and self.path != "/control":
            return self.fail(404)
        if self.headers.get_content_type() != "application/json":
            return self.fail(415)
        try:
            length = int(self.headers["Content-Length"])
            if not 0 < length <= 32 * 1024 * 1024:
                return self.fail(413)
            body = json.loads(self.rfile.read(length))
            if not isinstance(body, dict):
                return self.fail(400)
        except (TypeError, ValueError, RecursionError):
            return self.fail(400)

        with self.server.lock:
            session = self.server.session
            if self.path == "/control":
                scenario = body.get("scenario")
                limit = body.get("limit")
                if (scenario not in SCENARIOS or set(body) - {"scenario", "limit"}
                        or limit is not None and (type(limit) is not int or limit < 0)):
                    return self.fail(400)
                self.server.session = Session(scenario, session.generation + 1, limit)
                return self.json_reply(200, self.server.session.status())
            protocol = PATHS[self.path]
            event, reply, options = session.prepare(protocol, self.headers, body)
        del body

        sent = False
        try:
            if reply.http == 400 and reply.action == "expired":
                self.json_reply(400, dict(synthetic=True, error=dict(code="reasoning_deadline_exceeded")))
            elif reply.http != 200:
                self.fail(reply.http)
            else:
                self.stream(protocol, reply, options, event)
            sent = True
        except (ConnectionError, TimeoutError):
            pass
        finally:
            with self.server.lock:
                session.finish(event, sent)

    def chunk(self, data):
        self.wfile.write(f"{len(data):x}\r\n".encode() + data + b"\r\n")

    def stream(self, protocol, reply, options, event):
        if reply.action == "summary" and protocol == "chat":
            usage = event["usage"]
            receipt = dict(prompt_tokens=usage["input"], completion_tokens=usage["output"],
                           completion_tokens_details={"reasoning_tokens": usage["reasoning"]},
                           prompt_tokens_details={"cached_tokens": usage["cached"]})
            if "cost" in usage:
                receipt["cost"] = usage["cost"]
            return self.json_reply(200, dict(
                choices=[dict(index=0, message=dict(role="assistant", content=reply.text), finish_reason="stop")],
                usage=receipt))
        self.headers_for(200, "text/event-stream; charset=utf-8")
        frames = STREAMS[protocol](reply, **options)
        if reply.end == "error":
            frames = [frame("error", error=dict(type="rate_limit_error", code=429))]
        elif reply.end == "expired":
            frames = [frame("response.failed", response=dict(
                status="failed", error=dict(code="reasoning_deadline_exceeded")))]
        if self.server.whole and not reply.slow and reply.action not in ("drop", "compare"):
            data = b"".join(frames)
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        self.chunk(b": synthetic RS fixture\n\n")
        for data in frames:
            if isinstance(data, Pause):
                with self.server.lock:
                    event["phase"] = data.phase
                for _ in range(data.seconds * 4):
                    time.sleep(0.25)
                    self.chunk(b": waiting for manual stop\n\n")
            else:
                # Split UTF-8 code points inside SSE data, including tool arguments.
                first = next((i for i, b in enumerate(data) if b >= 128), None)
                if first is not None:
                    self.chunk(data[:first + 1])
                    time.sleep(0.005)
                    data = data[first + 1:]
                self.chunk(data)
        if reply.action == "drop":
            # Ending before the zero-length chunk makes this a transport interruption.
            time.sleep(0.05)
        else:
            self.chunk(b"")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("command", choices=("serve", "set", "status", "check"))
    parser.add_argument("scenario", choices=SCENARIOS, nargs="?")
    parser.add_argument("--port", type=int, default=PORT)
    parser.add_argument("--whole", action="store_true", help="Send non-slow SSE bodies in one write")
    parser.add_argument("--limit", type=int, help="Expected explicit output cap, 0 requires omission")
    parser.add_argument("--requests", type=int, help="Exact request count required by check")
    parser.add_argument("--actions", help="Comma-separated ordered actions required by check")
    args = parser.parse_args()
    if not ((0 if args.command == "serve" else 1) <= args.port <= 65535):
        parser.error("端口范围为 1 到 65535，启动服务时可用 0 自动分配")
    if args.limit is not None and (args.limit < 0 or args.command not in ("set", "serve")):
        parser.error("--limit 仅用于 serve 和 set，请指定非负整数")
    if args.whole and args.command != "serve":
        parser.error("--whole 仅用于 serve")
    if args.command == "set" and not args.scenario:
        parser.error("set 需要指定场景")
    if args.command == "status" and args.scenario:
        parser.error("status 不接受场景参数")
    if args.command != "check" and (args.requests is not None or args.actions is not None):
        parser.error("--requests 和 --actions 仅用于 check")
    if args.command == "check" and args.requests is None and not args.actions:
        parser.error("check 需要指定 --actions 或 --requests，以排除尚未完成的请求")
    if args.command == "serve":
        with Server(args.port, args.scenario or "text", args.limit, args.whole) as server:
            print(encode(dict(synthetic=True, endpoint=f"http://{HOST}:{server.server_port}/v1",
                              scenario=server.session.scenario)), flush=True)
            try:
                server.serve_forever()
            except KeyboardInterrupt:
                pass
        return
    connection = HTTPConnection(HOST, args.port, timeout=5)
    try:
        if args.command == "set":
            data = encode(dict(scenario=args.scenario, limit=args.limit))
            connection.request("POST", "/control", data, {"Content-Type": "application/json"})
        else:
            connection.request("GET", "/status")
        response = connection.getresponse()
        if response.getheader("X-RS-Fixture") != "synthetic" or response.status != 200:
            raise SystemExit("RS 合成服务未接受此请求。")
        status = json.loads(response.read())
    except OSError:
        raise SystemExit(f"无法连接 127.0.0.1:{args.port}，请检查合成服务和端口。")
    finally:
        connection.close()
    print(encode(status))
    if args.command == "check":
        if (status["failures"]
                or any(e["sent"] is None or not e["sent"] and e["action"] not in ("slow", "compare")
                       for e in status["events"])
                or args.scenario and status["scenario"] != args.scenario
                or args.requests is not None and status["requests"] != args.requests
                or args.actions and args.actions.split(",") != [e["action"] for e in status["events"]]):
            raise SystemExit(1)


if __name__ == "__main__":
    main()
