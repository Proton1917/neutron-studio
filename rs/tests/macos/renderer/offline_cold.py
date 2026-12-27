"""签名版 Python 标准库冷启动和同一窗口重载。仅使用独立的公开样本，不启动模型服务。

--check 只核对资料、进程沙盒继承和启动器，不开窗口。
--run 在拒绝出站的进程沙盒内启动一次。该限制不涵盖独立的系统服务。
--reload-only 只用 NSWorkspace 后台启动一次核对重载，不作离线结论。
"""

import argparse
import ctypes
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
from tempfile import mkdtemp
from types import SimpleNamespace

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from renderer import live
from matrix.live import require

POLICY = '(version 1)(allow default)(deny network-outbound)'
DIRECT = 'rs-launch mode=direct sandbox=1'
WORKSPACE = 'rs-launch mode=workspace sandbox=0'
RESULT = 'AXStaticText=120'
QUIT = '退出 Neutron Studio RS'


def check_outbound(pid):
    check = ctypes.CDLL(None, use_errno=True).sandbox_check
    check.argtypes = [ctypes.c_int, ctypes.c_char_p, ctypes.c_int]
    ctypes.set_errno(0)
    status = check(pid, b'network-outbound', 0)
    require(status == 1 and ctypes.get_errno() == 0, f'无法确认 PID {pid} 的出站拒绝规则，停止验收')
    return status


def preflight(profile, offline):
    env = live.launch_env(profile)
    require(live.LAUNCHER.resolve() == live.LAUNCHER, '启动器不能经过链接')
    mode = DIRECT if offline else WORKSPACE
    result = subprocess.run([live.LAUNCHER, 'check'], env=env, capture_output=True, text=True, timeout=10)
    require(result.returncode == 0 and mode in result.stderr.splitlines(), f'需要 {mode}，实测 {result.stderr}')
    usage = subprocess.check_output([live.CONTEXT / 'rs-ax', '--help'], text=True, timeout=10)
    require('重新加载' in usage and QUIT in usage, '请先编译支持重载与退出菜单的 rs-ax')
    if offline:
        with subprocess.Popen(['/bin/cat'], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
            child.stdin.write(b'1')
            child.stdin.flush()
            require(child.stdout.read(1) == b'1', '未确认子进程已启动')
            check_outbound(child.pid)
    print(mode, flush=True)


class ColdSession(live.Suite):
    def guard(self, stage=None):
        super().guard()
        mode = DIRECT if self.offline else WORKSPACE
        require(mode in self.log.read_text().splitlines(), '实际启动方式与预检不同')
        if self.offline:
            status = check_outbound(int(self.pid))
            if stage:
                self.checks[stage] = status

    def quit(self, receipt):
        self.guard()
        receipt['quitMenu'] = QUIT
        try:
            self.ax('menu', QUIT)
        except RuntimeError as error:
            # 应用退出可能早于 AXPress 返回。仅在启动器随后确认正常退出时接受这两种回执中断。
            if str(error) not in ('rs-ax menu 失败，AXPress 失败，AX 错误 -25202',
                                  'rs-ax menu 失败，AXPress 失败，AX 错误 -25204'):
                raise
            receipt['quitAxError'] = str(error)

        # 等待启动器自行回收实例，避免 close() 抢在菜单事件完成前发起第二次退出。
        receipt['launcherExit'] = self.process.wait(timeout=15)
        log = self.log.read_text()
        expected = '0' if self.offline else 'unavailable'
        line = f'rs-launch pid={self.pid} terminated=true observed_active=false status={expected}'
        require(receipt['launcherExit'] == 0 and log.splitlines()[-1:] == [line]
                and ' active=true ' not in log and 'quit=timeout' not in log and 'SIGTERM=' not in log,
                '未确认菜单退出后启动器和签名实例正常结束，请核对 launcher.log')
        receipt['termination'] = line

    def exercise(self):
        self.guard('beforeCold')
        ui = self.window(self.out)
        before = live.catalog(self.db)
        require(before['selected'] == live.evidence.IDS['code'], '未选中公开的 Python 枚举话题')
        ui.cold()
        self.guard('afterCold')
        ui.wait(RESULT, 'AXButton=运行代码')
        ui.ax('menu', '重新加载')
        ui.wait(*live.evidence.HOME, 'AXStaticText=print(count)', absent=(RESULT, 'AXButton=停止'), timeout=25)
        ui.show_run()
        self.guard('afterReload')
        require(live.catalog(self.db) == before, '重载后选中话题或公开消息改变')
        (self.out / 'reloaded.ax').write_text(ui.tree)
        ui.out = self.out / 'reloaded'
        ui.out.mkdir()
        ui.cold()
        self.guard('afterRerun')
        require(live.catalog(self.db) == before, '运行后选中话题或公开消息改变')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--check', action='store_true')
    mode.add_argument('--run', action='store_true')
    mode.add_argument('--reload-only', action='store_true')
    parser.add_argument('--sandboxed', action='store_true', help=argparse.SUPPRESS)
    args = parser.parse_args()
    offline = not args.reload_only
    if offline:
        if not args.sandboxed:
            os.execv('/usr/bin/sandbox-exec', ['sandbox-exec', '-p', POLICY, sys.executable,
                                              '-B', __file__, *sys.argv[1:], '--sandboxed'])
        check_outbound(os.getpid())

    require(live.CONTEXT.resolve() == live.CONTEXT, '隔离目录不能经过链接')
    server = SimpleNamespace(server_port=live.PORT)
    modules, models = live.load_suite(server, ['python'])
    home = Path(mkdtemp(prefix='renderer-offline-', dir=live.CONTEXT))
    profile = home / 'profile'
    session = None
    try:
        if args.check:
            path = live.create_profile(profile, modules, models)
            require(live.catalog(path)['selected'] == live.evidence.IDS['code'], '未选中公开代码')
            preflight(profile, offline)
            print('已确认公开代码、沙盒子进程出站拒绝和菜单驱动。未启动应用或监听端口。')
            return

        live.base.preflight_app()
        os.environ.update(NEUTRON_RS_DATA_DIR=str(profile), NEUTRON_RS_BACKGROUND='1')
        session = ColdSession(profile, server, modules, models, ['python'], False)
        session.offline = offline
        session.checks = {}
        preflight(profile, offline)
        existing = subprocess.run(['/usr/bin/pgrep', '-f', r'^(.*/)?neutron-studio-rs( |$)'],
                                  capture_output=True, timeout=5)
        require(existing.returncode == 1 and not existing.stderr, '检测到已有 RS 进程或无法确认状态，未启动')
        receipt = dict(executableMtimeNs=session.build, policy=POLICY if offline else None,
                       scope='主进程和直接子进程，不涵盖独立系统服务' if offline else '仅验重载',
                       networkOutboundSandboxCheck=session.checks, menu='显示 → 重新加载', status='待验')
        try:
            try:
                session.start()
                receipt.update(pid=int(session.pid))
                session.exercise()
                session.quit(receipt)
            finally:
                session.close()
            receipt.update(status='重载前后各运行一次，输出均为 120，话题及消息未变')
        except BaseException as error:
            receipt.update(status='未通过', error=str(error))
            raise
        finally:
            live.write(session.out / 'offline-cold.json', receipt)
        print(receipt['scope'], receipt['status'], session.out, flush=True)
    finally:
        if session is None or session.process is None:
            shutil.rmtree(home)
        else:
            print('未确认正常退出，保留隔离目录', home, file=sys.stderr)


if __name__ == '__main__':
    signal.signal(signal.SIGTERM, lambda *_: sys.exit('本轮终止'))
    try:
        main()
    except (RuntimeError, OSError, ValueError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
