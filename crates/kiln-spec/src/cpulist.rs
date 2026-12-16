//! Host CPU lists in the kernel's notation: `0-3,8,10-11`.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// A sorted set of CPU numbers without duplicates.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct CpuList(Vec<u32>);

/// The largest CPU number accepted, to keep a typo like `0-99999999` from
/// allocating a huge list.
pub const MAX_CPU: u32 = 8191;

impl CpuList {
    pub fn new(cpus: impl IntoIterator<Item = u32>) -> Self {
        let mut v: Vec<u32> = cpus.into_iter().collect();
        v.sort_unstable();
        v.dedup();
        CpuList(v)
    }

    pub fn cpus(&self) -> &[u32] {
        &self.0
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn contains(&self, cpu: u32) -> bool {
        self.0.binary_search(&cpu).is_ok()
    }

    pub fn intersects(&self, other: &CpuList) -> bool {
        self.0.iter().any(|c| other.contains(*c))
    }

    /// The CPUs of `self` that are not in `other`.
    pub fn difference(&self, other: &CpuList) -> CpuList {
        CpuList(
            self.0
                .iter()
                .copied()
                .filter(|c| !other.contains(*c))
                .collect(),
        )
    }
}

impl fmt::Display for CpuList {
    /// Formats with ranges collapsed: `0-3,8`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut first = true;
        let mut i = 0;
        while i < self.0.len() {
            let start = self.0[i];
            let mut end = start;
            while i + 1 < self.0.len() && self.0[i + 1] == end + 1 {
                i += 1;
                end = self.0[i];
            }
            if !first {
                f.write_str(",")?;
            }
            first = false;
            if start == end {
                write!(f, "{start}")?;
            } else {
                write!(f, "{start}-{end}")?;
            }
            i += 1;
        }
        Ok(())
    }
}

impl FromStr for CpuList {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(CpuList::default());
        }
        let mut cpus = Vec::new();
        for part in s.split(',') {
            let part = part.trim();
            let (a, b) = match part.split_once('-') {
                Some((a, b)) => (a.trim(), b.trim()),
                None => (part, part),
            };
            let a: u32 = a
                .parse()
                .map_err(|_| format!("「{part}」不是 CPU 编号或范围"))?;
            let b: u32 = b
                .parse()
                .map_err(|_| format!("「{part}」不是 CPU 编号或范围"))?;
            if a > b {
                return Err(format!("范围「{part}」的起点大于终点"));
            }
            if b > MAX_CPU {
                return Err(format!("CPU 编号 {b} 超出上限 {MAX_CPU}"));
            }
            cpus.extend(a..=b);
        }
        Ok(CpuList::new(cpus))
    }
}

impl Serialize for CpuList {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for CpuList {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        s.parse().map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_ranges() {
        let l: CpuList = "8, 0-3,2,10-11".parse().unwrap();
        assert_eq!(l.cpus(), &[0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(l.to_string(), "0-3,8,10-11");
        assert_eq!("".parse::<CpuList>().unwrap().len(), 0);
    }

    #[test]
    fn rejects_bad_input() {
        assert!("3-1".parse::<CpuList>().is_err());
        assert!("a".parse::<CpuList>().is_err());
        assert!("0-99999".parse::<CpuList>().is_err());
    }

    #[test]
    fn set_operations() {
        let a: CpuList = "0-7".parse().unwrap();
        let b: CpuList = "4-11".parse().unwrap();
        assert!(a.intersects(&b));
        assert_eq!(a.difference(&b).to_string(), "0-3");
    }
}
