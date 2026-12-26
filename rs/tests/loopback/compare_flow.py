"""Shared timing and public inputs for the two isolated desktop clients."""

import json
from pathlib import Path
import re
import sys

from wire import Call, Reply

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "compare/fixtures"))
try:
    from sample import ANSWER, QUESTION, THINKING
finally:
    sys.path.pop(0)

GCD_QUESTION = "请用工具计算 108 和 72 的最大公约数。"
PREFIX, TAIL = ANSWER.split("R(\\pi)", 1)
PREFIX, TAIL = "【本地合成】" + PREFIX + "R(", "\\pi)" + TAIL
OLD_DENIAL = "The user doesn't want to proceed with this tool use. The tool use was rejected (it did not run)."


def text(turn):
    parts = turn.get("content")
    if isinstance(parts, list):
        return "".join(p["text"] for p in parts if p["type"] == "text")
    return parts or ""


def compare(session, event, turns, names, serial):
    ok = event["checks"]
    ok["chat"] = event["protocol"] == "chat" and event["model"] == "rs-compare" and not event["router"]
    # Only this cross-client exercise allows SDKs that omit the stream usage option.
    event["usage_requested"] = ok.pop("include_usage", False)
    mcp = session.scenario == "compare-mcp"
    question = GCD_QUESTION if mcp else QUESTION
    users = [text(t) for t in turns if t.get("role") == "user"]
    ok["question"] = bool(users) and users[0] == question
    assistants = [t for t in turns if t.get("role") == "assistant"]
    if not mcp:
        if assistants:
            ok["prefix"] = len(assistants) == 1 and text(assistants[0]) == PREFIX
            return Reply("answer", TAIL)
        ok["new_topic"] = len(users) == 1
        return Reply("compare", PREFIX, thought="【本地合成】" + THINKING, tail=TAIL)

    if not session.rounds:
        aliases = [n for n in names if re.search(r"(^|[-_])gcd($|[-_])", n, re.I)]
        ok["gcd"] = len(aliases) == 1
        ok["new_topic"] = not assistants and len(users) == 1
        if not ok["gcd"]:
            return Reply("invalid", http=422)
        call = Call("call_" + serial, aliases[0], dict(a=108, b=72, delay=5))
        reply = Reply("call", call=call)
        session.rounds.append((serial, reply))
        return reply
    call = session.rounds[0][1].call
    ok["once"] = event["n"] == 2
    calls = [c for turn in assistants for c in turn.get("tool_calls", [])]
    ok["call"] = (len(calls) == 1 and calls[0]["id"] == call.id
                  and calls[0]["function"]["name"] == call.name
                  and json.loads(calls[0]["function"]["arguments"]) == call.args)
    result = turns[-1]
    ok["id"] = result.get("role") == "tool" and result.get("tool_call_id") == call.id
    value = text(result).strip()
    denied = value.startswith(("用户拒绝了工具调用，工具未执行。", OLD_DENIAL, "Tool execution denied"))
    ok["result"] = value == "36" or denied
    if denied:
        return Reply("refused", "【本地合成】收到拒绝信息，本轮没有计算结果。")
    return Reply("answer", "【本地合成】最大公约数为 36。")
