//! Per-VM hardware identity derived from the seed in the configuration.
//!
//! Each value is SHA-256(seed ‖ "kiln-identity-v1:" ‖ label), so it is
//! stable for one VM, unrelated between VMs, and never copied from the host.
//! The `v1` tag is part of the input: changing a derivation means a new tag,
//! never a silent change to existing VMs' identities.

use sha2::{Digest, Sha256};

use kiln_spec::Seed;

const TAG: &[u8] = b"kiln-identity-v1:";
const SERIAL_ALPHABET: &[u8] = b"0123456789ABCDEFGHJKLMNPQRSTUVWXYZ";

pub(crate) struct Deriver {
    seed: Seed,
}

impl Deriver {
    pub fn new(seed: Seed) -> Self {
        Deriver { seed }
    }

    fn bytes(&self, label: &str) -> [u8; 32] {
        let mut h = Sha256::new();
        h.update(self.seed.as_bytes());
        h.update(TAG);
        h.update(label.as_bytes());
        h.finalize().into()
    }

    /// A version 4 (random) UUID.
    pub fn uuid(&self) -> String {
        let mut b = self.bytes("uuid");
        b[6] = (b[6] & 0x0f) | 0x40;
        b[8] = (b[8] & 0x3f) | 0x80;
        let h: String = b[..16].iter().map(|x| format!("{x:02x}")).collect();
        format!(
            "{}-{}-{}-{}-{}",
            &h[0..8],
            &h[8..12],
            &h[12..16],
            &h[16..20],
            &h[20..32]
        )
    }

    /// Upper-case letters and digits, without I and O.
    pub fn serial(&self, label: &str, len: usize) -> String {
        self.bytes(label)
            .iter()
            .take(len)
            .map(|b| SERIAL_ALPHABET[*b as usize % SERIAL_ALPHABET.len()] as char)
            .collect()
    }

    /// A locally administered unicast MAC address.
    pub fn mac(&self, label: &str) -> String {
        let mut b = self.bytes(label);
        b[0] = (b[0] & 0xfc) | 0x02;
        b[..6]
            .iter()
            .map(|x| format!("{x:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_and_seed_dependent() {
        let a = Deriver::new(Seed::from_bytes([1; 32]));
        let b = Deriver::new(Seed::from_bytes([2; 32]));
        assert_eq!(a.uuid(), Deriver::new(Seed::from_bytes([1; 32])).uuid());
        assert_ne!(a.uuid(), b.uuid());
        assert_ne!(a.serial("disk:a", 16), a.serial("disk:b", 16));
    }

    #[test]
    fn formats() {
        let d = Deriver::new(Seed::from_bytes([7; 32]));
        let u = d.uuid();
        assert_eq!(u.len(), 36);
        assert_eq!(&u[14..15], "4");
        assert!(kiln_spec::valid_mac(&d.mac("mac:net0")));
        let first = u8::from_str_radix(&d.mac("mac:net0")[..2], 16).unwrap();
        assert_eq!(first & 0b11, 0b10, "locally administered, unicast");
        assert!(
            d.serial("serial", 12)
                .bytes()
                .all(|c| SERIAL_ALPHABET.contains(&c))
        );
    }
}
