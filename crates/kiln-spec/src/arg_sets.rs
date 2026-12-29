//! Argument sets: `[[qemu.arg]]` entries with `with = "<name>"` are left out
//! of a start unless it asks for that name.

use std::collections::BTreeSet;

use crate::{Issue, VmSpec};

impl VmSpec {
    /// The names of its argument sets.
    pub fn arg_sets(&self) -> BTreeSet<&str> {
        let edits = self.qemu.arg.iter();
        edits.filter_map(|e| e.with.as_deref()).collect()
    }

    /// The configuration of a start that asks for the argument sets
    /// `names`: their entries lose `with`, so they apply like any other.
    /// The other sets stay in the list, marked as before: an added argument
    /// is named after its place in it (`user:<n>`), which must not depend
    /// on what else a start asked for. A name that is not a set of this
    /// configuration is an issue at `with[<n>]`.
    pub fn with_arg_sets(mut self, names: &[String]) -> Result<VmSpec, Vec<Issue>> {
        let known = self.arg_sets();
        let unknown: Vec<Issue> = names
            .iter()
            .enumerate()
            .filter(|(_, name)| !known.contains(name.as_str()))
            .map(|(i, name)| {
                let has = if known.is_empty() {
                    "这台虚拟机没有参数组".to_string()
                } else {
                    let known: Vec<&str> = known.iter().copied().collect();
                    format!("这台虚拟机有：{}", known.join("、"))
                };
                Issue::new(
                    &format!("with[{i}]"),
                    format!("没有叫「{name}」的参数组，{has}"),
                )
            })
            .collect();
        if !unknown.is_empty() {
            return Err(unknown);
        }
        for edit in &mut self.qemu.arg {
            if edit.with.as_ref().is_some_and(|set| names.contains(set)) {
                edit.with = None;
            }
        }
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(args: &str) -> VmSpec {
        crate::parse(&format!(
            "schema = 1\nname = \"t\"\n[cpu]\ncores = 2\n[memory]\nsize = \"2G\"\n{args}"
        ))
        .unwrap()
    }

    fn names(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    const SETS: &str = r#"
[[qemu.arg]]
id = "usb0"
set = { a = "1" }
with = "input"
[[qemu.arg]]
flag = "-device"
value = "x"
[[qemu.arg]]
id = "usb1"
remove = true
with = "input"
[[qemu.arg]]
flag = "-device"
value = "y"
with = "debug"
"#;

    #[test]
    fn a_start_gets_the_sets_it_asks_for() {
        let s = spec(SETS);
        assert_eq!(
            s.arg_sets().into_iter().collect::<Vec<_>>(),
            ["debug", "input"]
        );
        let left = |names: &[String]| -> Vec<Option<String>> {
            let s = s.clone().with_arg_sets(names).unwrap();
            s.qemu.arg.into_iter().map(|e| e.with).collect()
        };
        let set = |s: &str| Some(s.to_string());
        assert_eq!(left(&[]), [set("input"), None, set("input"), set("debug")]);
        assert_eq!(left(&names(&["input"])), [None, None, None, set("debug")]);
        // Asking twice is asking once.
        assert_eq!(
            left(&names(&["debug", "input", "debug"])),
            [None, None, None, None]
        );
    }

    #[test]
    fn a_name_that_is_no_set_is_refused() {
        let issues = spec(SETS)
            .with_arg_sets(&names(&["input", "inptu"]))
            .unwrap_err();
        assert_eq!(issues.len(), 1);
        assert_eq!(
            issues[0].to_string(),
            "with[1]：没有叫「inptu」的参数组，这台虚拟机有：debug、input"
        );
        let issues = spec("").with_arg_sets(&names(&["input"])).unwrap_err();
        assert_eq!(
            issues[0].message,
            "没有叫「input」的参数组，这台虚拟机没有参数组"
        );
    }

    #[test]
    fn a_set_has_a_plain_name() {
        for bad in ["", "Input", "two words", "-x", "a,b"] {
            let e = crate::parse(&format!(
                "schema = 1\nname = \"t\"\n[cpu]\ncores = 2\n[memory]\nsize = \"2G\"\n\
                 [[qemu.arg]]\nid = \"cpu\"\nunset = [\"x\"]\nwith = \"{bad}\"\n"
            ))
            .unwrap_err();
            assert_eq!(e.issues.len(), 1, "{bad}: {e}");
            assert_eq!(e.issues[0].path, "qemu.arg[0].with");
        }
    }
}
