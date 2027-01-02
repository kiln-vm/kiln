//! The identities a VM has had: brand, models and numbers of the computer
//! its guest sees. Each is one `[identity]` section of its configuration.
//! They are numbered in the order they came and kept in `identities.json`
//! in the VM's storage directory, so that the VM can go back to any of
//! them: unlike the configuration's history nothing is ever dropped, and a
//! number always means the same identity.

use std::path::Path;
use std::sync::Arc;

use kiln_api::{GuestIdentity, IdentityChange, Level, Plan, VmDocument, VmIdentities, VmIdentity};
use kiln_plugin::{PLUGIN_FAILED, UNKNOWN_BRAND};
use kiln_spec::{Identity, KeyPart, TextEdit, VmSpec};
use serde::{Deserialize, Serialize};

use crate::daemon::Daemon;
use crate::start::{make_plan, off_thread};
use crate::vms::{self, StoreError, WriteCheck};

const FILE: &str = "identities.json";

/// Why a VM did not get another identity; its configuration is as before.
#[derive(Debug, thiserror::Error)]
pub enum IdentityError {
    #[error("没有 {0} 号身份")]
    NotFound(u32),
    /// None of the VM's plugins offers the brand.
    #[error("{0}")]
    UnknownBrand(String),
    /// A plugin cannot give the guest this identity.
    #[error("{0}")]
    Plugin(String),
    #[error(transparent)]
    Config(#[from] StoreError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    number: u32,
    /// When the configuration first had it, in milliseconds since the Unix
    /// epoch.
    since: u64,
    identity: Identity,
}

/// A VM's identities, oldest first: what `identities.json` holds.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Register {
    identities: Vec<Entry>,
    /// Something was added since it was read.
    #[serde(skip)]
    changed: bool,
}

impl Register {
    /// The register in storage directory `dir`; `None` when there is none.
    pub fn load(dir: &Path) -> std::io::Result<Option<Register>> {
        match std::fs::read(dir.join(FILE)) {
            Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    format!("{}：{e}", dir.join(FILE).display()),
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Writes it to `dir`, if it changed.
    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        if !self.changed {
            return Ok(());
        }
        let text = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        vms::replace_file(&dir.join(FILE), &text)
    }

    /// Adds an identity under the next number, unless it has one. Without a
    /// seed it is none: the numbers it stands for are temporary.
    pub fn add(&mut self, identity: Option<Identity>, since: u64) {
        let Some(identity) = identity.filter(|i| i.seed.is_some()) else {
            return;
        };
        if self.find(&identity).is_none() {
            self.identities.push(Entry {
                number: self.identities.last().map_or(1, |e| e.number + 1),
                since,
                identity,
            });
            self.changed = true;
        }
    }

    fn find(&self, identity: &Identity) -> Option<&Entry> {
        self.identities.iter().find(|e| e.identity == *identity)
    }

    fn get(&self, number: u32) -> Option<&Entry> {
        self.identities.iter().find(|e| e.number == number)
    }
}

/// Every identity `name` has had, each with the computer the guest sees.
pub async fn list(d: &Arc<Daemon>, name: &str) -> Result<VmIdentities, IdentityError> {
    let (doc, known) = read(d, name).await?;
    let spec = doc.spec.ok_or(StoreError::Invalid(doc.issues))?;
    let mut identities = Vec::new();
    for entry in &known.identities {
        let with = VmSpec {
            identity: entry.identity.clone(),
            ..spec.clone()
        };
        let guest = guest(&make_plan(d, &with, None, None).await);
        identities.push(describe(d, &spec, entry, guest));
    }
    let runner = d.plugin_runner();
    // A plugin that cannot be opened is the `problem` of every identity.
    let brands = off_thread(move || runner.brands(&spec).unwrap_or_default()).await;
    Ok(VmIdentities { identities, brands })
}

/// Gives `name` a new identity: new numbers, and another brand when one is
/// asked for.
pub async fn create(
    d: &Arc<Daemon>,
    name: &str,
    brand: Option<String>,
) -> Result<IdentityChange, IdentityError> {
    let (doc, known) = read(d, name).await?;
    let kept = doc.spec.as_ref().and_then(|s| s.identity.brand.clone());
    let identity = Identity {
        seed: Some(vms::new_seed()?.to_string()),
        brand: brand.or(kept),
        ..Identity::default()
    };
    change(d, doc, known, identity).await
}

/// Gives `name` identity `number` again.
pub async fn switch(
    d: &Arc<Daemon>,
    name: &str,
    number: u32,
) -> Result<IdentityChange, IdentityError> {
    let (doc, known) = read(d, name).await?;
    let identity = known
        .get(number)
        .ok_or(IdentityError::NotFound(number))?
        .identity
        .clone();
    change(d, doc, known, identity).await
}

/// Puts `identity` into the configuration `doc`, once a plan shows that the
/// guest can get it.
async fn change(
    d: &Arc<Daemon>,
    doc: VmDocument,
    known: Register,
    identity: Identity,
) -> Result<IdentityChange, IdentityError> {
    let spec = doc.spec.ok_or(StoreError::Invalid(doc.issues))?;
    let text = with_identity(&doc.text, &identity).map_err(|e| StoreError::Invalid(e.issues))?;
    let next = kiln_spec::parse(&text).map_err(|e| StoreError::Invalid(e.issues))?;

    let before = make_plan(d, &spec, None, None).await;
    let after = make_plan(d, &next, None, None).await;
    let new = guest(&after)?;
    let said = plugin_warnings(&before);
    let warnings = plugin_warnings(&after)
        .into_iter()
        .filter(|w| !said.contains(w))
        .collect();

    let mut unchanged = Vec::new();
    if next.identity != spec.identity {
        let (old, new) = (before.guest_identity(), new.numbers());
        for number in old.numbers() {
            if new.contains(&number) {
                unchanged.push(number.0);
            }
        }
        let (d, name) = (d.clone(), doc.name.clone());
        let check = WriteCheck {
            revision: Some(doc.revision),
            ..WriteCheck::default()
        };
        off_thread(move || vms::write_checked(&d, &name, &text, &check)).await?;
    }

    let (_, now) = read(d, &doc.name).await?;
    let entry = now.find(&next.identity).ok_or(StoreError::Changed)?;
    if next.identity != spec.identity {
        d.machines.log().info(
            next.id.as_ref().map(|id| (id, doc.name.as_str())),
            format!("身份：换成 {} 号", entry.number),
        );
    }
    Ok(IdentityChange {
        identity: describe(d, &next, entry, Ok(new)),
        previous: known.find(&spec.identity).map(|e| e.number),
        warnings,
        unchanged,
    })
}

async fn read(d: &Arc<Daemon>, name: &str) -> Result<(VmDocument, Register), StoreError> {
    let (d, name) = (d.clone(), name.to_string());
    off_thread(move || vms::identities(&d, &name)).await
}

/// The configuration `text` with this `[identity]`; the rest stays as
/// written.
fn with_identity(text: &str, identity: &Identity) -> Result<String, kiln_spec::SpecError> {
    let Identity {
        seed,
        uuid,
        serial,
        board_serial,
        brand,
    } = identity;
    let edits = [
        ("seed", seed),
        ("uuid", uuid),
        ("serial", serial),
        ("board_serial", board_serial),
        ("brand", brand),
    ]
    .map(|(key, value)| TextEdit {
        path: vec![KeyPart::Key("identity".into()), KeyPart::Key(key.into())],
        value: value.as_deref().map(Into::into),
    });
    kiln_spec::edit_text(text, &edits)
}

/// The computer the guest sees with this plan. Not known when a plugin did
/// not do its part; whatever else is wrong with the plan does not matter.
fn guest(plan: &Plan) -> Result<GuestIdentity, IdentityError> {
    for note in plan.notes.iter().filter(|n| n.level == Level::Error) {
        match note.code.as_str() {
            UNKNOWN_BRAND => return Err(IdentityError::UnknownBrand(note.message.clone())),
            PLUGIN_FAILED => return Err(IdentityError::Plugin(note.message.clone())),
            _ => {}
        }
    }
    Ok(plan.guest_identity())
}

fn plugin_warnings(plan: &Plan) -> Vec<String> {
    plan.notes
        .iter()
        .filter(|n| n.level == Level::Warn && n.source.starts_with("plugin:"))
        .map(|n| n.message.clone())
        .collect()
}

/// `entry` of a VM whose configuration is `spec`.
fn describe(
    d: &Daemon,
    spec: &VmSpec,
    entry: &Entry,
    guest: Result<GuestIdentity, IdentityError>,
) -> VmIdentity {
    let running = spec
        .id
        .as_ref()
        .and_then(|id| d.machines.get(id))
        .and_then(|m| m.spec())
        .is_some_and(|s| s.identity == entry.identity);
    let (guest, problem) = match guest {
        Ok(g) => (Some(g), None),
        Err(e) => (None, Some(e.to_string())),
    };
    VmIdentity {
        number: entry.number,
        since: entry.since,
        current: spec.identity == entry.identity,
        running,
        guest,
        problem,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vms::{HISTORY_KEPT, keep_identity, write};

    /// A configuration whose seed is `seed` 64 times.
    fn vm(seed: char, more: &str) -> String {
        let seed = seed.to_string().repeat(64);
        format!(
            "schema = 2\nname = \"a\"\n[cpu]\ncores = 1\n[memory]\nsize = \"1G\"\n[identity]\n# ours\nseed = \"{seed}\"\n{more}"
        )
    }

    /// The number and the seed's digit of every identity.
    fn known(d: &Daemon) -> Vec<(u32, char)> {
        let (_, known) = vms::identities(d, "a").unwrap();
        let digit = |e: &Entry| e.identity.seed.as_ref().unwrap().chars().next().unwrap();
        known
            .identities
            .iter()
            .map(|e| (e.number, digit(e)))
            .collect()
    }

    fn file(d: &Daemon) -> std::path::PathBuf {
        let id = vms::id_of(d, "a").unwrap();
        d.machines.layout().vm_state(&id).join(FILE)
    }

    #[test]
    fn every_identity_keeps_its_number() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        for seed in ['1', '2', '1', '3'] {
            write(&d, "a", &vm(seed, "")).unwrap();
        }
        assert_eq!(known(&d), [(1, '1'), (2, '2'), (3, '3')]);
        // The same seed with a number or brand of its own is another one.
        write(&d, "a", &vm('3', "serial = \"X1\"\n")).unwrap();
        write(&d, "a", &vm('3', "brand = \"acme\"\n")).unwrap();
        let all = [(1, '1'), (2, '2'), (3, '3'), (4, '3'), (5, '3')];
        assert_eq!(known(&d), all);
        // The history drops old versions, the register nothing.
        for i in 0..HISTORY_KEPT + 3 {
            let text = vm('3', "").replace("1G", &format!("{}M", 256 + i));
            write(&d, "a", &text).unwrap();
        }
        let oldest = vms::history(&d, "a").unwrap().pop().unwrap();
        let oldest = vms::history_version(&d, "a", &oldest.id).unwrap();
        assert!(!oldest.text.contains("1111"), "{}", oldest.text);
        assert_eq!(known(&d), all);
    }

    #[test]
    fn the_first_register_comes_from_the_history() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        for (seed, size) in [
            ('1', "1G"),
            ('1', "2G"),
            ('2', "2G"),
            ('1', "2G"),
            ('3', "2G"),
        ] {
            write(&d, "a", &vm(seed, "").replace("1G", size)).unwrap();
        }
        // As an older kilnd leaves it: a history and no register.
        std::fs::remove_file(file(&d)).unwrap();
        let all = [(1, '1'), (2, '2'), (3, '3')];
        assert_eq!(known(&d), all);
        // A version's time is when the next one replaced it: that is when
        // the identity in the next one came.
        let mut replaced = vms::history(&d, "a").unwrap();
        replaced.reverse();
        let (_, register) = vms::identities(&d, "a").unwrap();
        let since: Vec<u64> = register.identities.iter().map(|e| e.since).collect();
        assert_eq!(since[..2], [replaced[0].time, replaced[1].time]);
        assert!(since[2] >= replaced[2].time);
        // Looking writes nothing down, saving does.
        assert!(!file(&d).exists());
        write(&d, "a", &vm('4', "")).unwrap();
        assert!(file(&d).exists());
        assert_eq!(known(&d), [(1, '1'), (2, '2'), (3, '3'), (4, '4')]);
    }

    #[test]
    fn hand_edited_files_are_not_missed() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        let id = write(&d, "a", &vm('1', "")).unwrap().spec.unwrap().id;
        let id = id.unwrap();
        let by_hand = |seed: char| {
            let text = format!("id = \"{id}\"\n{}", vm(seed, ""));
            std::fs::write(d.vm_path("a"), text).unwrap();
        };
        by_hand('2');
        assert_eq!(known(&d), [(1, '1'), (2, '2')]);
        // Starting the VM writes it down, ...
        keep_identity(&d, &id, "a").unwrap();
        by_hand('3');
        assert_eq!(known(&d), [(1, '1'), (2, '2'), (3, '3')]);
        // ... and so does saving over it.
        write(&d, "a", &vm('4', "")).unwrap();
        assert_eq!(known(&d), [(1, '1'), (2, '2'), (3, '3'), (4, '4')]);
    }

    #[test]
    fn an_unreadable_register_is_left_as_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let d = Daemon::with_config_dir(dir.path());
        write(&d, "a", &vm('1', "")).unwrap();
        std::fs::write(file(&d), "{").unwrap();
        // The configuration can still be saved.
        write(&d, "a", &vm('2', "")).unwrap();
        assert_eq!(std::fs::read_to_string(file(&d)).unwrap(), "{");
        assert!(matches!(vms::identities(&d, "a"), Err(StoreError::Io(_))));
    }

    #[test]
    fn only_the_identity_changes_in_the_text() {
        let text = vm(
            '1',
            "uuid = \"00000000-0000-4000-8000-000000000001\"\nserial = \"X1\"\n\n# the clock\n[clock]\nrtc_base = \"utc\"\n",
        );
        let new = Identity {
            seed: Some("2".repeat(64)),
            brand: Some("acme".into()),
            ..Identity::default()
        };
        let out = with_identity(&text, &new).unwrap();
        assert_eq!(
            out,
            vm(
                '2',
                "brand = \"acme\"\n\n# the clock\n[clock]\nrtc_base = \"utc\"\n"
            )
        );
        assert_eq!(kiln_spec::parse(&out).unwrap().identity, new);
    }
}
