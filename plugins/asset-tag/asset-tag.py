#!/usr/bin/env python3
"""Kiln 示例插件（Python）：把资产标签写进虚拟机的 SMBIOS 表。

客户机里的资产管理软件可以读到这个标签，用来识别是哪一台工控机。

配置（写在虚拟机的 TOML 里）：

    [[plugin]]
    name = "asset-tag"
    config = { tag = "LINE3-PLC-07", types = [3, 2] }

tag    必填；1–64 个可打印 ASCII 字符
types  可选；要写的 SMBIOS 类型：3 = 机箱（默认），2 = 主板

只用 Python 标准库。宿主机上要有 python3（插件运行时 PATH 只有
/usr/local/bin:/usr/bin:/bin）。
"""

import json
import sys


def fail(message):
    # 出错：原因写到 stderr，以非 0 退出码退出。
    # Kiln 会拒绝启动这台虚拟机，并把 stderr 显示给用户。
    print(message, file=sys.stderr)
    sys.exit(1)


def escape(value):
    # QEMU 选项里，值中的逗号要写成两个逗号。
    return value.replace(",", ",,")


def main():
    # 1. 从 stdin 读入全部输入：plan_version、plugin、config、host、plan、assets_dir。
    data = json.load(sys.stdin)

    # 2. 只处理自己认识的计划格式版本。
    if data["plan_version"] != 2:
        fail(f"不支持的计划格式版本：{data['plan_version']}")

    # 3. 读取并检查配置。没写 config 时它是 null，这里当作空表。
    config = data.get("config") or {}
    plan = data["plan"]
    warnings = []

    tag = config.get("tag")
    if not isinstance(tag, str) or not tag:
        fail('缺少 config.tag，例如 config = { tag = "LINE3-PLC-07" }')
    if len(tag) > 64 or not all(" " <= c <= "~" for c in tag):
        fail("config.tag 只能是 1–64 个可打印 ASCII 字符")
    types = config.get("types", [3])
    if not types or any(t not in (2, 3) for t in types):
        fail("config.types 只能包含 2（主板）和 3（机箱）")

    # 4. 修改计划。qemu.args 是参数列表，每项有 id、flag、value。
    args = plan["qemu"]["args"]
    for t in types:
        # Kiln 已经为每个类型写了一个 -smbios 参数（放序列号），ID 是
        # smbios-type2 / smbios-type3：有就在它后面追加 asset=…，
        # Kiln 会把它的来源标成 kiln+plugin:asset-tag。
        arg = next((a for a in args if a["id"] == f"smbios-type{t}"), None)
        if arg is None:
            # 没有就新加一个。自己的参数 ID 以「插件名:」开头；
            # 不用写 source，Kiln 会比对前后差异，自己标注来源。
            arg = {"id": f"asset-tag:type{t}", "flag": "-smbios", "value": f"type={t}"}
            args.append(arg)
        # value 是 QEMU 的 key=value,… 写法。先去掉已有的 asset=，再追加新的。
        parts = [p for p in arg["value"].split(",") if not p.startswith("asset=")]
        if len(parts) != len(arg["value"].split(",")):
            # 警告不阻止启动，会显示在计划里。
            warnings.append(f"替换了 SMBIOS 类型 {t} 里原有的资产标签")
        arg["value"] = ",".join(parts + ["asset=" + escape(tag)])

    # 5. 把完整的计划和警告写到 stdout，然后正常退出（退出码 0）。
    json.dump({"plan": plan, "warnings": warnings}, sys.stdout)


if __name__ == "__main__":
    main()
