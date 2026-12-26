"""Serve one fixed public question on loopback and emit monotonic nanoseconds only."""

from http.server import HTTPServer
from pathlib import Path
import sys
from threading import Lock
from time import CLOCK_UPTIME_RAW, clock_gettime_ns

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "loopback"))
from server import HOST, Handler
from wire import Reply

PORT = 18935
QUESTION = "在 5 × 5 方格中，每行每列各留一个空格。遍历所有空格排布，求用互不重叠的轴对齐矩形恰好覆盖其余格子所需的最少矩形数。"
ANSWER = ("【本机回放】共 $5!=120$ 种排列，最少 **7** 个矩形。"
          "一组从 1 编号的最优排列为 $(1,3,5,2,4)$。\n\nRS235DONE")


class OneShot(Handler):
    def allowed(self):
        return (self.command == "POST" and self.path == "/v1/chat/completions"
                and super().allowed())


class Replay:
    def __init__(self):
        self.times = None

    def prepare(self, protocol, headers, body):
        start = clock_gettime_ns(CLOCK_UPTIME_RAW)
        turns = body.get("messages")
        content = [QUESTION, [dict(type="text", text=QUESTION)]]
        valid = (body.get("model") == "rs-perf" and body.get("stream") is True and not body.get("tools")
                 and isinstance(turns, list) and len(turns) == 1
                 and isinstance(turns[0], dict) and turns[0].get("role") == "user"
                 and turns[0].get("content") in content)
        if not valid:
            return None, Reply("invalid", http=422), {}
        return start, Reply("answer", ANSWER), dict(usage=dict(input=64, output=40, cached=0, reasoning=3))

    def finish(self, start, sent):
        if sent and start is not None:
            self.times = start, clock_gettime_ns(CLOCK_UPTIME_RAW)


if __name__ == "__main__":
    with HTTPServer((HOST, PORT), OneShot) as server:
        server.lock = Lock()
        server.session = Replay()
        server.whole = True
        server.timeout = 90
        print(f"http://{HOST}:{PORT}/v1   rs-perf\n{QUESTION}", file=sys.stderr, flush=True)
        server.handle_request()
        if server.session.times is None:
            sys.exit("未收到单轮指定问题，或回放未完成。")
        print(*server.session.times, flush=True)
