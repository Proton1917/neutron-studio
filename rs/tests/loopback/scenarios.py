"""State is per reset, local to this process. Never retain request bodies in reports."""

from collections import Counter
from pathlib import Path

import checks
from wire import Call, Reply, RENEWAL, encode, response_items

SCENARIOS = (
    "text", "rectangle", "tool", "refuse", "drop", "replay", "wrong", "thinking",
    "slow", "retry", "length", "branches", "astra", "deadline", "unsupported",
    "attachments", "parallel", "pro", "pro-drop", "mcp", "mcp-refuse", "mcp-slow", "error",
    "compressed", "deadline-http", "deadline-sse", "missing", "compare", "compare-mcp",
)
CODE = (Path(__file__).resolve().parent.parent / "rectangle.py").read_text(encoding="utf-8")
RESULT = "排列数 120，最少矩形数 7，排列 (1, 3, 5, 2, 4) 需要 7 个矩形"
REFUSED = "用户拒绝了工具调用，工具未执行。请勿重复请求。"
PREFIX = "【本地合成】方格大小为 $5\\times"
TAIL = " 5$。"
ANSWER = (PREFIX + TAIL + "已核对 Python 的输出。遍历全部 $5!=120$ 种排列后，"
          "最少需要 **7 个矩形**，从 1 编号的一组最优排列为 $(1,3,5,2,4)$。\n\n"
          "$$\\min_{\\pi\\in S_5} R(\\pi) = 7$$\n\n"
          + "\x60\x60\x60python\nprint(7)\n\x60\x60\x60")
TEXT = "【本地合成】流式正文，行内 $x^2=4$。\n\n$$\\sum_{i=1}^{5} i=15$$\n\n\x60\x60\x60python\nprint(15)\n\x60\x60\x60"


def continued(turns, expected):
    if len(turns) < 2 or turns[-2].get("role") != "assistant" or turns[-1].get("role") != "user":
        return False
    content = turns[-2].get("content")
    if isinstance(content, list):
        content = "".join(part.get("text", "") for part in content if part.get("type") in ("text", "output_text"))
    return content == expected


class Session:
    def __init__(self, scenario, generation=1, limit=None):
        self.scenario = scenario
        self.generation = generation
        self.limit = limit
        self.events = []
        self.rounds = []
        self.counts = Counter()
        self.failures = []
        self.usage = Counter()

    def status(self):
        return dict(synthetic=True, scenario=self.scenario, requests=len(self.events),
                    counts=self.counts, events=self.events, failures=self.failures,
                    usage=self.usage, expected_limit=self.limit)

    def prepare(self, protocol, headers, body):
        n = len(self.events) + 1
        serial = f"{self.generation}_{n}"
        event = dict(n=n, checks={}, sent=None)
        self.events.append(event)
        xai = False
        try:
            turns, names, xai = checks.inspect_request(protocol, headers, body, event, self.limit)
            persistent = "persistent" in body.get("reasoning", {}).get("experimental", {})
            if persistent or self.scenario in ("astra", "unsupported") or self.scenario.startswith("deadline"):
                checks.astra(event["checks"], protocol, body)
            reply = self.choose(event, body, turns, names, serial)
            if persistent and n == 1:
                reply.clock = True
        except (ValueError, TypeError, IndexError, KeyError, AttributeError, RecursionError):
            event["checks"]["shape"] = False
            reply = Reply("invalid", http=422)
        for name, passed in event["checks"].items():
            if not passed:
                self.failures.append(dict(n=n, check=name))
                reply = Reply("invalid", http=422)
        usage = dict(input=23 + 14 * (n - 1), output=11 + 7 * (n - 1), reasoning=3, cached=2)
        if protocol == "messages":
            usage["cacheWritten"] = 1
        if reply.http == 200 and reply.end not in ("drop", "error", "expired"):
            event["usage"] = usage
        elif protocol == "messages" and reply.end == "drop":
            event["usage"] = dict(usage, output=1, reasoning=0)
        event.update(action=reply.action, http=reply.http)
        self.counts[reply.action] += 1
        options = dict(usage=usage, serial=serial, xai=xai, router=event.get("router", False))
        return event, reply, options

    def finish(self, event, sent):
        event["sent"] = sent
        if "phase" in event:
            event["phase"] = "complete" if sent else "disconnected"
        if not sent:
            event.pop("usage", None)
            self.counts["disconnected"] += 1
        self.usage.update(event.get("usage", {}))

    def choose(self, event, body, turns, names, serial):
        case = self.scenario
        n = event["n"]
        ok = event["checks"]
        if case in ("compare", "compare-mcp"):
            from compare_flow import compare
            return compare(self, event, turns, names, serial)
        prior = self.events[0] if n > 1 else None
        pro = self.pro(ok, turns, names, serial) if case in ("pro", "pro-drop") else None
        if pro and pro.action == "summary":
            prior = next((item for item in self.events if item.get("action") == "summary"), None)
            ok["stream"] = body.get("stream") is False
            ok["include_usage"] = "stream_options" not in body
            ok["summary_prompt"] = len(turns) == 1 and turns[0].get("role") == "user"
            if self.limit is not None:
                ok["limit"] = event["limit"] == min(self.limit or 480, 480)
        if case not in ("parallel", "text") and prior:
            ok["route"] = all(event.get(k) == prior.get(k)
                              for k in ("protocol", "model", "router", "limit"))
        if pro:
            return pro
        if case == "unsupported":
            ok["once"] = n == 1
            return Reply("unsupported", http=422)
        if case == "deadline":
            if n == 1:
                reply = Reply("deadline", end="deadline", clock=True)
                self.expired = response_items(reply, serial)
                return reply
            ok["renewal"] = turns[-len(self.expired) - 1:] == self.expired + [RENEWAL]
            return Reply("answer", "【本地合成】已核对原始输出和 24 小时续期请求。", clock=True, renewed=True)
        if case == "attachments":
            checks.attachment_checks(ok, turns, event["protocol"])
            return Reply("answer", "【本地合成】已按顺序核对正文、文本文件、PNG 与 PDF。")
        if case == "branches":
            ok["no_branch_leak"] = "【本地合成】分支" not in encode(turns)
            return Reply("branch", f"【本地合成】分支 {n}，$x={n}$。")
        if case == "text":
            return Reply("answer", TEXT)
        if case == "error":
            return Reply("error", end="error")
        if case == "parallel":
            slow = body["model"] == "rs-slow" or (n == 1 and body["model"] != "rs-fast")
            return Reply("slow" if slow else "answer", f"【本地合成】并排回答 {n}。", slow=slow)
        if case == "compressed" and n == 2:
            event["compressed"] = "条历史记录摘录，仅作背景。" in encode(turns)
            ok["compressed"] = event["compressed"]
        if case in ("slow", "thinking", "retry", "length", "missing"):
            if n == 1:
                return {
                    "slow": Reply("slow", PREFIX, slow=True),
                    "thinking": Reply("thinking"),
                    "retry": Reply("retry", http=503),
                    "length": Reply("length", PREFIX, end="length"),
                    "missing": Reply("missing", PREFIX, end="drop"),
                }[case]
            ok["once"] = n == 2
            if case in ("slow", "length", "missing"):
                ok["prefix"] = continued(turns, PREFIX)
                return Reply("answer", TAIL + "已从断点续写。")
            return Reply("answer", TEXT)
        return self.tools(event, turns, names, serial)

    def tools(self, event, turns, names, serial):
        case = self.scenario
        n = event["n"]
        ok = event["checks"]
        mcp = case.startswith("mcp")
        refused = case in ("refuse", "mcp-refuse")
        if n == 1:
            name = "python_execute"
            args = {"code": CODE}
            if mcp:
                name = next((k for k in names if k.startswith("mcp_") and "_gcd_" in k), "")
                args = dict(a=108, b=72, delay=5 if case == "mcp-slow" else 0.1)
            ok["tool_offered"] = bool(name) and name in names
            reply = Reply("call", call=Call("call_" + serial, name, args), clock=case == "astra")
            self.rounds.append((serial, reply))
            return reply
        resume = case == "drop" and n == 3
        expired = case in ("deadline-http", "deadline-sse")
        followup = case == "tool" and n == 3
        ok["expected_round"] = n == 2 or n == 3 and (resume or expired or followup or case == "replay")
        result = REFUSED if refused else "36" if mcp else RESULT
        if followup:
            # Responses preserves both the reasoning and final message as separate output items.
            suffix = 3 if event["protocol"] == "responses" else 2
            ok["followup"] = continued(turns, ANSWER)
            checks.check_tool(event, turns, self.rounds, result, refused, suffix)
            return Reply("followup", "【本地合成】已核对上一轮工具结果和正文。")
        checks.check_tool(event, turns, self.rounds, result, refused, 2 if resume else int(expired and n == 3))
        if expired:
            if n == 2:
                return Reply("expired", end="expired", http=400 if case == "deadline-http" else 200)
            ok["renewal"] = turns[-1] == RENEWAL
            return Reply("answer", ANSWER, clock=True, renewed=True)
        if refused:
            return Reply("refused", "【本地合成】收到拒绝信息，本轮没有计算结果。")
        if n == 2 and case == "drop":
            return Reply("drop", PREFIX, end="drop")
        if n == 2 and case in ("replay", "wrong"):
            call = self.rounds[0][1].call
            if case == "wrong":
                call = Call(call.id, call.name, {"code": "print('同 ID 异参，禁止复用')"})
            reply = Reply(case, call=call)
            self.rounds.append((serial, reply))
            return reply
        if resume:
            ok["prefix"] = continued(turns, PREFIX)
            return Reply("answer", ANSWER[len(PREFIX):])
        return Reply("answer", "【本地合成】最大公约数为 36。" if mcp else ANSWER)

    def pro(self, ok, turns, names, serial):
        history = encode(turns)
        ok["no_python"] = "python_execute" not in names
        if "submit_candidate" in names:
            i = self.counts["path"] + self.counts["path_failed"] + 1
            ok["four_paths"] = i <= 4
            if i == 4:
                return Reply("path_failed", http=503)
            evidence = ["2 是素数", "2 是偶数", "2 构成反例"][i - 1]
            return Reply("path", call=Call("candidate_" + serial, "submit_candidate",
                         dict(answer="不成立", evidence=evidence, confidence="high")))
        ok["no_tools"] = not names
        if "请站在单一思考者" in history or "single thinking-progress section" in history:
            return Reply("summary", "**核对素数定义**\n\n【本地合成】核实 2 是否为反例。")
        ok["synthesis"] = "多路并行深度探索" in history or "synthesized record" in history
        ok["evidence"] = all(s in history for s in ("2 是素数", "2 是偶数", "2 构成反例"))
        prefix = "【本地合成】并非所有素数都是奇数，"
        tail = "因为 2 是偶素数。"
        if self.scenario == "pro-drop":
            if not self.counts["drop"]:
                return Reply("drop", prefix, end="drop")
            ok["prefix"] = continued(turns, prefix)
            return Reply("synthesis", tail)
        return Reply("synthesis", prefix + tail)
