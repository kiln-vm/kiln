//! The editable wire fields stay separate so validation can report all
//! issues with their original paths. Only these operations reach the plan.
use std::collections::BTreeMap;

pub enum ArgEdit<'a> {
    Add {
        flag: &'a crate::Flag,
        id: Option<&'a str>,
        value: Option<&'a str>,
    },
    Change {
        id: &'a str,
        value: Option<&'a str>,
        set: &'a BTreeMap<String, String>,
        unset: &'a [String],
    },
    Remove {
        id: &'a str,
    },
}

impl crate::ArgEdit {
    pub fn checked(&self) -> Result<ArgEdit<'_>, &'static str> {
        let id = self.id.as_deref();
        let value = self.value.as_deref();
        let options = !self.set.is_empty() || !self.unset.is_empty();
        if let Some(flag) = &self.flag {
            if self.remove || options {
                return Err("新加参数只写 flag、value 和可选的 id");
            }
            return Ok(ArgEdit::Add { flag, id, value });
        }
        let id = id.ok_or("改已有参数要写 id，新加参数要写 flag")?;
        match (self.remove, value.is_some() || options) {
            (true, true) => Err("remove 不能和 value、set、unset 一起写"),
            (false, false) => Err("没写要改什么：写 value、set、unset 或 remove"),
            (true, false) => Ok(ArgEdit::Remove { id }),
            (false, true) => Ok(ArgEdit::Change {
                id,
                value,
                set: &self.set,
                unset: &self.unset,
            }),
        }
    }
}
