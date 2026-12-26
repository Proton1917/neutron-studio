"""两版界面共用的离线 stdio 服务。--slow-read 让资源读取耗时 5 秒。"""

import json
from pathlib import Path
import runpy
import sys
import time

service = runpy.run_path(str(Path(__file__).resolve().parents[3] / "core/src/mcp/math_service.py"))
extra = {
    "ping": {},
    "prompts/list": {"prompts": []},
    "resources/templates/list": {"resourceTemplates": []},
    # 比较同一份模型可用目录，分页和 app-only 工具另由协议用例覆盖。
    "tools/list": {"tools": [service["GCD"]]},
}


def send(message):
    print(json.dumps(message, ensure_ascii=False), flush=True)


def dispatch(request, send):
    method = request["method"]
    if method in extra:
        send({"jsonrpc": "2.0", "id": request["id"], "result": extra[method]})
    else:
        if method == "resources/read" and "--slow-read" in sys.argv:
            time.sleep(5)
        service["dispatch"](request, send)


if __name__ == "__main__":
    for line in sys.stdin:
        dispatch(json.loads(line), send)
