"""本机协作 Pro 对照。路由先给出进度，再给出候选，让两次摘要分开抵达。"""

import time

from scenarios import Session
from server import Handler
from wire import Call, Reply, chat, encode, frame

QUESTION = "每个素数都是奇数吗？"
FIRST = "**核对素数定义**：素数恰有两个正因数。正在检查唯一的偶素数 $2$。"
SECOND = "**核实偶数反例**\n\n$2$ 的正因数是 $1$ 和 $2$，它符合素数的定义。"
ANSWER = "并非所有素数都是奇数。$2$ 是偶数，且恰有两个正因数，构成反例。"
FLASH = "deepseek/deepseek-v4.1-flash-1214"


class Stage(Session):
    def __init__(self):
        super().__init__("pro-stages")

    def prepare(self, protocol, headers, body):
        turns = body["messages"]
        raw = encode(turns)
        tools = [t["function"]["name"] for t in body.get("tools", [])]
        number = len(self.events) + 1
        if "submit_candidate" in tools:
            action = "path"
        elif len(turns) == 1 and ("请站在单一思考者" in raw or "single thinking-progress section" in raw):
            action = "summary"
        elif "多路并行深度探索" in raw or "synthesized record" in raw:
            action = "synthesis"
        else:
            action = "unexpected"
        seq = self.counts[action] + 1
        self.counts[action] = seq
        event = {
            "n": number,
            "action": action,
            "seq": seq,
            "stream": body.get("stream", False),
            "sent": None,
            "tools": len(tools),
            "modelMatches": body["model"] == FLASH,
            "limit": body.get("max_tokens", body.get("max_completion_tokens")),
            "turns": len(turns),
            "reasoning": body.get("reasoning", {}).get("effort"),
            "question": QUESTION in raw,
            "previousTitle": "核对素数定义" in raw,
        }
        self.events.append(event)
        if (
            protocol != "chat"
            or not event["modelMatches"]
            or seq > {"path": 4, "summary": 2, "synthesis": 1}.get(action, 0)
        ):
            self.failures.append(number)
            return event, Reply("invalid", http=422), {}
        if action == "path":
            reply = Reply(
                action,
                call=Call(
                    f"candidate_{number}",
                    "submit_candidate",
                    {"answer": "不成立", "evidence": "2 是偶素数", "confidence": "high"},
                ),
            )
        elif action == "summary":
            reply = Reply(action, FIRST if seq == 1 else SECOND, thought="")
        else:
            reply = Reply(action, ANSWER, thought="")
        event["usage"] = {"input": 23, "output": 13, "cached": 0, "reasoning": 0 if action == "summary" else 5}
        return event, reply, {"usage": event["usage"]}


class StageHandler(Handler):
    def stream(self, protocol, reply, options, event):
        if not event["stream"]:
            if event["action"] != "summary":
                return self.fail(422)
            return self.json_reply(
                200,
                {
                    "id": "stage",
                    "model": FLASH,
                    "object": "chat.completion",
                    "created": 0,
                    "choices": [
                        {
                            "index": 0,
                            "message": {"role": "assistant", "content": reply.text},
                            "finish_reason": "stop",
                        }
                    ],
                    "usage": {"prompt_tokens": 23, "completion_tokens": 13, "total_tokens": 36},
                },
            )
        self.headers_for(200, "text/event-stream; charset=utf-8")
        self.send_header("Transfer-Encoding", "chunked")
        self.end_headers()
        for index, data in enumerate(chat(reply, **options)):
            self.chunk(data)
            if index == 1 and reply.action == "path":
                time.sleep(9)
                self.chunk(
                    frame(
                        choices=[
                            {
                                "index": 0,
                                "delta": {"reasoning_content": "核实反例的因数。"},
                                "finish_reason": None,
                            }
                        ]
                    )
                )
            if index == 1 and reply.action == "synthesis":
                time.sleep(1)
        self.wfile.write(b"0\r\n\r\n")


def check_stages(answer, wire):
    events = wire["events"]
    actions = [event["action"] for event in events]
    if actions != ["path"] * 4 + ["summary", "summary", "synthesis"] or not all(e["sent"] for e in events):
        raise ValueError("四路探索、两段进度和最终正文的回放次序不符")
    for event in events[4:6]:
        if event["stream"]:
            raise ValueError("阶段摘要应当使用非流式请求")
        if (event["limit"], event["tools"], event["turns"], event["reasoning"]) != (480, 0, 1, "none"):
            raise ValueError("快速模型的请求配置有误")
    if not events[5]["previousTitle"] or any(not e["question"] for e in events):
        raise ValueError("后续阶段缺少问题或上一段标题")
    expected = FIRST.replace("**：", "**\n\n") + "\n\n" + SECOND
    if answer["segments"] != [{"kind": "thinking", "text": expected}, {"kind": "text", "text": ANSWER}]:
        raise ValueError("两段公开摘要与正文未保存为独立的两个块")
    if answer["pro"].get("thinkingTokens") != {"count": 25, "estimated": False}:
        raise ValueError("最终推理用量未按回执显示")
    [clock] = answer["timings"]["thinking"]
    if not 2800 <= clock["durationMs"] <= 6500 or clock["startedAt"] is not None:
        raise ValueError("应从第六秒首次出现摘要计至第十秒正文开始")
