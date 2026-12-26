"""两端共用的 stdio 服务。只记录公开 gcd 调用，跨独立的发现、执行进程计数。"""

import argparse
import json
import os
from pathlib import Path
import runpy
import sys

ROOT = Path(__file__).resolve().parents[4]
EVIDENCE = ROOT / ".context/rs-notes/compare"
ARGS = dict(a=108, b=72, delay=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--audit", choices=["old", "rs"], required=True)
    path = EVIDENCE / (parser.parse_args().audit + "-gcd.jsonl")
    if path.resolve() != path or path.exists() and path.stat().st_nlink != 1:
        raise SystemExit("计数文件不能经过链接。")
    fixture = runpy.run_path(str(ROOT / "rs/tests/compare/fixtures/mcp-math.py"))

    def audit(event, **data):
        with path.open("a", encoding="utf-8") as output:
            print(json.dumps(dict(pid=os.getpid(), ppid=os.getppid(), event=event, **data)), file=output)

    def send(message):
        if method == "tools/call" and "result" in message:
            audit("completed", result=int(message["result"]["content"][0]["text"]))
        fixture["send"](message)

    for line in sys.stdin:
        request = json.loads(line)
        method = request["method"]
        if method == "tools/list":
            audit("discover")
        if method == "tools/call":
            params = request["params"]
            if params["name"] != "gcd" or params["arguments"] != ARGS:
                audit("invalid")
                raise SystemExit("仅允许指定的公开整数。")
            audit("call", **params["arguments"])
        fixture["dispatch"](request, send)


if __name__ == "__main__":
    main()
