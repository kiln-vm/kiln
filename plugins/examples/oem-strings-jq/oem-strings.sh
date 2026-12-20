#!/bin/sh
# Kiln 示例插件（shell + jq）：把配置里的字符串写进 SMBIOS OEM 字符串
# （type 11），客户机里的软件可以读到它们，比如工位号、产线号。
#
# 配置：
#   [[plugin]]
#   name = "oem-strings-jq"
#   config = { strings = ["station=7", "line=3"] }
#
# 需要宿主机上有 /usr/bin/jq。插件运行时环境变量被清空，PATH 只有
# /usr/local/bin:/usr/bin:/bin，所以只能用这几个目录里的程序。

# 任何命令失败都立即退出（退出码非 0，Kiln 拒绝启动并显示 stderr）。
set -eu

# 1. 读入全部输入，存进变量，后面要用两次。
input=$(cat)

# 2. 只处理自己认识的计划格式版本。
if [ "$(printf '%s' "$input" | jq '.plan_version')" != 2 ]; then
    echo "不支持的计划格式版本" >&2
    exit 1
fi

# 3. 检查配置：strings 必须是列表，每一项是 1–64 个可打印 ASCII 字符。
#    jq -e 在结果为 false 时返回非 0 退出码。
if ! printf '%s' "$input" | jq -e '
    (.config.strings | type) == "array"
    and all(.config.strings[]; type == "string" and test("^[ -~]{1,64}$"))
' >/dev/null; then
    echo 'config.strings 必须是字符串列表，每一项是 1–64 个可打印 ASCII 字符，例如 config = { strings = ["station=7"] }' >&2
    exit 1
fi

# 4. 修改计划并写出 {plan, warnings}。整份计划原样交回，只改需要的部分。
printf '%s' "$input" | jq -c '
  # 每个字符串写成 value=…，值里的逗号要写成两个逗号（QEMU 的转义规则）
  [.config.strings[] | "value=" + gsub(","; ",,")] as $values
  | .plugin.name as $name
  | if ($values | length) == 0 then
      # 不是错误，只提醒用户：虚拟机照常启动
      {plan: .plan, warnings: ["config.strings 是空的，没有写入 OEM 字符串"]}
    else
      # 新参数的 ID 以「插件名:」开头；不用写 source，Kiln 会自己标注
      {id: ($name + ":type11"), flag: "-smbios", value: ("type=11," + ($values | join(",")))} as $arg
      # 插在最后一个 -smbios 后面；没有就放到最后
      | (.plan.qemu.args | map(.flag) | rindex("-smbios")) as $last
      | (if $last == null then (.plan.qemu.args | length) else $last + 1 end) as $at
      | .plan.qemu.args |= (.[:$at] + [$arg] + .[$at:])
      | {plan: .plan, warnings: []}
    end
'
