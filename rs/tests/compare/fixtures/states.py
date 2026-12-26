"""输出旧版与 RS 的截图采集计划。每项是操作目标，实际采集数据另记。"""

import argparse
import json

TOPICS = {
    "math": "矩形覆盖",
    "empty": "新话题",
    "code": "Python 枚举",
    "tool": "工具调用",
    "attachments": "附件顺序",
    "branches": "回答分支",
    "parallel": "多模型回答",
    "stopped": "停止生成",
    "error": "请求失败",
    "long": "长对话",
    "markdown": "排版与表格",
    "rejected": "拒绝工具",
    "archive": "已归档的证明",
}
FILES = "01.txt、02.png、03.pdf"
DRAFT = "请用 Python 验证这组排列。"
STATES = {
    "对话": [
        ("empty", "空白话题", "新话题"),
        ("math", "思考收起，行内和块级公式", "矩形覆盖"),
        ("reasoning", "展开思考过程", "矩形覆盖"),
        ("sidebar-hidden", "隐藏侧栏", "矩形覆盖"),
        ("usage", "展开用量详情", "矩形覆盖"),
        ("markdown", "标题、引用、列表和表格", "排版与表格"),
        ("long", "长对话末尾", "长对话"),
        ("long-scroll", "向上滚动至第 24 轮", "长对话"),
        ("branches", "当前分支", "回答分支"),
        ("branch-prev", "上一分支", "回答分支"),
        ("parallel", "并排回答", "多模型回答"),
        ("stopped", "手动停止后保留的正文", "停止生成"),
        ("error", "显示请求错误", "请求失败"),
    ],
    "代码与工具": [
        ("code", "展开 Python 代码", "Python 枚举"),
        ("code-collapsed", "折叠 Python 代码", "Python 枚举"),
        ("code-output", "手动运行代码并查看结果", "Python 枚举"),
        ("tool", "工具结果收起", "工具调用"),
        ("tool-open", "展开参数与计算结果", "工具调用"),
        ("rejected", "查看拒绝执行的工具", "拒绝工具"),
    ],
    "消息操作": [
        ("hover-user", "悬停提问", "矩形覆盖"),
        ("hover-assistant", "悬停回答", "矩形覆盖"),
        ("edit-user", "编辑提问，保留原文", "矩形覆盖"),
        ("edit-assistant", "编辑回答，保留原文", "矩形覆盖"),
        ("delete-message", "删除回答，停在确认步骤", "矩形覆盖"),
    ],
    "输入与附件": [
        ("draft", "输入草稿，不发送", DRAFT),
        ("draft-multiline", "多行草稿，不发送", DRAFT + "\n请逐步解释。"),
        ("draft-files", "依次添加文本、图片和 PDF，不发送", FILES),
        ("attachments", "查看已保存的三份附件", "附件顺序"),
    ],
    "模型选择": [
        ("models", "打开模型选择", "矩形覆盖"),
        ("models-search", "搜索模型", "Astra"),
        ("models-none", "搜索无结果", "no-such-model-235"),
        ("models-multi", "选择并排回答", "DeepSeek Flash 1214 · OpenRouter、GPT-6.3 Astra"),
        ("models-pro", "选择多路径协同", "DeepSeek Flash 1214 · OpenRouter"),
        ("models-astra", "选择 Astra 推理档位", "GPT-6.3 Astra · Pro"),
    ],
    "助手与话题": [
        ("assistants", "查看助手列表", "数学家、默认助手"),
        ("assistant-new", "打开新建助手", "数学家"),
        ("assistant-edit", "打开编辑助手", "数学家"),
        ("topic-edit", "打开话题管理", "矩形覆盖"),
        ("archive", "查看归档列表", "已归档的证明"),
        ("search", "打开搜索", "矩形覆盖"),
        ("search-results", "按正文搜索", "最少矩形数"),
        ("search-empty", "搜索无结果", "未命中的词组235"),
    ],
    "设置": [
        ("settings", "打开设置", "矩形覆盖"),
        ("settings-provider", "查看模型供应商", "OpenRouter"),
        ("settings-proxy", "查看代理设置", "系统代理"),
        ("mcp", "打开 MCP 配置", "未添加外部服务"),
        ("mcp-stdio", "新建标准输入输出服务", "stdio"),
        ("mcp-http", "新建流式 HTTP 服务", "Streamable HTTP"),
        ("mcp-tools", "发现并展开工具参数", "gcd"),
        ("mcp-tool-disabled", "停用单个工具并重开", "gcd"),
        ("mcp-resource", "读取运算次数", "math://stats"),
        ("mcp-timeout", "设置请求时限并重开", "3 秒"),
        ("mcp-disabled", "停用服务的工具并重开", "数学工具"),
    ],
}
NARROW = {"empty", "math", "reasoning", "sidebar-hidden", "code", "tool-open", "long", "attachments",
          "draft-multiline", "draft-files", "models", "settings", "search-results", "parallel", "mcp"}


def states(scale):
    for width, height in ((1160, 780), (960, 600), (560, 480)):
        for theme in ("light", "dark"):
            for group, entries in STATES.items():
                for key, title, value in entries:
                    if width != 1160 and key not in NARROW:
                        continue
                    item = dict(slug=f"{key}-{theme}-{width}", group=group, title=title,
                                input=value, theme=theme, viewport=[width, height])
                    if scale is not None:
                        item["scale"] = scale
                    if width == 560:
                        item.update(comparable=False, note="仅 RS 支持此窗口尺寸。")
                    yield item


def live_states(scale):
    from sample import QUESTION

    gcd = "请用工具计算 108 和 72 的最大公约数。"
    steps = [
        ("thinking", "只收到思考，正文尚未开始", QUESTION),
        ("partial", "正文输出到公式中间", QUESTION),
        ("stop", "按停止后保留半段正文", QUESTION),
        ("resume", "继续生成至公式完整", QUESTION),
        ("regenerate", "同一提问重新生成完成", QUESTION),
        ("reopen", "重开后查看新分支", QUESTION),
        ("approval", "等待工具审批", gcd),
        ("deny", "拒绝后收到模型答复", gcd),
        ("running", "新话题批准后等待工具", gcd),
        ("result", "工具执行完成并收到模型答复", gcd),
        ("tool-reopen", "重开后展开计算结果", gcd),
    ]
    for theme in ("light", "dark"):
        for key, title, question in steps:
            scenario = "compare" if question == QUESTION else "compare-mcp"
            item = dict(slug=f"live-{key}-{theme}-1160", title=title,
                        group="流式生成与恢复" if scenario == "compare" else "工具审批与恢复",
                        input=question, theme=theme, viewport=[1160, 780],
                        note=f"使用独立空话题和本机回放服务 {scenario}。")
            if scale is not None:
                item["scale"] = scale
            yield item


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--scale", type=float, help="仅当两版实测显示倍率一致时填写")
    scope = parser.add_mutually_exclusive_group()
    scope.add_argument("--live", action="store_true", help="只输出本机回放交互清单")
    scope.add_argument("--all", action="store_true", help="同时输出历史样本和本机回放交互清单")
    args = parser.parse_args()
    rows = [] if args.live else list(states(args.scale))
    if args.live or args.all:
        rows.extend(live_states(args.scale))
    print(json.dumps(rows, ensure_ascii=False, indent=2))
