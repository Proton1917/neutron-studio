"""Synthetic SSE frames for the RS loopback acceptance server."""

import json
import time
from dataclasses import dataclass
from typing import Optional

THOUGHT = "【本地合成】检查条件与计算结果。"
SIGNATURE = "synthetic-signature"
DETAILS = [
    {"type": "reasoning.text", "index": 0, "text": THOUGHT},
    {"type": "reasoning.encrypted", "index": 1, "data": "synthetic-router"},
]
PERSISTENT = {"experimental": {"persistent": {"deadline": "24h"}}}
RENEWAL = {"type": "configuration_update", "reasoning": PERSISTENT}


def encode(data):
    return json.dumps(data, ensure_ascii=False, separators=(",", ":"))


@dataclass
class Call:
    id: str
    name: str
    args: dict


@dataclass
class Reply:
    action: str
    text: str = ""
    call: Optional[Call] = None
    end: str = "stop"
    slow: bool = False
    http: int = 200
    clock: bool = False
    renewed: bool = False
    thought: str = THOUGHT
    tail: str = ""


@dataclass
class Pause:
    phase: str
    seconds: int


def frame(event="", **data):
    prefix = ""
    if event:
        prefix = f"event: {event}\n"
        data["type"] = event
    return f"{prefix}data: {encode(data)}\n\n".encode()


def pieces(value):
    for i in range(0, len(value), 17):
        yield value[i:i + 17]


def body_parts(reply):
    if reply.slow:
        # Let the client display thinking first, then save a complete stoppable prefix.
        time.sleep(0.25)
        yield reply.text
    else:
        yield from pieces(reply.text)


def chat(reply, usage, router=False, **_):
    def chunk(delta, reason=None):
        return frame(choices=[dict(index=0, delta=delta, finish_reason=reason)])

    yield chunk({"role": "assistant"})
    yield chunk({"reasoning_details": DETAILS} if router else {"reasoning_content": reply.thought})
    if reply.action == "compare":
        yield Pause("thinking", 8)
        yield chunk(dict(content=reply.text))
        yield Pause("partial", 15)
        yield chunk(dict(content=reply.tail))
    call = reply.call
    if call:
        func = dict(name=call.name, arguments="")
        yield chunk(dict(tool_calls=[dict(index=0, id=call.id, type="function", function=func)]))
        for piece in pieces(encode(call.args)):
            yield chunk(dict(tool_calls=[dict(index=0, function=dict(arguments=piece))]))
    if reply.action != "compare":
        for piece in body_parts(reply):
            yield chunk(dict(content=piece))
    if reply.end == "drop":
        return
    if reply.slow:
        yield Pause("partial", 30)
    yield chunk({}, "tool_calls" if call else reply.end)
    yield frame(choices=[], usage=dict(
        prompt_tokens=usage["input"], completion_tokens=usage["output"],
        prompt_tokens_details=dict(cached_tokens=usage["cached"]),
        completion_tokens_details=dict(reasoning_tokens=usage["reasoning"])))
    yield b"data: [DONE]\n\n"


def messages(reply, usage, **_):
    yield frame("message_start", message=dict(
        id="msg_synthetic", type="message", role="assistant", content=[],
        usage=dict(input_tokens=usage["input"] - usage["cached"] - 1,
                   cache_read_input_tokens=usage["cached"], cache_creation_input_tokens=1,
                   output_tokens=1)))
    yield frame("content_block_start", index=0, content_block=dict(type="thinking", thinking=""))
    yield frame("content_block_delta", index=0, delta=dict(type="thinking_delta", thinking=THOUGHT))
    for part in pieces(SIGNATURE):
        yield frame("content_block_delta", index=0, delta=dict(type="signature_delta", signature=part))
    yield frame("content_block_stop", index=0)
    call = reply.call
    if call:
        yield frame("content_block_start", index=1, content_block=dict(
            type="tool_use", id=call.id, name=call.name, input={}))
        for part in pieces(encode(call.args)):
            yield frame("content_block_delta", index=1, delta=dict(type="input_json_delta", partial_json=part))
    elif reply.text:
        yield frame("content_block_start", index=1, content_block=dict(type="text", text=""))
        for part in body_parts(reply):
            yield frame("content_block_delta", index=1, delta=dict(type="text_delta", text=part))
    if reply.end == "drop":
        return
    if reply.slow:
        yield Pause("partial", 30)
    if call or reply.text:
        yield frame("content_block_stop", index=1)
    reason = "max_tokens" if reply.end == "length" else "tool_use" if call else "end_turn"
    yield frame("message_delta", delta=dict(stop_reason=reason, stop_sequence=None),
                usage=dict(output_tokens=usage["output"],
                           output_tokens_details=dict(thinking_tokens=usage["reasoning"])))
    yield frame("message_stop")


def response_items(reply, serial):
    items = []
    if reply.clock:
        expired = reply.end == "deadline"
        if expired:
            deadline = now = "2001-01-01T00:00:00Z"
        elif reply.renewed:
            deadline, now = "2099-01-02T00:00:00Z", "2099-01-01T00:00:00Z"
        else:
            deadline, now = "2099-01-01T00:00:00Z", "2098-12-31T00:00:00Z"
        items += [
            dict(type="reasoning_deadline", id=f"rd_{serial}", deadline=deadline, reason="activated"),
            dict(type="current_time_reminder", id=f"ctr_{serial}", current_time=now),
            dict(type="clock_call", id=f"cc_{serial}", call_id=f"clock_{serial}"),
            dict(type="clock_call_output", id=f"cco_{serial}", call_id=f"clock_{serial}", output=now),
        ]
    items.append(dict(type="reasoning", id=f"rs_{serial}", encrypted_content=f"synthetic_{serial}",
                      summary=[dict(type="summary_text", text=THOUGHT)]))
    call = reply.call
    if call:
        items.append(dict(type="function_call", id=f"fc_{serial}", status="completed",
                          name=call.name, call_id=call.id, arguments=encode(call.args)))
    elif reply.text:
        items.append(dict(type="message", id=f"msg_{serial}", role="assistant", status="completed",
                          content=[dict(type="output_text", text=reply.text, annotations=[])]))
    return items


def responses(reply, usage, serial, xai=False, **_):
    items = response_items(reply, serial)
    yield frame("response.created", response=dict(id=f"resp_{serial}", status="in_progress"))
    for i, item in enumerate(items):
        kind = item["type"]
        if kind == "function_call":
            yield frame("response.output_item.added", output_index=i,
                        item=dict(item, status="in_progress", arguments=""))
            for part in pieces(item["arguments"]):
                yield frame("response.function_call_arguments.delta", output_index=i,
                            item_id=item["id"], delta=part)
        elif kind in ("message", "reasoning"):
            text = kind == "message"
            section = "content" if text else "summary"
            delta = "output_text" if text else "reasoning_summary_text"
            yield frame("response.output_item.added", output_index=i, item=dict(item, **{section: []}))
            for part in body_parts(reply) if text else pieces(THOUGHT):
                yield frame(
                    f"response.{delta}.delta", output_index=i, item_id=item["id"],
                    delta=part, **{f"{section}_index": 0})
            if text and reply.end == "drop":
                return
            if text and reply.slow:
                yield Pause("partial", 30)
        yield frame("response.output_item.done", output_index=i, item=item)
    reason = {"deadline": "reasoning_deadline_exceeded", "length": "max_output_tokens"}.get(reply.end)
    status = "incomplete" if reason else "completed"
    values = dict(input_tokens=usage["input"],
                  output_tokens=usage["output"] - (usage["reasoning"] if xai else 0),
                  total_tokens=usage["input"] + usage["output"],
                  input_tokens_details=dict(cached_tokens=usage["cached"]),
                  output_tokens_details=dict(reasoning_tokens=usage["reasoning"]))
    yield frame(f"response.{status}", response=dict(
        id=f"resp_{serial}", output=items, usage=values, status=status,
        incomplete_details=dict(reason=reason) if reason else None))


STREAMS = {"chat": chat, "messages": messages, "responses": responses}
