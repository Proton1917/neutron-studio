"""Check request wire data. Return only allowlisted metadata and named booleans."""

import base64
from pathlib import Path

from wire import DETAILS, PERSISTENT, SIGNATURE, THOUGHT, encode, response_items

FLASH = "deepseek/deepseek-v4.1-flash-1214"
ASTRA = ("gpt-6.3-astra", "openai/gpt-6.3-astra")
KNOWN = (FLASH, *ASTRA, "deepseek-flash", "grok-4.7", "claude-sonnet-5-5", "rs-slow", "rs-fast", "rs-compare")
ROUTER = {
    "HTTP-Referer": "https://github.com/Proton1917/neutron-studio",
    "X-Title": "Neutron Studio",
    "X-OpenRouter-Title": "Neutron Studio",
    "X-OpenRouter-App-Visibility": "hidden",
}
ROOT = Path(__file__).resolve().parents[3]
PNG = ROOT / "build/icons/128x128.png"
PDF = ROOT / "rs/tests/compare/fixtures/03.pdf"


def inspect_request(protocol, headers, body, event, limit):
    checks = event["checks"]
    model = body["model"]
    turns = body["input" if protocol == "responses" else "messages"]
    if not isinstance(turns, list) or not turns or not isinstance(model, str) or not model:
        raise ValueError("Invalid model or turns")
    tools = [t.get("function", t) for t in body.get("tools", [])]
    names = [t["name"] for t in tools if t.get("type") != "clock"]
    router = bool(headers.get("X-OpenRouter-Title")) or model in (FLASH, ASTRA[1])
    xai = model.startswith("grok-")
    checks["stream"] = body.get("stream") is True
    checks["user"] = any(t.get("role") == "user" for t in turns)
    if router:
        checks["attribution"] = all(headers.get(k) == v for k, v in ROUTER.items())
    if protocol == "chat":
        checks["include_usage"] = body.get("stream_options", {}).get("include_usage") is True
    elif protocol == "messages":
        checks["version"] = headers.get("anthropic-version") == "2023-06-01"
    elif protocol == "responses":
        checks["stateless"] = (body.get("store") is False and "previous_response_id" not in body
                               and "conversation" not in body)
        if xai:
            checks["encrypted_requested"] = "reasoning.encrypted_content" in body.get("include", [])
    if model in KNOWN:
        expected = ("messages" if model.startswith("claude-") else "responses" if xai or model == ASTRA[0]
                    else "chat" if model in (FLASH, "deepseek-flash") else protocol)
        checks["endpoint"] = protocol == expected
    if "provider" in body:
        checks["provider"] = router and isinstance(body["provider"], dict)
        event["fallback_disabled"] = body["provider"].get("allow_fallbacks") is False
        event["pinned_deepseek"] = body["provider"].get("only") == ["DeepSeek"]
    caps = [body[key] for key in ("max_tokens", "max_completion_tokens", "max_output_tokens") if key in body]
    checks["single_limit"] = len(caps) <= 1 and all(type(n) is int and n > 0 for n in caps)
    if limit is not None:
        checks["limit"] = caps == ([limit] if limit else [])
    event.update(protocol=protocol, model=model if model in KNOWN else "other",
                 router=router, limit=caps[0] if caps and checks["single_limit"] else None,
                 tools=len(names), turns=len(turns))
    return turns, names, xai


def astra(checks, protocol, body):
    checks["astra"] = body["model"] in ASTRA and protocol == "responses"
    checks["persistent"] = body.get("reasoning") == dict(PERSISTENT, summary="auto")
    checks["no_pro_or_effort"] = not any(
        k in body or k in body.get("reasoning", {})
        for k in ("mode", "effort", "pro", "reasoning_effort", "reasoning_mode", "temperature"))
    checks["clock"] = body.get("tools", []).count({"type": "clock"}) == 1
    checks["encrypted_requested"] = "reasoning.encrypted_content" in body.get("include", [])


def tool_round(protocol, router, reply, serial, result, failed, compressed):
    call = reply.call
    if protocol == "responses":
        return response_items(reply, serial) + [
            dict(type="function_call_output", call_id=call.id, output=result)]
    if protocol == "messages":
        thinking = [] if compressed else [dict(type="thinking", thinking=THOUGHT, signature=SIGNATURE)]
        return [
            dict(role="assistant", content=thinking + [
                dict(type="tool_use", id=call.id, name=call.name, input=call.args)]),
            dict(role="user", content=[
                dict(type="tool_result", tool_use_id=call.id, content=result, is_error=failed)]),
        ]
    function = dict(name=call.name, arguments=encode(call.args))
    reasoning = {"reasoning_details": DETAILS} if router else {"reasoning_content": THOUGHT}
    return [
        dict(role="assistant", content="", **reasoning, tool_calls=[
            dict(type="function", id=call.id, function=function)]),
        dict(role="tool", tool_call_id=call.id, content=result),
    ]


def check_tool(event, turns, rounds, result, failed, suffix=0):
    expected = []
    for serial, reply in rounds:
        expected.extend(tool_round(event["protocol"], event["router"], reply, serial, result, failed,
                                   event.get("compressed", False)))
    end = len(turns) - suffix
    actual = turns[max(0, end - len(expected)):end]
    event["checks"]["raw_call_and_result"] = actual == expected
    event["checks"]["result"] = bool(actual) and actual[-1] == expected[-1]
    event["checks"]["call_count"] = encode(turns).count(f'"{rounds[0][1].call.id}"') == 2 * len(rounds)


def attachment_checks(checks, turns, protocol):
    text = "核对附件顺序和内容"
    data = "01.txt\n甲行\n乙行\n"
    checks["files_available"] = PNG.is_file() and PDF.is_file()
    if not checks["files_available"]:
        return
    png, pdf = [base64.b64encode(file.read_bytes()).decode() for file in (PNG, PDF)]
    image_url = "data:image/png;base64," + png
    file_data = "data:application/pdf;base64," + pdf
    if protocol == "messages":
        image = dict(type="image", source=dict(type="base64", media_type="image/png", data=png))
        document = dict(type="document", source=dict(type="base64", media_type="application/pdf", data=pdf))
    elif protocol == "responses":
        image = dict(type="input_image", image_url=image_url)
        document = dict(type="input_file", filename="03.pdf", file_data=file_data)
    else:
        image = dict(type="image_url", image_url=dict(url=image_url))
        document = dict(type="file", file=dict(filename="03.pdf", file_data=file_data))
    kind = "input_text" if protocol == "responses" else "text"
    expected = [dict(type=kind, text=text), dict(type=kind, text=data), image, document]
    parts = turns[-1]["content"]
    checks["order"] = turns[-1].get("role") == "user" and parts == expected
    for name, part in zip(("prompt", "text", "png", "pdf"), expected):
        checks[name] = isinstance(parts, list) and part in parts
