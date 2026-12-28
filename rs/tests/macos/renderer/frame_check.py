"""核对未修改的签名窗口原图与同一次 AX 读数。仅重采画面，绝不重放输入。"""

import json
import subprocess
import time

from chat import frame
from driver import Missing
from sample import ROOT

# Count visible pixels only inside glyph, chip and media bounds on the unmodified screenshot.
INK = r"""
const sharp=require('sharp')
const items=JSON.parse(require('fs').readFileSync(0,'utf8'))
;(async()=>{
 for(const {path,scale,regions} of items){
  const {data,info}=await sharp(path).ensureAlpha().raw().toBuffer({resolveWithObject:true})
  const measured=regions.map(([x,y,w,h])=>{
   const bins=new Array(256).fill(0)
   for(let i=Math.max(0,Math.ceil(y*scale));i<Math.min(info.height,Math.floor((y+h)*scale));i++)
    for(let j=Math.max(0,Math.ceil(x*scale));j<Math.min(info.width,Math.floor((x+w)*scale));j++){
     const k=4*(i*info.width+j)
     if(data[k+3]>128) bins[(data[k]+2*data[k+1]+data[k+2])>>2]++
    }
   const mode=bins.indexOf(Math.max(...bins))
   const ink=bins.reduce((n,c,i)=>n+(Math.abs(i-mode)>40?c:0),0)
   return {background:mode,ink}
  })
  console.log(JSON.stringify(measured))
 }
})()
"""


def measure(jobs):
    call = subprocess.run(["node", "-e", INK], input=json.dumps(jobs), text=True, cwd=ROOT,
                          capture_output=True, check=True, timeout=30)
    return [json.loads(row) for row in call.stdout.splitlines()]


def relative(tree, target):
    window = next((line for line in tree.splitlines() if line.startswith("AXWindow ")), "")
    left, top, _, _ = frame(window)
    x, y, w, h = frame(target)
    return [x - left, y - top, w, h]


def inspect_frame(image, info, theme, regions):
    width, height = info["viewport"]
    # The empty title bar between the traffic lights and search button follows the theme.
    areas = [[100, 6, min(width - 200, 220), 24], *regions]
    data, = measure([dict(path=str(image), scale=info["scale"], regions=areas)])
    info["titleBarLightness"] = data[0]["background"]
    info["regions"] = [dict(rect=r, **p) for r, p in zip(regions, data[1:])]
    # Search dims the light title bar to 119. Dark title bars measure 30–60.
    if (data[0]["background"] < 90) != (theme == "dark"):
        raise Missing("窗口标题栏尚未呈现所选主题。")
    for rect, pixels in zip(regions, data[1:]):
        x, y, w, h = rect
        if w < 2 or h < 2 or x + w <= 0 or y + h <= 0 or x >= width or y >= height or pixels["ink"] < 12:
            raise Missing(f"目标区域未显示或仍为空白：{rect}")


def capture(ui, item, image, read, visible=(), verify_image=None):
    deadline = time.monotonic() + 4
    attempts = 0
    first = None
    while True:
        attempts += 1
        info = read(image)
        if info.get("screenshot") is False:
            return info
        identity = (info.get("pid"), info.get("window"), info.get("scale"))
        if identity[0] != int(ui.pid) or not identity[1] or info["viewport"] != item["viewport"]:
            raise ValueError("截图 PID、窗口号或视口不符。")
        if first is not None and identity != first:
            raise ValueError("等待画面期间窗口或倍率发生变化。")
        first = identity
        try:
            if not info.get("onscreen"):
                raise Missing("窗口在当前桌面不可见。")
            if visible or verify_image:
                ui.wait(*visible, timeout=0)
            areas = [relative(ui.tree, next(ui.lines(k))) for k in visible]
            inspect_frame(image, info, item["theme"], areas)
            if verify_image:
                verify_image(image, info)
            info["captureAttempts"] = attempts
            return info
        except Missing:
            if time.monotonic() >= deadline:
                raise
            time.sleep(.25)
