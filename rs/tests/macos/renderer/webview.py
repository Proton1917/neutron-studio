"""Exercise the actual renderer, capabilities, local stores and Rust commands with no visible window."""
from pathlib import Path
import json
import os
import select
import subprocess
import sys
import time
import uuid

ROOT = Path(__file__).resolve().parents[4]
CONTEXT = ROOT / ".context"
RUNNER = ROOT / "rs/target/debug/examples/window_probe"


class WebView:
    """An isolated test process. Never contacts a remote provider, activates an application or reads another profile."""

    def __init__(self, purpose, *, setup=None, port=None, profile=None):
        if not purpose.replace("-", "").isalnum():
            raise ValueError("Invalid test name")
        prefix = "renderer-probe-" + purpose + "-"
        fresh = profile is None
        self.profile = profile or CONTEXT / (prefix + uuid.uuid4().hex)
        if self.profile.parent != CONTEXT or self.profile.resolve() != self.profile or not self.profile.name.startswith(prefix):
            raise ValueError("Only an isolated profile under this worktree is supported")
        if fresh:
            if setup:
                setup(self.profile)
            else:
                self.profile.mkdir(mode=0o700)
        for sub in ["home", "tmp"]:
            path = self.profile / sub
            path.mkdir(exist_ok=True,mode=0o700)
            if path.resolve() != path:
                raise ValueError("Test folders cannot be symlinks")
        sandbox='(version 1)(allow default)(deny network-outbound (remote ip "*:*"))'
        if port is not None:
            if not isinstance(port,int) or not 1024 <= port <= 65535:
                raise ValueError("Expected a single loopback test port")
            sandbox += f'(allow network-outbound (remote ip "localhost:{port}"))'
        self.booting=True
        self.env=dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(self.profile/"home"),
                      CFFIXED_USER_HOME=str(self.profile/"home"),NEUTRON_RS_DATA_DIR=str(self.profile),
                      NEUTRON_RS_BACKGROUND="1",TMPDIR=str(self.profile/"tmp"),TMP=str(self.profile/"tmp"),TEMP=str(self.profile/"tmp"))
        with (self.profile/"window.log").open("a") as log:
            self.proc=subprocess.Popen(["/usr/bin/sandbox-exec","-p",sandbox,str(RUNNER)],
                stdin=subprocess.PIPE,stdout=subprocess.PIPE,stderr=log,cwd=ROOT,env=self.env,
                text=True,bufsize=1)
        try:
            self.wait("document.readyState==='complete' && !!document.querySelector('[aria-label=设置], [role=alert], main h2')",timeout=25)
            self.booting=False
        except Exception:
            self.close()
            raise

    def close(self):
        if self.proc.poll() is None:
            self.proc.stdin.write(":quit\n")
            self.proc.stdin.flush()
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.terminate()
                self.proc.wait(timeout=5)
        self.proc.stdin.close()
        self.proc.stdout.close()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        self.close()

    def line(self, line):
        if "\n" in line or "\r" in line:
            raise ValueError("One command per line")
        self.proc.stdin.write(line+"\n")
        self.proc.stdin.flush()
        deadline=time.monotonic()+32
        while time.monotonic()<deadline:
            if not select.select([self.proc.stdout],[],[],max(0,deadline-time.monotonic()))[0]:
                break
            output=self.proc.stdout.readline()
            if not output:
                raise RuntimeError(f"Window terminated, see {self.profile}/window.log")
            if output.startswith("RESULT "):
                return output[7:].rstrip()
        raise TimeoutError("WebKit did not return a result")

    def js(self, expression):
        value=self.line(expression)
        if value.startswith("interrupted ") and self.booting:
            return None
        if not value or value=='undefined':
            return None
        result=json.loads(value)
        if isinstance(result,dict) and 'error' in result and 'stack' in result:
            raise RuntimeError(str(result))
        return result

    def wait(self, condition, timeout=10):
        deadline=time.monotonic()+timeout
        while time.monotonic()<deadline:
            value=self.js(condition)
            if value:
                return value
            time.sleep(0.075)
        raise TimeoutError(condition[:180])

    def capture(self, name):
        result=self.line(":capture "+name)
        if not result.startswith("snapshot "):
            raise RuntimeError(result)
        return self.profile/(name+".png")

    def resize(self,width,height):
        if self.line(f":size {int(width)} {int(height)}")!="size":
            raise RuntimeError("Failed to resize the WebView")
        self.wait(f"innerWidth==={int(width)} && innerHeight==={int(height)}")

    def press(self, selector):
        return self.js("""(()=>{const b=%s;if(!b)return false;const r=b.getBoundingClientRect(),o={bubbles:true,cancelable:true,view:window,clientX:r.x+r.width/2,clientY:r.y+r.height/2,button:0,pointerType:'mouse',isPrimary:true};for(const e of ['pointerdown','mousedown','pointerup','mouseup','click'])b.dispatchEvent(new (e.startsWith('pointer')?PointerEvent:MouseEvent)(e,{...o,buttons:e.endsWith('down')?1:0}));return true})()"""%selector)

    def click(self, label, index=0):
        return self.press("""[...document.querySelectorAll("button,[role=button],[role=checkbox],a,[role=tab],[role=menuitem],[role=option],[role=switch]")].filter(n=>n.getAttribute("aria-label")===%s||n.innerText?.trim()===%s)[%d]"""%(json.dumps(label),json.dumps(label),index))

    def text(self, value, selector=".composer-tiptap"):
        return self.js("""(()=>{const node=document.querySelector(%s);if(!node)return false;node.focus();if(node.matches('input,textarea')){node.select()}else{const r=document.createRange();r.selectNodeContents(node);const s=getSelection();s.removeAllRanges();s.addRange(r)}return document.execCommand("insertText",false,%s)})()"""%(json.dumps(selector),json.dumps(value)))


if __name__ == "__main__":
    sys.dont_write_bytecode=True
    with WebView("first-launch") as view:
        view.wait("document.querySelector('.composer-tiptap')!==null")
        print(view.profile,view.js("document.body.innerText.slice(0,110)"))
        print(view.capture("first-launch"))
