"""将已关闭的 2.3.5 对照样本主库只读复制到隔离 RS 资料，保留旧版选中的分支。"""

import argparse
import shutil
import sqlite3
import subprocess
from contextlib import closing

from sample import HELPER, TOPICS, thread, uid
from seed import isolated


def active_branch(path):
    with closing(sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)) as db:
        db.executescript("PRAGMA query_only=ON; PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;")
        topics = db.execute("SELECT name, assistant_id FROM topic").fetchall()
        if sorted(topics) != sorted((name, HELPER) for name in TOPICS.values()):
            raise ValueError("仅支持 seed.py 生成的 13 话题公开样本。")
        tid = uid(100 + list(TOPICS).index("branches"))
        branches = [m["id"] for m in thread("branches", tid, 0) if m["role"] == "assistant"]
        current = db.execute("SELECT active_node_id FROM topic WHERE id=?", (tid,)).fetchone()
        if not current or current[0] not in branches:
            raise ValueError("回答分支与公开样本不符。")
        return branches.index(current[0]) + 1


def copy_sample(old, rs):
    src = old / "Data/cherrystudio.sqlite"
    dest = rs / "CherryStudio/Data/cherrystudio.sqlite"
    if (src.resolve() != src or not src.is_file() or src.stat().st_nlink != 1 or dest.resolve() != dest
            or rs.is_relative_to(old) or old.is_relative_to(rs)):
        raise ValueError("两套测试资料应相互独立，且不能使用链接。")
    check = subprocess.run(["/usr/sbin/lsof", "-nP", "-t", "--", src], capture_output=True)
    if (check.returncode != 1 or check.stderr or check.stdout or (old / "SingletonLock").is_symlink()
            or any(src.with_name(src.name + suffix).exists() for suffix in ("-wal", "-journal"))):
        raise ValueError("请先退出隔离旧版并等待主库完成写入。")
    before = src.stat()
    branch = active_branch(src)
    dest.parent.mkdir(parents=True)
    with src.open("rb") as source, dest.open("xb") as target:
        shutil.copyfileobj(source, target)
    dest.chmod(0o400)
    if (before.st_mtime_ns != src.stat().st_mtime_ns or before.st_size != dest.stat().st_size
            or active_branch(dest) != branch):
        raise ValueError("样本在复制期间变化，请重新选用独立目录。")
    print(f"旧版当前分支 {branch}，已生成只读样本 {dest}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--old", type=isolated, required=True, help="已由 seed.py 填充的旧版 userData")
    parser.add_argument("--rs", type=isolated, required=True, help="独立 NEUTRON_RS_DATA_DIR")
    args = parser.parse_args()
    try:
        copy_sample(args.old, args.rs)
    except (OSError, ValueError, sqlite3.Error) as error:
        parser.error(str(error))
