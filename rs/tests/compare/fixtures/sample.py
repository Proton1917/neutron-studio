"""两版共用的公开合成会话。时间、模型答复、工具记录和用量都是展示输入。"""

from base64 import b64encode
from pathlib import Path

from states import TOPICS

ROOT = Path(__file__).resolve().parents[4]
CONTEXT = ROOT / ".context"
INPUT = CONTEXT / "rs-notes/composer-input"
FILES = {"01.txt": "text/plain", "02.png": "image/png", "03.pdf": "application/pdf"}
TIME = 1797609600000
PROMPT = "你是一位数学家，请说明解题思路，并核对计算结果。"
QUESTION = "在 5 × 5 方格中，每行每列各留一个空格。遍历所有空格排布，求用互不重叠的轴对齐矩形恰好覆盖其余格子所需的最少矩形数。"
THINKING = "将每一行拆成连续区间。相邻两行中端点相同的区间可以延续同一个矩形。"
ANSWER = ("共有 $5! = 120$ 种排列。逐一比较后，最少需要 **7 个矩形**。\n\n"
          "$$\\min_{\\pi \\in S_5} R(\\pi) = 7$$\n\n"
          "从 1 编号，一组最优排列为 $(1, 3, 5, 2, 4)$。")
TOOL_CODE = "from itertools import permutations\n\ncolumns = range(1, 6)\nprint(sum(1 for _ in permutations(columns)))"
CODE = """from itertools import permutations
from math import factorial


def empty_cells(order):
    return {(row, col) for row, col in enumerate(order, start=1)}


def valid(cells, indices):
    rows = {row for row, _ in cells}
    cols = {col for _, col in cells}
    return rows == cols == indices


def count_layouts(size):
    columns = range(1, size + 1)
    indices = set(columns)
    layouts = set()
    for order in permutations(columns):
        cells = empty_cells(order)
        assert valid(cells, indices)
        layouts.add(frozenset(cells))
    return len(layouts)


count = count_layouts(5)
assert count == factorial(5)
print(count)"""
MARKDOWN = ("### 计算过程\n\n> 每个矩形内不能有空格。\n\n"
            "1. 按行枚举连续区间。\n2. 合并相邻行的相同区间。\n\n"
            "| 边长 | 空格数 | 非空格数 |\n| --- | ---: | ---: |\n| 4 | 4 | 12 |\n| 5 | 5 | 20 |")
USAGE = dict(input=23, output=11, reasoning=3, cached=2, cost=None)
ZERO = dict(input=0, output=0, reasoning=0, cached=0, cost=None)


def uid(n):
    return f"02350000-0000-4000-8000-{n:012x}"


HELPER = uid(1)


def model(key, name, protocol, endpoint, api, context, pdf=False):
    return dict(id=key, name=name, protocol=protocol, endpoint=endpoint, model=api,
                temperature=None, maxTokens=None, contextWindow=context, effort=None, provider=None,
                vision=True, pdf=pdf, tools=True, retries=0, maxToolRounds=100)


ROUTER = "https://openrouter.ai/api/v1"
FLASH = model("router-flash", "DeepSeek Flash 1214 · OpenRouter", "openRouter", ROUTER,
              "deepseek/deepseek-v4.1-flash-1214", 1048576)
ASTRA = model("astra", "GPT-6.3 Astra", "responses", "https://api.openai.com/v1", "gpt-6.3-astra", 1050000, True)
MODELS = [
    FLASH,
    model("deepseek", "DeepSeek Flash", "deepSeek", "https://api.deepseek.com", "deepseek-flash", 1048576),
    ASTRA,
    model("router-astra", "GPT-6.3 Astra · OpenRouter", "openRouter", ROUTER, "openai/gpt-6.3-astra", 1050000, True),
    model("claude", "Claude Sonnet 5.5", "anthropic", "https://api.anthropic.com/v1", "claude-sonnet-5-5", 1000000, True),
    model("grok", "Grok 4.7", "xai", "https://api.x.ai/v1", "grok-4.7", 500000),
]


def originals():
    yield "01.txt", FILES["01.txt"], "甲行\n乙行\n".encode()
    yield "02.png", FILES["02.png"], (ROOT / "build/icons/128x128.png").read_bytes()
    yield "03.pdf", FILES["03.pdf"], Path(__file__).with_name("03.pdf").read_bytes()


def files():
    for name, mime, data in originals():
        yield dict(name=name, mime=mime, data=data.decode() if name.endswith(".txt") else b64encode(data).decode())


def thread(key, topic, start):
    rows = []

    def add(text, model=None, parent=None, group=None, status="complete", error=None, parts=(), attachments=()):
        index = len(rows)
        n = 1000 + 1000 * list(TOPICS).index(key) + index
        usage = USAGE if model and status == "complete" else ZERO
        row = dict(id=uid(n), topicId=topic, parentId=parent or (rows[-1]["id"] if rows else None),
                   role="assistant" if model else "user", createdAt=start + index * 10000,
                   revision=1, attemptId=uid(20000 + n), sequence=1, groupId=group, model=model,
                   system=PROMPT if model else "", segments=list(parts), attachments=list(attachments),
                   status=status, error=error, finishReason="stop" if model and status == "complete" else None,
                   usage=usage, roundUsage=[usage] if usage != ZERO else [], remainingRounds=100,
                   pro=None, rounds=[])
        if text:
            row["segments"].append(dict(kind="text", text=text))
        rows.append(row)
        return row["id"]

    if key == "math":
        add(QUESTION)
        add(ANSWER, FLASH, parts=[dict(kind="thinking", text=THINKING)])
    elif key == "code":
        add("请用 Python 统计方格的空格排列数。")
        add("可以逐一计数。\n\n```python\n" + CODE + "\n```", FLASH)
    elif key in ("tool", "rejected"):
        ok = key == "tool"
        add("请调用 Python，枚举全部空格排列并计数。")
        part = dict(kind="tool", call=dict(id="call-" + key, name="python_execute", arguments=dict(code=TOOL_CODE)),
                    status="success" if ok else "rejected", approved=ok, image=None, progress=None,
                    result="120" if ok else "用户拒绝了工具调用，工具未执行。请勿重复请求。")
        add("共 $120$ 种排列。" if ok else "已取消这次计算。", FLASH, parts=[part])
    elif key == "attachments":
        add("核对附件顺序和内容", attachments=files())
        add("依次是文本、图片和 PDF。文本有两行，分别为「甲行」和「乙行」。", ASTRA)
    elif key == "branches":
        parent = add("一共有多少种空格排列？")
        add("分支一。逐行选择空格位置，得到 $5! = 120$ 种。", FLASH)
        add("分支二。每个排列对应一个置换矩阵，共有 $120$ 种。", FLASH, parent=parent)
    elif key == "parallel":
        parent = add("每个素数都是奇数吗？")
        add("2 是偶素数，因此命题不成立。", FLASH, group=uid(18))
        add("反例是 $2$，它只有两个正因数。", ASTRA, parent=parent, group=uid(18))
    elif key == "stopped":
        add("解释这个动态规划的递推式。")
        add("设上一行的区间集合为 $A$，当前行为 $B$。此时新增的矩形", FLASH, status="stopped")
    elif key == "error":
        add("如何构造一个最优排列？")
        add("", FLASH, status="error", error="连接中断，请重试。")
    elif key == "long":
        for i in range(1, 49):
            add(f"第 {i} 轮。求前 {i} 个正整数的和。")
            add(f"由等差数列求和公式，$S_{{{i}}}=\\frac{{{i}\\times {i+1}}}{{2}}={i*(i+1)//2}$。", FLASH)
    elif key == "markdown":
        add("请用表格比较两种方格。")
        add(MARKDOWN, FLASH)
    elif key == "archive":
        add("如何证明每个空格排列对应一个置换？")
        add("每行的空格列号各不相同，因此它们恰好给出列号的一个排列。", FLASH)
    elif key != "empty":
        raise ValueError(key)
    return rows


def topics():
    for i, (key, title) in enumerate(TOPICS.items()):
        tid = uid(100 + i)
        start = TIME - i * 3600000
        rows = thread(key, tid, start)
        yield key, tid, title, start, rows
