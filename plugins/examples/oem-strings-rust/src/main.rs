//! Kiln 示例插件（Rust）：把配置里的字符串写进 SMBIOS OEM 字符串（type 11），
//! 客户机里的软件可以读到它们，比如工位号、产线号。
//!
//! 配置：
//!
//! ```toml
//! [[plugin]]
//! name = "oem-strings-rust"
//! config = { strings = ["station=7", "line=3"] }
//! ```

use std::io::Read;

use serde_json::{Value, json};

fn main() {
    // 出错时把原因写到 stderr，并以非 0 退出码退出：
    // Kiln 会拒绝启动这台虚拟机，并把 stderr 显示给用户。
    if let Err(message) = run() {
        eprintln!("{message}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    // 1. 从 stdin 读入全部输入。用 serde_json::Value 整体读写，
    //    这样计划里插件不关心的字段会原样保留、原样交回。
    let mut text = String::new();
    std::io::stdin()
        .read_to_string(&mut text)
        .map_err(|e| format!("读取输入失败：{e}"))?;
    let mut input: Value =
        serde_json::from_str(&text).map_err(|e| format!("输入不是 JSON：{e}"))?;

    // 2. 只处理自己认识的计划格式版本。
    if input["plan_version"] != 1 {
        return Err(format!("不支持的计划格式版本：{}", input["plan_version"]));
    }

    // 3. 读取并检查配置。插件名用来给自己新加的参数起 ID。
    let name = input["plugin"]["name"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let strings = input["config"]["strings"]
        .as_array()
        .ok_or("config.strings 必须是字符串列表，例如 config = { strings = [\"station=7\"] }")?;
    let mut values = Vec::new();
    for s in strings {
        let s = s.as_str().ok_or("config.strings 里只能是字符串")?;
        if s.is_empty() || s.len() > 64 || !s.chars().all(|c| (' '..='~').contains(&c)) {
            return Err(format!("「{s}」不合法：只能是 1–64 个可打印 ASCII 字符"));
        }
        // QEMU 选项里，值中的逗号要写成两个逗号。
        values.push(format!("value={}", s.replace(',', ",,")));
    }

    // 4. 修改计划：取出 plan，在 qemu.args 里插入一个新参数。
    let mut plan = input["plan"].take();
    let mut warnings: Vec<String> = Vec::new();
    if values.is_empty() {
        // 不是错误，只提醒用户：虚拟机照常启动。
        warnings.push("config.strings 是空的，没有写入 OEM 字符串".into());
    } else {
        let args = plan["qemu"]["args"]
            .as_array_mut()
            .ok_or("计划里没有 qemu.args")?;
        // 新参数的 ID 以「插件名:」开头，不会和 Kiln 或其他插件冲突。
        // 不用写 source：Kiln 会比对前后差异，自己标注来源。
        let arg = json!({
            "id": format!("{name}:type11"),
            "flag": "-smbios",
            "value": format!("type=11,{}", values.join(",")),
        });
        // 插在最后一个 -smbios 后面，让命令行更好读；没有就放到最后。
        let at = args
            .iter()
            .rposition(|a| a["flag"] == "-smbios")
            .map_or(args.len(), |i| i + 1);
        args.insert(at, arg);
    }

    // 5. 把完整的计划和警告写到 stdout，然后正常退出（退出码 0）。
    let output = json!({ "plan": plan, "warnings": warnings });
    serde_json::to_writer(std::io::stdout().lock(), &output)
        .map_err(|e| format!("写出结果失败：{e}"))?;
    Ok(())
}
