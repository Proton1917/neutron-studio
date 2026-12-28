"""原版 2.3.5 React 的并排单停、协作 Pro 与分支恢复。应用和服务由 renderer/live.py 管理。

python3 -B rs/tests/macos/renderer/pro_flows.py --check
python3 -B rs/tests/macos/renderer/live.py --check --suite pro
python3 -B rs/tests/macos/renderer/live.py --run --suite pro --reopen
"""

import argparse
from contextlib import closing
from copy import deepcopy
import importlib.util
import json
from pathlib import Path
import sqlite3
import sys
from tempfile import TemporaryDirectory
import time
from types import SimpleNamespace

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
TESTS = HERE.parents[1]
sys.path[:0] = [str(TESTS / rel) for rel in ("macos/matrix", "macos/renderer", "compare/fixtures", "compare")]
spec = importlib.util.spec_from_file_location("signed_pro", HERE.parent / "pro_flows.py")
legacy = importlib.util.module_from_spec(spec)
spec.loader.exec_module(legacy)

import evidence
import flows
import mcp_flows as mcp
from live import PORT, body, now, require
from checks import ROUTER
from protocol_flows import set_pro
from pro_stages import Stage, StageHandler, check_stages
from sample import CONTEXT, FLASH, PROMPT
from scenarios import Session
from seed import isolated

CASES = ("parallel", "pro", "stages", "branches")
SLOW, FAST = "rs-slow", "rs-fast"
PRO = "rs-pro::" + FLASH["model"]
PRO_NAME = legacy.PRO_NAME
BRANCH = "请给出分支验收示例"
SEND, PAUSE, CONTINUE = "AXButton=发送", "AXButton=暂停", "AXButton=继续生成"
MULTI = "AXCheckBox=多选"
REGENERATE = "AXButton=重新生成"
STOP_SLOW = "AXButton=停止 " + SLOW


def local_models(server):
    require(server.server_port == PORT, "协作验收仅使用本机 18936")
    endpoint = f"http://127.0.0.1:{PORT}/v1"
    models = [dict(id="rs-parallel::" + name, name=name, model=name, protocol="chat", endpoint=endpoint,
                   tools=False, maxTokens=512, maxToolRounds=1, retries=0) for name in (SLOW, FAST)]
    models.append(dict(FLASH, id=PRO, name=PRO_NAME, endpoint=endpoint, maxTokens=512))
    return models


def configure(folder):
    """只在独立的 Flash 回环配置上启用协作 Pro。"""
    folder = isolated(folder)
    path = folder / "neutron.sqlite3"
    settings = folder / "settings.json"
    require(all(p.is_file() and p.resolve() == p and p.stat().st_nlink == 1 for p in (path, settings)),
            "请先准备隔离的联合验收样本")
    config = json.loads(settings.read_text())
    models = local_models(SimpleNamespace(server_port=PORT))
    require(config.get("proxy") == "" and all(m in config["models"] for m in models)
            and all(m["endpoint"] == models[0]["endpoint"] for m in config["models"]), "需要本机专用模型和直连")
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        row = db.execute("SELECT value FROM records WHERE scope='providers' AND key='metadata'").fetchone()
        meta = json.loads(row[0]) if row else dict(providers={}, models={}, order=[])
        meta["models"][PRO] = dict(proModeHarness=True)
        db.execute("INSERT OR REPLACE INTO records VALUES ('providers','metadata',?)", (json.dumps(meta),))


class Replay(legacy.Flow):
    def choose(self, event, request, turns, names, serial):
        checks = event["checks"]
        checks["chat"] = event["protocol"] == "chat"
        if self.scenario == "pro-drop":
            reply = super().choose(event, request, turns, names, serial)
            if reply.action == "summary":
                checks["quick_model"] = request.get("reasoning") == {"effort": "none"} and not names
            else:
                checks["collaboration"] = request.get("reasoning") == {"effort": "max"}
                checks["prompt"] = turns[0].get("role") == "system" and turns[0].get("content", "").startswith(PROMPT)
            return reply
        checks["prompt"] = turns[0] == {"role": "system", "content": PROMPT}
        checks["plain"] = not names and not event["router"]
        if self.scenario == "branches":
            event["receivedNs"] = now()
            checks["question"] = turns[1:] == [{"role": "user", "content": BRANCH}]
            checks["model"] = event["model"] == SLOW and event["n"] <= 2
            return Session.choose(self, event, request, turns[1:], names, serial)
        return super().choose(event, request, turns[1:], names, serial)


def wire(ui):
    with ui.server.lock:
        result = deepcopy(ui.server.session.status())
    require(not result["failures"], "回环请求不符：" + str(result["failures"]))
    return result


def painted_labels(image, window, info, labels):
    """Count dark pixels in expanded summary labels in the light-mode replay."""
    left, top, *_ = flows.frame(window)
    scale = info["scale"]
    counts = []
    with TemporaryDirectory(dir=image.parent) as work:
        local = Path(work) / image.name
        local.write_bytes(image.read_bytes())
        for line in labels:
            x, y, w, h = flows.frame(line)
            x, y, w, h = (x - left) * scale, (y - top) * scale, (w * scale // 4) * 4, h * scale
            require(0 <= x < x + w <= info["pixels"][0] and 0 <= y < y + h <= info["pixels"][1],
                    "阶段摘要超出签名截图范围")
            pixels = flows.region(local, (x, y, w, h))
            stride, remainder = divmod(len(pixels), w * h)
            require(not remainder and stride in (3, 4), "无法识别截图像素格式")
            counts.append(sum(max(pixels[i:i+3]) < 205 for i in range(0, len(pixels), stride)))
    return counts


def take(ui, key, *markers, question=legacy.QUESTION, messages=(), **extra):
    ui.preflight()
    ui.wait(*markers)
    expanded = key in ("stage-open", "pro-summary") and not ui.ax_only
    if expanded:
        time.sleep(.35)
        ui.wait(*markers)
    path = ui.out / key
    require(path.is_relative_to(CONTEXT) and path.resolve() == path and not path.with_suffix(".json").exists()
            and not path.with_suffix(".png").exists(), "不能覆盖已有验收材料")
    info = ui.capture_window(path.with_suffix(".png"))
    require(info["viewport"] == [1160, 780], "窗口尺寸变化")
    if expanded:
        labels = markers[1:] if key == "stage-open" else markers[:1]
        info["labelInkPixels"] = painted_labels(
            path.with_suffix(".png"), next(ui.lines("AXWindow")), info,
            [next(ui.lines(label)) for label in labels],
        )
    info.update(pid=int(ui.pid), executableMtimeNs=ui.build, entry=evidence.ENTRY, theme=ui.theme,
                input=question, selection=ui.state(), synthetic=True,
                controls=[next(ui.lines(name)) for name in markers], messages=legacy.observed(messages),
                wire=wire(ui), **extra)
    with path.with_suffix(".json").open("x", encoding="utf-8") as out:
        json.dump(info, out, ensure_ascii=False, indent=2)
    if expanded:
        require(min(info["labelInkPixels"]) >= 12, "已读到阶段摘要控件，但签名截图未显示相应文字")
    print("协作验收", key, info["wire"]["requests"], flush=True)


def menu(ui):
    ui.wait(flows.PICKER)
    if not ui.has(flows.MODEL):
        ui.press(flows.PICKER)
    ui.wait(flows.MODEL, MULTI, "AXList")


def multi(ui, enable):
    if ('"1"' in next(ui.lines(MULTI))) != enable:
        ui.press(MULTI)
        ui.wait(MULTI, condition=lambda: ('"1"' in next(ui.lines(MULTI))) == enable)


def choose(ui, model):
    ui.idle()
    ui.preflight()
    previous = ui.state()
    if previous["leaf"]:
        ui.press("新对话")
        ui.wait(SEND, "AXTextArea", mcp.ASSISTANT, absent=("AXButton=编辑",),
                condition=lambda: ui.state()["topic"] != previous["topic"] and not ui.state()["leaf"])
    ui.wait(*evidence.HOME, flows.PICKER, mcp.ASSISTANT)
    menu(ui)
    multi(ui, False)
    if not ui.has("AXStaticText=~" + model["name"]):
        flows.enter_text(ui, flows.MODEL, model["name"])
        ui.wait("AXStaticText=~" + model["name"])
    flows.choose_model(ui, model["name"])
    ui.wait(flows.PICKER, condition=lambda: ui.state()["modelId"] == model["id"])


def submit(ui, question=legacy.QUESTION):
    ui.wait(SEND, "AXTextArea", mcp.ASSISTANT)
    require(len(list(ui.lines("AXTextArea"))) == 1 and "[不可用]" in next(ui.lines(SEND)), "当前草稿非空")
    flows.enter_text(ui,"AXTextArea",question)
    ui.wait(SEND, condition=lambda: "[不可用]" not in next(ui.lines(SEND)))
    mcp.guard(ui)
    require(wire(ui)["requests"] == 0, "选择模型时出现意外请求")
    ui.click("发送")


def parallel(ui, models):
    choose(ui, models[0])
    menu(ui)
    multi(ui, True)
    ui.wait("AXStaticText=~" + FAST)
    ui.press(*flows.model_target(ui.tree, FAST))
    ui.wait(MULTI, condition=lambda: all(any("[已选]" in row for row in ui.lines("AXStaticText=~" + name))
                                        for name in (SLOW, FAST)))
    take(ui, "parallel-selection", MULTI, "AXStaticText=~" + FAST, "AXStaticText=~" + SLOW)
    flows.dismiss(ui, flows.MODEL)
    submit(ui)
    ui.wait(STOP_SLOW, "AXButton=停止 " + FAST, PAUSE, "=~2 是偶素数",
            condition=lambda: any(e.get("earlyReceipt") for e in wire(ui)["events"]), timeout=12)
    first = wire(ui)
    require(first["requests"] == 2 and all(e["sent"] is None for e in first["events"]), "两路未同时在途")
    _, active = ui.saved()
    require(len(active) == 3 and sum(m["status"] == "streaming" for m in active.values()) == 2, "未同时保存两路")
    take(ui, "parallel-streaming", STOP_SLOW, "AXButton=停止 " + FAST, PAUSE, messages=active.values())
    ui.click(STOP_SLOW.split("=", 1)[1])
    ui.wait(CONTINUE, "=~两个正因数", SEND, absent=(STOP_SLOW, PAUSE),
            condition=lambda: all(e["sent"] is not None for e in wire(ui)["events"]), timeout=12)
    final = wire(ui)
    fast, slow = sorted(final["events"], key=lambda e: e["model"])
    require(fast["afterStop"] and fast["sent"] and slow["sent"] is False and slow["earlyReceipt"]
            and fast["receivedNs"] < slow["endedNs"] < fast["respondedNs"], "慢路停止没有与另一路独立")
    _, rows = ui.saved()
    pair = {m["model"]["model"]: m for m in rows.values() if m["role"] == "assistant"}
    left, right = pair[SLOW], pair[FAST]
    require(len(rows) == 3 and rows.keys() == active.keys() and left["groupId"] and left["groupId"] == right["groupId"]
            and left["parentId"] == right["parentId"] and body(rows[left["parentId"]]) == legacy.QUESTION, "并排分组变化")
    for msg, event, status, text in ((left, slow, "stopped", legacy.SLOW), (right, fast, "complete", legacy.FAST)):
        require(msg["status"] == status and body(msg) == text and not msg["pro"] and msg["usage"] == event["usage"]
                and msg["roundUsage"] == [event["usage"]], "并排回答的正文、停止状态或用量不符")
    take(ui, "parallel-stopped", CONTINUE, "=~两个正因数", "AXButton=~34 Tokens", "AXButton=~55 Tokens",
         messages=rows.values())
    require(wire(ui) == final, "停止后发生额外请求")
    menu(ui)
    multi(ui, False)
    flows.dismiss(ui, flows.MODEL)


BRANCH_VIEW = "AXCheckBox=Pro 分支视图"
PANEL = "AXButton=~协作 Pro · 分支 4"


def toggle_view(ui, enabled, answer):
    before = wire(ui)
    with flows.settings(ui):
        ui.press("通用")
        ui.wait(BRANCH_VIEW, "AXCheckBox=启用开发者模式")
        ui.action("scroll", BRANCH_VIEW)
        value = lambda: '"1"' in next(ui.lines(BRANCH_VIEW))
        require(value() != enabled, "分支视图的初始选择有误")
        dev = '"1"' in next(ui.lines("AXCheckBox=启用开发者模式"))
        ui.press(BRANCH_VIEW)
        ui.wait(BRANCH_VIEW, condition=lambda: value() == enabled)
        require(dev == ('"1"' in next(ui.lines("AXCheckBox=启用开发者模式"))), "切换视图改变了开发者模式")
        take(ui, "pro-setting-" + ("on" if enabled else "off"), BRANCH_VIEW)
    ui.wait("AXButton=~Reasoned", *(PANEL,) if enabled else (), absent=() if enabled else (PANEL,))
    require(ui.saved()[0] == answer and wire(ui) == before, "切换分支视图改动了原回答或触发请求")


def pro(ui, models):
    choose(ui, models[2])
    set_pro(ui, True, lambda: take(ui, "pro-enabled", "AXSlider", "=~强度"))
    submit(ui)
    ui.wait(CONTINUE, "=~并非所有素数都是奇数", SEND, absent=(PAUSE,), timeout=20,
            condition=lambda: ui.selected_status("interrupted"))
    before, rows = ui.saved()
    legacy.check_pro(before, wire(ui), False)
    require(len(rows) == 2 and body(rows[before["parentId"]]) == legacy.QUESTION, "协作题目或分支不符")
    take(ui, "pro-interrupted", CONTINUE, "=~并非所有素数都是奇数", messages=[before])
    ui.click("继续生成")
    ui.wait("=~因为 2 是偶素数", REGENERATE, SEND, absent=(CONTINUE, PAUSE), timeout=20,
            condition=lambda: ui.selected_status("complete"))
    final, after = ui.saved()
    receipt = wire(ui)
    legacy.check_pro(final, receipt, True)
    require(rows.keys() == after.keys() and all(before[k] == final[k] for k in ("id", "topicId", "parentId", "model"))
            and final["attemptId"] != before["attemptId"] and final["pro"]["routes"] == before["pro"]["routes"]
            and before["roundUsage"] == final["roundUsage"][:-1], "续写时原分支或路径状态发生变化")
    take(ui, "pro-continued", "=~因为 2 是偶素数", "AXButton=~443 Tokens", messages=[final])
    thought = "AXButton=~Reasoned"
    ui.wait(thought, absent=(PANEL,))
    require(len(list(ui.lines(thought))) == 1, "原版视图应只显示一个推理面板")
    ui.press(thought)
    take(ui, "pro-summary", "=~核实 2 是否为反例", "=~因为 2 是偶素数", messages=[final])
    ui.press(thought)
    ui.wait(absent=("=~核实 2 是否为反例",))
    toggle_view(ui, True, final)
    ui.press(PANEL)
    routes = final["pro"]["routes"]
    controls = ["AXButton=~" + r["id"] + " · 推理步数 1 · " + ("完成" if r["status"] == "done" else "失败")
                for r in routes]
    take(ui, "pro-routes", *controls, "=~0.078125", "=~0.109375", messages=[final])
    for control in controls:
        ui.press(control)
    take(ui, "pro-evidence", "=~503", "=~不成立", *("=~" + text for text in legacy.EVIDENCE), messages=[final])
    ui.press(PANEL)
    ui.wait(absent=controls)
    toggle_view(ui, False, final)
    take(ui, "pro-classic", thought, "=~因为 2 是偶素数", messages=[final])
    require(wire(ui) == receipt, "展开摘要或分路触发了额外请求")
    set_pro(ui, False)


def stages(ui, models):
    choose(ui, models[2])
    set_pro(ui, True)
    submit(ui)
    ui.wait(PAUSE, absent=(PANEL, "AXButton=~Reasoning"), condition=lambda: wire(ui)["requests"] == 4)
    take(ui, "stage-before", PAUSE)
    # The live preview is aria-hidden. Check its saved public section and the rendered screenshot.
    ui.wait("AXButton=~Reasoning", PAUSE, absent=(PANEL,), timeout=10,
            condition=lambda: "核对素数定义" in body(ui.saved()[0], "thinking"))
    take(ui, "stage-progress", "AXButton=~Reasoning", PAUSE, messages=[ui.saved()[0]])
    label = "AXButton=~Reasoned"
    ui.wait(label, "=~并非所有素数都是奇数", SEND, absent=(PANEL, PAUSE), timeout=12,
            condition=lambda: ui.selected_status("complete"))
    row = ui.saved()[0]
    check_stages(row, wire(ui))
    take(ui, "stage-done", label, "=~25 tokens", messages=[row])
    ui.press(label)
    take(ui, "stage-open", label, "=~核对素数定义", "=~核实偶数反例", messages=[row])
    require(len(list(ui.lines(label))) == 1 and wire(ui)["requests"] == 7, "重读阶段摘要产生了多余面板或请求")
    set_pro(ui, False)


def branch(ui, index, key):
    marker = "=~分支 " + str(index)
    ui.wait(marker, "AXButton=上一页", "AXButton=下一页", absent=("=~分支 " + str(3-index),))
    selected, rows = ui.saved()
    require(len(rows) == 3 and body(selected) == f"【本地合成】分支 {index}，$x={index}$。", "选中的分支不符")
    take(ui, key, marker, "=切换分支", messages=rows.values(), question=BRANCH, selected=selected["id"])
    return selected, rows


def branches(ui, models):
    choose(ui, models[0])
    submit(ui, BRANCH)
    ui.wait(REGENERATE, SEND, "=~分支 1", condition=lambda: ui.selected_status("complete"), timeout=15)
    first, initial = ui.saved()
    require(len(initial) == 2 and body(initial[first["parentId"]]) == BRANCH, "重生成前问题不符")
    take(ui, "branch-original", REGENERATE, "=~分支 1", messages=[first], question=BRANCH)
    ui.click("重新生成", len(list(ui.lines(REGENERATE))))
    ui.wait("=~分支 2", condition=lambda: ui.selected_status("complete"), timeout=15)
    second, rows = branch(ui, 2, "branch-regenerated")
    original = rows[first["id"]]
    receipt = wire(ui)
    require([e["action"] for e in receipt["events"]] == ["branch", "branch"]
            and all(e["sent"] and e["checks"]["no_branch_leak"] for e in receipt["events"]), "重生成污染上下文")
    require(first["id"] != second["id"] and original["parentId"] == second["parentId"]
            and original["groupId"] and original["groupId"] == second["groupId"]
            and body(original) == body(first) and original["usage"] == first["usage"], "原回答或同级分组丢失")
    for m, e in zip((original, second), receipt["events"]):
        require(m["usage"] == e["usage"] and m["roundUsage"] == [e["usage"]], "两条分支的用量混合")
    ui.press("上一页")
    previous, _ = branch(ui, 1, "branch-previous")
    require(previous == original, "切换未返回原分支")
    ui.press("下一页")
    current, _ = branch(ui, 2, "branch-next")
    require(current == second and wire(ui) == receipt, "返回新分支时内容变化或出现额外请求")


def verify_reopen(ui, before):
    mcp.guard(ui)
    saved = json.loads((before / "branch-next.json").read_text())
    require(saved["pid"] != int(ui.pid) and saved["executableMtimeNs"] == ui.build, "未确认同版应用重开")
    topic = saved["selection"]["topic"]
    from revisit import select_topic
    select_topic(ui, topic)
    current, rows = branch(ui, 2, "branch-reopened")
    require(current["id"] == saved["selected"] and
            {m["id"]:m for m in legacy.observed(rows.values())} == {m["id"]:m for m in saved["messages"]},
            "重开后原回答、选择或用量变化")


def run(ui, cases=None):
    keys = tuple(cases or CASES)
    require(keys and set(keys) <= set(CASES) and len(keys) == len(set(keys)), "请核对协作用例")
    mcp.guard(ui)
    models = local_models(ui.server)
    require(all(m in ui.models for m in models), "缺少协作或并排的本地模型")
    with ui.server.lock:
        original = ui.server.RequestHandlerClass, ui.server.whole
        ui.server.RequestHandlerClass, ui.server.whole = legacy.Receipts, False
    results = {}
    try:
        for case in keys:
            print("执行协作用例", case, flush=True)
            with ui.server.lock:
                ui.server.RequestHandlerClass = StageHandler if case == "stages" else legacy.Receipts
                ui.server.session = Stage() if case == "stages" else Replay("pro-drop" if case == "pro" else case)
            {"parallel": parallel, "pro": pro, "stages": stages, "branches": branches}[case](ui, models)
            results[case] = wire(ui)
    except Exception:
        (ui.out / "pro-failure.ax").write_text(ui.tree)
        with ui.server.lock:
            results[case] = deepcopy(ui.server.session.status())
        raise
    finally:
        with ui.server.lock:
            ui.server.RequestHandlerClass, ui.server.whole = original
        (ui.out / "pro-wire.json").write_text(json.dumps(results, ensure_ascii=False, indent=2) + "\n")
    return results


def check():
    """直接走回环服务的纯请求校验代码，不打开端口或窗口。"""
    models = local_models(SimpleNamespace(server_port=PORT))
    require(len({m["id"] for m in models}) == 3 and all(m["maxTokens"] == 512 for m in models), "模型不符")
    prompt = {"role": "system", "content": PROMPT}
    question = {"role": "user", "content": legacy.QUESTION}
    common = dict(stream=True, stream_options={"include_usage": True}, max_tokens=512)

    def send(replay, name, turns, **fields):
        body = dict(common, model=name, messages=turns, **fields)
        if not body["stream"]:
            del body["stream_options"]
        event, _, _ = replay.prepare("chat", ROUTER if name == FLASH["model"] else {}, body)
        return event["action"]

    parallel_case = Replay("parallel")
    require([send(parallel_case, m["model"], [prompt, question]) for m in models[:2]] == ["slow", "answer"],
            "并排问题或模型不匹配")
    branches_case = Replay("branches")
    user = {"role": "user", "content": BRANCH}
    require([send(branches_case, SLOW, [prompt, user]) for _ in range(2)] == ["branch", "branch"], "重生成校验失败")
    require(send(Replay("branches"), SLOW, [prompt, user, {"role":"assistant","content":"分支 1"}]) == "invalid",
            "未拦截错误的重生成历史")
    replay = Replay("pro-drop")
    flash = FLASH["model"]
    settings = dict(reasoning={"effort": "max"})
    tools = [{"type": "function", "function": {"name": name}}
             for name in ("submit_candidate", "check_peers", "send_peer_message")]
    plan = [send(replay, flash, [prompt, question], tools=tools, **settings) for _ in range(4)]
    plan.append(send(replay, flash, [{"role":"user", "content":"请站在单一思考者的视角"}],
                     reasoning={"effort": "none"}, stream=False, max_tokens=480))
    history = [prompt, question, {"role":"user","content":"多路并行深度探索 " + " ".join(legacy.EVIDENCE)}]
    plan.append(send(replay, flash, history, **settings))
    history.extend([{"role":"assistant","content":legacy.PREFIX}, {"role":"user","content":"继续"}])
    plan.append(send(replay, flash, history, **settings))
    require(plan == ["path"] * 3 + ["path_failed", "summary", "drop", "synthesis"], "协作回放顺序不符")
    print("通过三组离线校验。未启动应用、监听端口或请求模型。")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", required=True)
    parser.parse_args()
    check()
