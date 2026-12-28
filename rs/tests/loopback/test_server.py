"""Exercise the synthetic service over TCP, independently of the app and external providers."""

import base64
from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection, IncompleteRead
import json
from pathlib import Path
import subprocess
import sys
import threading
import time
import unittest

from checks import PDF, PNG, ROUTER
from server import HOST, Server

CHAT = "/v1/chat/completions"
RESPONSES = "/v1/responses"
MESSAGES = "/v1/messages"
SCRIPT = Path(__file__).resolve().parent.parent / "rectangle.py"
PYTHON = {"type": "function", "name": "python_execute"}
USER = {"role": "user", "content": "公开合成测试，请核对矩形。"}
CONTINUE = {"role": "user", "content": "继续"}
REJECT = "用户拒绝了工具调用，工具未执行。请勿重复请求。"


def chat(model="deepseek/deepseek-v4.1-flash-1214", names=("python_execute",)):
    return dict(model=model, stream=True, stream_options=dict(include_usage=True),
                max_tokens=393216, messages=[USER],
                tools=[dict(type="function", function=dict(name=name)) for name in names])


def astra(model="gpt-6.3-astra"):
    return dict(model=model, stream=True, store=False, input=[USER],
                tools=[PYTHON, dict(type="clock")], include=["reasoning.encrypted_content"],
                reasoning=dict(summary="auto", experimental=dict(persistent=dict(deadline="24h"))))


def chat_text(events):
    return "".join(e["choices"][0]["delta"].get("content", "") for e in events if e.get("choices"))


def tool_history(events, result):
    deltas = [e["choices"][0]["delta"] for e in events if e.get("choices")]
    calls = [d["tool_calls"][0] for d in deltas if "tool_calls" in d]
    func = dict(name=calls[0]["function"]["name"],
                arguments="".join(c["function"]["arguments"] for c in calls))
    call = dict(id=calls[0]["id"], type="function", function=func)
    return [dict(role="assistant", content="", tool_calls=[call], **deltas[1]),
            dict(role="tool", tool_call_id=call["id"], content=result)]


class SyntheticService(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.server = Server(0)
        cls.thread = threading.Thread(target=cls.server.serve_forever)
        cls.thread.start()
        # Only the reviewed local file is executed. No server-supplied code is executed.
        cls.result = subprocess.check_output([sys.executable, "-B", str(SCRIPT)], text=True).strip()

    @classmethod
    def tearDownClass(cls):
        cls.server.shutdown()
        cls.server.server_close()
        cls.thread.join()

    def send(self, path, body=None, headers=None, status=200, drop=False):
        conn = HTTPConnection(HOST, self.server.server_port, timeout=4)
        try:
            payload = None if body is None else json.dumps(body)
            conn.request("GET" if body is None else "POST", path, payload,
                         {"Content-Type": "application/json", **(headers or {})})
            resp = conn.getresponse()
            self.assertIn(resp.status, status if isinstance(status, tuple) else (status,))
            self.assertEqual(resp.getheader("X-RS-Fixture"), "synthetic")
            if drop:
                with self.assertRaises(IncompleteRead) as error:
                    resp.read()
                data = error.exception.partial.decode()
            else:
                data = resp.read().decode()
            if resp.headers.get_content_type() == "application/json":
                return json.loads(data)
            return [json.loads(line[6:]) for line in data.splitlines()
                    if line.startswith("data: ") and line != "data: [DONE]"]
        finally:
            conn.close()

    def select(self, case, limit=None):
        self.assertEqual(self.send("/control", dict(scenario=case, limit=limit))["requests"], 0)

    def verify(self, *actions):
        report = self.send("/status")
        self.assertEqual(report["failures"], [])
        self.assertEqual([e["action"] for e in report["events"]], list(actions))
        return report

    def test_rectangle_and_refusal(self):
        for case, result in (("rectangle", self.result), ("refuse", REJECT)):
            self.select(case, 393216)
            body = chat()
            pair = tool_history(self.send(CHAT, body, ROUTER), result)
            func = pair[0]["tool_calls"][0]["function"]
            self.assertEqual(func["name"], "python_execute")
            self.assertEqual(json.loads(func["arguments"]), {"code": SCRIPT.read_text()})
            body["messages"] += pair
            text = chat_text(self.send(CHAT, body, ROUTER))
            if case == "refuse":
                self.assertIn("拒绝", text)
                self.assertNotIn("120", text)
            else:
                self.assertIn("120", text)
                self.assertIn("7 个矩形", text)
            report = self.verify("call", "refused" if case == "refuse" else "answer")
            self.assertEqual(report["usage"], dict(input=60, output=29, reasoning=6, cached=4))

    def test_missing_end_replay_wrong_parameters(self):
        for case in ("drop", "replay", "wrong"):
            self.select(case)
            body = chat()
            original = tool_history(self.send(CHAT, body, ROUTER), self.result)
            body["messages"] += original
            second = self.send(CHAT, body, ROUTER, drop=case == "drop")
            if case == "drop":
                self.assertTrue(all(not e["choices"][0]["finish_reason"] for e in second))
                prefix = chat_text(second)
                body["messages"] += [dict(role="assistant", content=prefix), CONTINUE]
            else:
                pair = tool_history(second, self.result)
                if case == "wrong":
                    self.assertNotEqual(original[0], pair[0])
                    self.assertEqual(original[1], pair[1])
                    self.verify("call", "wrong")
                    continue
                self.assertEqual(pair, original)
                body["messages"] += pair
                prefix = ""
            self.assertIn("$5\\times 5$", prefix + chat_text(self.send(CHAT, body, ROUTER)))
            self.verify("call", case, "answer")

    def test_reject_bad_inputs_without_echoing(self):
        for bad in ("arguments", "id", "result", "metadata"):
            self.select("rectangle")
            body = chat()
            assistant, result = tool_history(self.send(CHAT, body, ROUTER), self.result)
            if bad == "arguments":
                assistant["tool_calls"][0]["function"]["arguments"] = "{}"
            if bad == "id":
                result["tool_call_id"] = "other"
            if bad == "result":
                result["content"] = "120 7"
            if bad == "metadata":
                assistant.pop("reasoning_details")
            body["messages"] += [assistant, result]
            self.send(CHAT, body, ROUTER, 422)
            self.assertTrue(self.send("/status")["failures"])
        self.select("text", 0)
        body = chat("synthetic-private-marker")
        self.send(CHAT, body, {"Authorization": "Bearer synthetic-rejected"}, 403)
        self.send(CHAT, body, status=422)
        report = self.send("/status")
        self.assertEqual(report["requests"], 1)
        self.assertNotIn("synthetic-private-marker", json.dumps(report))
        self.assertNotIn(USER["content"], json.dumps(report, ensure_ascii=False))

    def test_native_tools_and_astra_routes(self):
        for model in ("gpt-6.3-astra", "openai/gpt-6.3-astra", "grok-4.7"):
            self.select("tool" if model.startswith("grok") else "astra")
            body = astra(model)
            headers = ROUTER if "/" in model else None
            if model.startswith("grok"):
                del body["reasoning"]
                body["tools"] = [PYTHON]
            events = self.send(RESPONSES, body, headers)
            items = events[-1]["response"]["output"]
            args = "".join(e["delta"] for e in events if e["type"].endswith("arguments.delta"))
            self.assertEqual(json.loads(args), {"code": SCRIPT.read_text()})
            self.assertEqual(items[-1]["arguments"], args)
            self.assertTrue(items[-2]["encrypted_content"])
            if "astra" in model:
                self.assertEqual(items[0]["type"], "reasoning_deadline")
                self.assertEqual(items[2]["call_id"], items[3]["call_id"])
            body["input"] += items + [dict(type="function_call_output", call_id=items[-1]["call_id"],
                                          output=self.result)]
            response = self.send(RESPONSES, body, headers)[-1]["response"]
            self.assertEqual(response["status"], "completed")
            self.assertEqual(response["usage"]["output_tokens"], 15 if "grok" in model else 18)
            self.verify("call", "answer")

    def test_deadline_renewal_and_unsupported_route(self):
        self.select("deadline")
        body = astra()
        response = self.send(RESPONSES, body)[-1]["response"]
        self.assertEqual(response["incomplete_details"]["reason"], "reasoning_deadline_exceeded")
        body["input"] += response["output"] + [dict(type="configuration_update", reasoning={
            "experimental": {"persistent": {"deadline": "24h"}}})]
        self.assertEqual(self.send(RESPONSES, body)[-1]["type"], "response.completed")
        self.verify("deadline", "answer")
        self.select("unsupported")
        self.send(RESPONSES, astra(), status=422)
        self.verify("unsupported")
        self.select("astra")
        bad = astra()
        bad["reasoning"]["effort"] = "pro"
        self.send(RESPONSES, bad, status=422)
        self.assertFalse(self.send("/status")["events"][0]["checks"]["no_pro_or_effort"])

    def test_provider_clock_expires_after_tool(self):
        for case in ("deadline-http", "deadline-sse"):
            self.select(case)
            body = astra()
            items = self.send(RESPONSES, body)[-1]["response"]["output"]
            body["input"] += items + [dict(type="function_call_output", call_id=items[-1]["call_id"],
                                          output=self.result)]
            if case == "deadline-sse":
                error = self.send(RESPONSES, body)[0]["response"]["error"]
            else:
                error = self.send(RESPONSES, body, status=400)["error"]
            self.assertEqual(error["code"], "reasoning_deadline_exceeded")
            body["input"].append(dict(type="configuration_update", reasoning={
                "experimental": {"persistent": {"deadline": "24h"}}}))
            new = self.send(RESPONSES, body)[-1]["response"]["output"]
            self.assertGreater(new[0]["deadline"], items[0]["deadline"])
            self.verify("call", "expired", "answer")

    def test_followup_and_compression(self):
        self.select("tool")
        body = chat()
        body["messages"] += tool_history(self.send(CHAT, body, ROUTER), self.result)
        reply = chat_text(self.send(CHAT, body, ROUTER))
        body["messages"] += [dict(role="assistant", content=reply), USER]
        self.send(CHAT, body, ROUTER)
        self.verify("call", "answer", "followup")
        self.select("compressed")
        body = chat()
        body["messages"] += tool_history(self.send(CHAT, body, ROUTER), self.result)
        body["messages"].insert(0, dict(role="user", content="以下是较早的 2 条历史记录摘录，仅作背景。"))
        self.send(CHAT, body, ROUTER)
        self.verify("call", "answer")

    def test_whole_and_split_agree(self):
        self.select("text")
        split = self.send(CHAT, chat(), ROUTER)
        self.select("text")
        self.server.whole = True
        try:
            self.assertEqual(self.send(CHAT, chat(), ROUTER), split)
        finally:
            self.server.whole = False

    def test_anthropic_signature_and_input(self):
        self.select("tool")
        body = dict(model="claude-sonnet-5-5", stream=True, max_tokens=128000, messages=[USER],
                    tools=[dict(name="python_execute")])
        headers = {"anthropic-version": "2023-06-01"}
        events = self.send(MESSAGES, body, headers)
        blocks = [e["content_block"] for e in events if e["type"] == "content_block_start"]
        deltas = [e["delta"] for e in events if e["type"] == "content_block_delta"]
        for key in ("thinking", "signature"):
            blocks[0][key] = "".join(d.get(key, "") for d in deltas)
        blocks[1]["input"] = json.loads("".join(d.get("partial_json", "") for d in deltas))
        self.assertEqual(blocks[1]["input"], {"code": SCRIPT.read_text()})
        result = dict(type="tool_result", tool_use_id=blocks[1]["id"], content=self.result, is_error=False)
        body["messages"] += [dict(role="assistant", content=blocks), dict(role="user", content=[result])]
        done = self.send(MESSAGES, body, headers)
        self.assertEqual(done[-2]["delta"]["stop_reason"], "end_turn")
        self.assertEqual(done[-1]["type"], "message_stop")
        self.verify("call", "answer")

    def test_mcp_tool_selection(self):
        self.select("mcp")
        alias = "mcp_math_gcd_1234"
        body = chat(names=("python_execute", alias))
        pair = tool_history(self.send(CHAT, body, ROUTER), "36")
        func = pair[0]["tool_calls"][0]["function"]
        self.assertEqual(func["name"], alias)
        self.assertEqual(json.loads(func["arguments"]), dict(a=108, b=72, delay=0.1))
        body["messages"] += pair
        self.assertIn("36", chat_text(self.send(CHAT, body, ROUTER)))
        self.verify("call", "answer")

    def test_error_retry_length_thinking_branches(self):
        self.select("error")
        self.assertEqual(self.send(CHAT, chat(), ROUTER)[0]["error"]["code"], 429)
        for case in ("length", "thinking", "retry", "branches", "missing"):
            self.select(case)
            body = chat()
            first = self.send(CHAT, body, ROUTER, 503 if case == "retry" else 200)
            if case in ("length", "missing"):
                if case == "length":
                    self.assertEqual(first[-2]["choices"][0]["finish_reason"], "length")
                else:
                    self.assertIsNone(first[-1]["choices"][0]["finish_reason"])
                body["messages"] += [dict(role="assistant", content=chat_text(first)), CONTINUE]
            if case == "thinking":
                self.assertEqual(chat_text(first), "")
            second = chat_text(self.send(CHAT, body, ROUTER))
            self.assertTrue(second)
            if case == "branches":
                self.assertNotEqual(second, chat_text(first))
                self.verify("branch", "branch")
            else:
                self.verify(case, "answer")

    def test_parallel_stop_leaves_other_response_available(self):
        self.select("parallel")
        conn = HTTPConnection(HOST, self.server.server_port, timeout=3)
        try:
            conn.request("POST", CHAT, json.dumps(chat("rs-slow")), {"Content-Type": "application/json"})
            slow = conn.getresponse()
            self.assertIn(b"synthetic", slow.readline())
            self.assertTrue(any("并排回答 1" in slow.readline().decode() for _ in range(8)))
            self.assertIn("并排回答 2", chat_text(self.send(CHAT, chat("rs-fast"))))
            slow.close()
        finally:
            conn.close()
        for _ in range(30):
            if self.send("/status")["counts"].get("disconnected"):
                break
            time.sleep(0.05)
        report = self.verify("slow", "answer")
        self.assertEqual(report["counts"]["disconnected"], 1)
        self.assertEqual(report["usage"]["input"], 37)

    def test_pro_synthesis_after_one_failed_route(self):
        self.select("pro-drop")
        with ThreadPoolExecutor(max_workers=4) as pool:
            def run_path(_):
                response = self.send(CHAT, chat(names=("submit_candidate",)), ROUTER, (200, 503))
                return [] if "error" in response else response
            paths = list(pool.map(run_path, range(4)))
        self.assertEqual(sum(bool(path) for path in paths), 3)
        evidence = [json.loads(tool_history(path, "")[0]["tool_calls"][0]["function"]["arguments"])["evidence"]
                    for path in paths if path]
        prompt = chat(names=())
        prompt["messages"] = [dict(role="user", content="请站在单一思考者")]
        prompt["stream"] = False
        stream_options = prompt.pop("stream_options")
        summary = self.send(CHAT, prompt, ROUTER)
        self.assertIn("核对素数定义", summary["choices"][0]["message"]["content"])
        prompt.update(stream=True, stream_options=stream_options)
        prompt["messages"] = [USER, dict(role="user", content="多路并行深度探索" + "".join(evidence))]
        part = chat_text(self.send(CHAT, prompt, ROUTER, drop=True))
        prompt["messages"] += [dict(role="assistant", content=part), CONTINUE]
        self.assertIn("偶素数", chat_text(self.send(CHAT, prompt, ROUTER)))
        self.verify("path", "path", "path", "path_failed", "summary", "drop", "synthesis")

    def test_pro_summary_has_a_separate_route_and_output_limit(self):
        for limit, cap in ((512, 480), (128, 128), (0, 480)):
            self.select("pro", limit)
            route = chat(names=("submit_candidate",))
            if limit:
                route["max_tokens"] = limit
            else:
                del route["max_tokens"]
            self.send(CHAT, route, ROUTER)
            summary = chat("rs-fast", names=())
            summary["messages"] = [dict(role="user", content="请站在单一思考者的视角")]
            summary["max_tokens"] = cap
            summary["stream"] = False
            del summary["stream_options"]
            self.send(CHAT, summary)
            self.send(CHAT, route, ROUTER)
            self.verify("path", "summary", "path")
            summary["max_tokens"] = cap + 1
            self.send(CHAT, summary, status=422)
            self.assertIn({"n": 4, "check": "limit"}, self.send("/status")["failures"])

    def test_attachment_order_and_binary_integrity(self):
        self.select("attachments")
        body = astra()
        png = base64.b64encode(PNG.read_bytes()).decode()
        pdf = base64.b64encode(PDF.read_bytes()).decode()
        parts = [dict(type="input_text", text="核对附件顺序和内容"),
                 dict(type="input_text", text="01.txt\n甲行\n乙行\n"),
                 dict(type="input_image", image_url="data:image/png;base64," + png),
                 dict(type="input_file", filename="03.pdf", file_data="data:application/pdf;base64," + pdf)]
        body["input"] = [dict(role="user", content=parts)]
        self.send(RESPONSES, body)
        self.verify("answer")
        parts.reverse()
        self.send(RESPONSES, body, status=422)
        parts.reverse()
        parts[2]["image_url"] += "A"
        self.send(RESPONSES, body, status=422)
        self.assertFalse(self.send("/status")["events"][-1]["checks"]["png"])


if __name__ == "__main__":
    unittest.main()
