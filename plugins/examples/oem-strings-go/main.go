// Kiln 示例插件（Go）：把配置里的字符串写进 SMBIOS OEM 字符串（type 11），
// 客户机里的软件可以读到它们，比如工位号、产线号。
//
// 配置：
//
//	[[plugin]]
//	name = "oem-strings-go"
//	config = { strings = ["station=7", "line=3"] }
//
// 只用标准库。构建：go build -o oem-strings-go .
package main

import (
	"encoding/json"
	"fmt"
	"os"
	"strings"
)

func main() {
	// 出错时把原因写到 stderr，并以非 0 退出码退出：
	// Kiln 会拒绝启动这台虚拟机，并把 stderr 显示给用户。
	if err := run(); err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(1)
	}
}

func run() error {
	// 1. 从 stdin 读入全部输入。用 map[string]any 整体读写，
	//    这样计划里插件不关心的字段会原样保留、原样交回。
	//    UseNumber 让数字保持原样，不被转成 float64。
	dec := json.NewDecoder(os.Stdin)
	dec.UseNumber()
	var input map[string]any
	if err := dec.Decode(&input); err != nil {
		return fmt.Errorf("输入不是 JSON：%v", err)
	}

	// 2. 只处理自己认识的计划格式版本。
	if fmt.Sprint(input["plan_version"]) != "1" {
		return fmt.Errorf("不支持的计划格式版本：%v", input["plan_version"])
	}

	// 3. 读取并检查配置。插件名用来给自己新加的参数起 ID。
	name, _ := input["plugin"].(map[string]any)["name"].(string)
	config, _ := input["config"].(map[string]any)
	list, ok := config["strings"].([]any)
	if !ok {
		return fmt.Errorf(`config.strings 必须是字符串列表，例如 config = { strings = ["station=7"] }`)
	}
	var values []string
	for _, item := range list {
		s, ok := item.(string)
		if !ok {
			return fmt.Errorf("config.strings 里只能是字符串")
		}
		if !printable(s) {
			return fmt.Errorf("「%s」不合法：只能是 1–64 个可打印 ASCII 字符", s)
		}
		// QEMU 选项里，值中的逗号要写成两个逗号。
		values = append(values, "value="+strings.ReplaceAll(s, ",", ",,"))
	}

	// 4. 修改计划：在 qemu.args 里插入一个新参数。
	plan := input["plan"].(map[string]any)
	qemu := plan["qemu"].(map[string]any)
	args := qemu["args"].([]any)
	warnings := []string{}
	if len(values) == 0 {
		// 不是错误，只提醒用户：虚拟机照常启动。
		warnings = append(warnings, "config.strings 是空的，没有写入 OEM 字符串")
	} else {
		// 新参数的 ID 以「插件名:」开头，不会和 Kiln 或其他插件冲突。
		// 不用写 source：Kiln 会比对前后差异，自己标注来源。
		arg := map[string]any{
			"id":    name + ":type11",
			"flag":  "-smbios",
			"value": "type=11," + strings.Join(values, ","),
		}
		// 插在最后一个 -smbios 后面，让命令行更好读；没有就放到最后。
		at := len(args)
		for i, a := range args {
			if a.(map[string]any)["flag"] == "-smbios" {
				at = i + 1
			}
		}
		args = append(args[:at], append([]any{arg}, args[at:]...)...)
		qemu["args"] = args
	}

	// 5. 把完整的计划和警告写到 stdout，然后正常退出（退出码 0）。
	enc := json.NewEncoder(os.Stdout)
	enc.SetEscapeHTML(false)
	return enc.Encode(map[string]any{"plan": plan, "warnings": warnings})
}

// 1–64 个可打印 ASCII 字符。
func printable(s string) bool {
	if len(s) == 0 || len(s) > 64 {
		return false
	}
	for _, c := range s {
		if c < ' ' || c > '~' {
			return false
		}
	}
	return true
}
