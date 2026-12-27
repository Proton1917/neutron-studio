"""在专属隐藏 WKWebView 中核对异常退出、重开、暂停和手动续写。

从工作树根 source .context/env.sh 后运行 python3 -B rs/tests/macos/renderer/web_crash.py。
只使用本次创建的公开样本和回环服务。不能传入现有进程或资料目录。
"""

from contextlib import closing, contextmanager
import fcntl
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
import time
from uuid import uuid4

import web_streams as flow
import webview
from evidence import CONTEXT, IDS, RESULTS, require
from web_mcp import selected, wait_for

PURPOSE = "crash"
TOPIC = IDS["empty"]
LIVE = flow.PREFIX
COMPLETE = LIVE + flow.TAIL
IDLE = 1.6  # 第一次自动重试间隔是 1 秒。
NOTICE = "上次生成被中断，已保留最后一次保存的进度"


def require_file(path):
    require(path.is_file() and path.resolve() == path and path.stat().st_nlink == 1, "文件路径未隔离")


def check_lock(profile, held):
    lock = profile / "neutron.sqlite3.lock"
    require_file(lock)
    with lock.open("r+b") as handle:
        try:
            fcntl.flock(handle, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            require(held, "退出后资料库锁仍在占用")
        else:
            fcntl.flock(handle, fcntl.LOCK_UN)
            require(not held, "测试实例未持有资料库锁")
    return lock


def check_child(view, profile, binary):
    proc = view.proc
    require(profile == view.profile == profile.resolve() and profile.parent == CONTEXT
            and profile.name.startswith("renderer-probe-crash-")
            and view.env["NEUTRON_RS_DATA_DIR"] == str(profile)
            and view.env["HOME"] == str(profile / "home") and view.env["NEUTRON_RS_BACKGROUND"] == "1",
            "当前进程的隔离资料或启动环境不符")
    require(isinstance(proc, subprocess.Popen) and proc.poll() is None and proc.pid != os.getpid()
            and proc.args[:2] == ["/usr/bin/sandbox-exec", "-p"] and proc.args[-1] == str(binary),
            "无法确认本次创建的沙盒子进程")
    require(view.js("document.hidden && location.origin==='tauri://localhost'"), "没有处于隐藏的本地应用入口")
    require_file(binary)
    lock = check_lock(profile, True)
    pid = str(proc.pid)
    for file in (binary, lock):
        found = subprocess.run(["/usr/sbin/lsof", "-nP", "-a", "-t", "-p", pid, "--", str(file)],
                               capture_output=True, text=True, check=True)
        require(found.stdout.split() == [pid], "测试子进程不持有给定的探针文件或资料锁")
    owner = subprocess.check_output(["/bin/ps", "-p", pid, "-o", "ppid="], text=True)
    require(owner.strip() == str(os.getpid()) and proc.poll() is None, "不属于当前驱动的活动子进程")


def setup(profile, server):
    flow.seed(profile, server)
    path = profile / "settings.json"
    config = json.loads(path.read_text())
    config["models"][0]["retries"] = 1
    path.write_text(json.dumps(config))
    with closing(sqlite3.connect(profile / "neutron.sqlite3")) as db, db:
        db.execute("PRAGMA temp_store=MEMORY")
        db.executemany("INSERT INTO records(scope,key,value) VALUES ('preferences',?,?)",
                       [("chat.retry.enabled", "true"), ("chat.retry.max_attempts", "1")])
    flow.settings(profile, server)


def wire_state(server, count):
    status = flow.wire(server)
    require(status["requests"] == count and not status["failures"]
            and [e["action"] for e in status["events"]] == ["compare", "answer", "compare", "answer"][:count],
            f"回放顺序、续写前缀或请求次数与预期不符，应有 {count} 次请求")
    return status


def no_retry(view, server, count, expected):
    wire_state(server, count)
    time.sleep(IDLE)
    wire_state(server, count)
    require(flow.active(view) == expected, "静置期间已保存的回答或选择发生变化")


def wal_state(profile, live):
    dbfile = profile / "neutron.sqlite3"
    wal = profile / "neutron.sqlite3-wal"
    require_file(dbfile)
    require_file(wal)
    require(wal.stat().st_size > 32, "没有可核对的 WAL 帧")
    # 只读主文件基准，不参与 WAL 恢复。最新一版必须尚未写回主文件。
    with closing(sqlite3.connect(dbfile.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
        db.execute("PRAGMA temp_store=MEMORY")
        prior = db.execute("SELECT revision FROM message WHERE id=?", (live["id"],)).fetchone()
    require(not prior or prior[0] < live["revision"], "主文件已经含当前版本，无法验证 WAL 恢复")
    return {"bytes": wal.stat().st_size, "mainRevision": prior[0] if prior else None, "revision": live["revision"]}


def prefix(view, server, count):
    wait_for(lambda: len(flow.wire(server)["events"]) >= count and
             flow.wire(server)["events"][count - 1].get("phase") == "partial", timeout=15)
    wire_state(server, count)
    row = flow.await_row(view, "streaming", LIVE, 4)
    require(row["model"]["retries"] == 1 and row["topicId"] == TOPIC, "未启用一次重试或话题错误")
    view.wait("document.body.innerText.includes('7 个矩形')")
    return row


def ready_to_continue(view):
    view.wait("document.body.innerText.includes('继续生成') && document.body.innerText.includes('7 个矩形')")
    view.wait(flow.BUTTONS + ".some(b=>b.ariaLabel==='发送'||b.title==='发送'||b.innerText.trim()==='发送')")


def resume(view, server, previous, count):
    flow.settings(view.profile, server)
    flow.press(view, "继续生成")
    row = flow.await_row(view, "complete", COMPLETE)
    require(all(row[key] == previous[key] for key in ("id", "parentId", "topicId", "model"))
            and row["attemptId"] != previous["attemptId"], "续写未保持原消息、分支或模型")
    require([p["text"] for p in row["segments"] if p["kind"] == "text"] == [COMPLETE],
            "中断处正文丢失、重复或分段")
    view.wait("document.body.innerText.includes('一组最优排列')")
    wait_for(lambda: flow.wire(server)["events"][-1].get("sent"))
    require(wire_state(server, count)["events"][-1]["checks"]["prefix"], "服务端未收到已提交的前缀")
    return row


def exercise(server, profile, binary, out, report):
    @contextmanager
    def opening():
        with webview.WebView(PURPOSE, profile=profile, port=server.server_port) as view:
            view.build = report["build"]
            view.resize(1160, 780)
            model = flow.settings(profile, server)
            view.wait("!!document.querySelector('.composer-tiptap') && document.body.innerText.includes("
                      + json.dumps(model["name"]) + ")")
            check_child(view, profile, binary)
            require(selected(view)[0] == TOPIC, "未回到同一公开话题")
            report["pids"].append(view.proc.pid)
            try:
                yield view
            except Exception:
                if view.proc.poll() is None:
                    flow.capture(view, server, out, "failure")
                raise
        check_lock(profile, False)

    with opening() as view:
        flow.send(view, server)
        partial = prefix(view, server, 1)
        flow.capture(view, server, out, "01-live")
        require(flow.active(view) == partial, "记录已前进，放弃强退")
        report["wal"] = wal_state(profile, partial)
        check_child(view, profile, binary)
        # 只对本次打开的 Popen 对象操作。此处以后直到重启不再连接 SQLite。
        view.proc.kill()
        report["exit"] = view.proc.wait(timeout=8)
        require(report["exit"] == -signal.SIGKILL, "未观察到被强制终止的退出状态")
    report["lockReleased"] = True
    wait_for(lambda: flow.wire(server)["events"][0].get("phase") == "disconnected", timeout=5)
    require((profile / "neutron.sqlite3-wal").stat().st_size == report["wal"]["bytes"], "异常退出后 WAL 被改变")

    with opening() as view:
        recovered = flow.await_row(view, "interrupted", LIVE)
        require(recovered == dict(partial, revision=partial["revision"] + 1, status="interrupted", error=NOTICE),
                "恢复时已提交的正文、思考、用量或检查点字段不一致")
        ready_to_continue(view)
        no_retry(view, server, 1, recovered)
        screen = flow.capture(view, server, out, "02-interrupted")["screen"]
        require(NOTICE in screen["text"] and "继续生成" in screen["controls"], "恢复提示或续写不可见")
        report["interruptedLabel"] = "已中断" in screen["text"] and "发生未知错误" not in screen["text"]
        report["interruptedFormulaVisible"] = any(tex and tex.endswith("R(") and visible for tex, visible, _ in screen["math"])
        original = resume(view, server, recovered, 2)
        flow.capture(view, server, out, "03-complete")
        flow.press(view, "重新生成")
        fresh = prefix(view, server, 3)
        require(fresh["id"] != original["id"] and fresh["parentId"] == original["parentId"], "重新生成分支不符")
        flow.press(view, "暂停")
        stopped = flow.await_row(view, "stopped", LIVE)
        wait_for(lambda: flow.wire(server)["events"][2].get("phase") == "disconnected")
        require(stopped["id"] == fresh["id"] and not stopped["error"], "暂停后换了回答或误报错误")
        ready_to_continue(view)
        no_retry(view, server, 3, stopped)
        flow.capture(view, server, out, "04-stopped")

    with opening() as view:
        ready_to_continue(view)
        no_retry(view, server, 3, stopped)
        screen = flow.capture(view, server, out, "05-still-stopped")["screen"]
        report["stoppedFormulaVisible"] = any(tex and tex.endswith("R(") and visible for tex, visible, _ in screen["math"])
        final = resume(view, server, stopped, 4)
        flow.capture(view, server, out, "06-resumed")
        expected = flow.rows(view)
        # 重新生成时，初答与新答会得到同一组 ID，初答的版本随之更新一次。
        grouped = dict(original, groupId=final["groupId"], revision=original["revision"] + 1)
        require(final["groupId"] and len(expected) == 3 and expected[1:] == [grouped, final],
                "重新分组之外的初答字段变化，或出现了多余分支")

    with opening() as view:
        view.wait("document.body.innerText.includes('一组最优排列')")
        no_retry(view, server, 4, final)
        require(flow.rows(view) == expected, "最终重开后有消息不一致")
        last = flow.capture(view, server, out, "07-reopened")["screen"]
        require(any(tex and r"R(\pi) = 7" in tex and visible for tex,visible,_ in last["math"]),
                "最终重开后没有显示完整的矩形公式")
        report["selected"] = final["id"]
        report["original"] = original["id"]


def run():
    out = RESULTS / ("web-crash-" + str(time.time_ns()))
    require(out.resolve() == out, "证据目录不能经过链接")
    out.mkdir(parents=True)
    print(out, flush=True)
    profile = CONTEXT / ("renderer-probe-crash-" + uuid4().hex)
    require(not profile.exists() and profile.resolve() == profile, "测试目录必须全新且独立")
    runner = webview.RUNNER
    report = dict(build=runner.stat().st_mtime_ns, pids=[], passed=False, idleSeconds=IDLE)
    with TemporaryDirectory(dir=CONTEXT / "tmp", prefix="crash-runner-") as folder:
        binary = Path(folder) / "window_probe"
        shutil.copy2(runner, binary)
        webview.RUNNER = binary
        try:
            with flow.loopback(0, "compare") as server:
                setup(profile, server)
                try:
                    exercise(server, profile, binary, out, report)
                    report["storageAndResumePassed"] = True
                    report["passed"] = (report["interruptedFormulaVisible"] and report["stoppedFormulaVisible"]
                                        and report["interruptedLabel"])
                finally:
                    report["wire"] = flow.wire(server)
        except Exception as exc:
            report["error"] = str(exc)
            raise
        finally:
            webview.RUNNER = runner
            if profile.is_dir() and profile.resolve() == profile:
                shutil.rmtree(profile)
            (out / "run.json").write_text(json.dumps(report, ensure_ascii=False, indent=2) + "\n")
    require(report["passed"], "中断提示或暂停后未闭合的公式显示不符")
    print("已核对 WAL 恢复、手动停止、两次主动续写与最终重开。", flush=True)


if __name__ == "__main__":
    run()
