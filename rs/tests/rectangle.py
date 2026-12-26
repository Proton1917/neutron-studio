"""5 × 5 方格，每行每列恰有一个空格。枚举全部空格排列，求最少矩形数。"""

from itertools import permutations


def partitions(cells):
    """把一行内所有非空格拆成互不重叠的连续区间，端点从 1 开始。"""
    if not cells:
        yield frozenset()
        return
    for width, cell in enumerate(cells, 1):
        if cell != cells[0] + width - 1:
            break
        for tail in partitions(cells[width:]):
            yield tail | {(cells[0], cell)}


columns = range(1, 6)
options = {
    hole: list(partitions([col for col in columns if col != hole]))
    for hole in columns
}


def minimum(holes):
    # 相邻行中端点完全相同的区间可以延续同一矩形。其余区间各开启一个新矩形。
    previous = {frozenset(): 0}
    for hole in holes:
        previous = {
            row: min(count + len(row - above) for above, count in previous.items())
            for row in options[hole]
        }
    return min(previous.values())


answers = {holes: minimum(holes) for holes in permutations(columns)}
optimum = min(answers.values())
example = (1, 3, 5, 2, 4)
assert len(answers) == 120
assert answers[example] == optimum == 7
print(f"排列数 {len(answers)}，最少矩形数 {optimum}，排列 {example} 需要 {answers[example]} 个矩形")
