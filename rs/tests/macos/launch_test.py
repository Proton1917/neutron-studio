"""离线验证启动器正常退出、身份变化和无响应时的行为。需预先构建发布包。"""

from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import subprocess
from tempfile import TemporaryDirectory
import time

HERE = Path(__file__).resolve().parent
WORK = HERE.parents[2] / ".context/finish/quit-integrity"


def build(folder):
    entry = WORK / "main.swift"
    binary = folder / "simulation"
    with entry.open("x") as output:
        output.write((HERE / "launch.swift").read_text())
    try:
        subprocess.run(["xcrun", "swiftc", "-target", "arm64-apple-macosx14", "-warnings-as-errors",
                        "-module-cache-path", folder / "cache", "-o", binary, entry, HERE / "simulated_app.swift"],
                       check=True)
    finally:
        entry.unlink()
    imports = subprocess.check_output(["xcrun", "nm", "-u", binary], text=True)
    if re.search(r"NSRunningApplication|NSWorkspace|NSTask|Foundation.*ProcessC|_task_name_for_pid|"
                 r"_task_info\b|_proc_signal|_kill\b|_posix_spawn", imports):
        raise RuntimeError("模拟程序仍引用系统进程操作，已停止。")
    return binary


def check(binary, scenario):
    profile = binary.parent / scenario
    profile.mkdir()
    start = time.monotonic()
    direct = scenario == "startupActivation"
    prefix = ["/usr/bin/sandbox-exec", "-p", "(version 1)(allow default)(deny network-outbound)"] if direct else []
    run = subprocess.run([*prefix, binary, "run"], capture_output=True, text=True, timeout=15,
                         env=dict(PATH="/usr/bin:/bin", TMPDIR=str(profile), HOME=str(profile),
                                  CFFIXED_USER_HOME=str(profile), NEUTRON_RS_DATA_DIR=str(profile), SCENARIO=scenario))
    elapsed = time.monotonic() - start
    if direct:
        assert run.stdout == "" and run.returncode == 2 and "mode=direct" in run.stderr, run
        assert run.stderr.count("simulated direct child exit") == 1, run
        assert "terminated=true observed_active=true" in run.stderr and "quit=timeout" not in run.stderr, run
        assert "simulated SIGTERM" not in run.stderr and "simulated quit" not in run.stderr, run
        print(f"{scenario}  exit={run.returncode}  {elapsed:.2f}s", flush=True)
        return
    normal = scenario in ("normal", "lateUnlock")
    timed_out = not normal and scenario != "lockheld"
    signalled = scenario in ("blocked", "ignored", "denied", "rejected", "unresponsive")
    confirmed = normal or scenario in ("blocked", "rejected", "unresponsive")
    assert run.stdout == "2147483647\n" and run.stderr.count("simulated quit") == 1, run
    assert run.returncode == (0 if normal else 2 if scenario == "activated" else 1), run
    assert run.stderr.count("simulated SIGTERM") == int(signalled), run
    assert run.stderr.count("quit=timeout") == int(timed_out), run
    assert ("terminated=true" if confirmed else "terminated=unconfirmed") in run.stderr, run
    assert (6 <= elapsed < 15 if timed_out else elapsed < 5), run
    print(f"{scenario}  exit={run.returncode}  {elapsed:.2f}s", flush=True)


if __name__ == "__main__":
    WORK.mkdir(parents=True, exist_ok=True)
    with TemporaryDirectory(dir=WORK) as folder:
        binary = build(Path(folder))
        with ThreadPoolExecutor(max_workers=4) as pool:
            list(pool.map(lambda scenario: check(binary, scenario), [
                "normal", "blocked", "wronglock", "reused", "lockheld", "activated", "regular", "ignored", "denied",
                "unavailable", "rejected", "unresponsive", "lateUnlock", "startupActivation",
            ]))
