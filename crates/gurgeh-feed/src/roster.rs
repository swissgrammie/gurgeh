//! The roster: a deterministic fold over `member` entries (design §5.6).
//! Callers feed entries in causal order (import.rs guarantees per-feed seq
//! order; Phase 3 adds cross-admin priority ordering, §5.7.4).

use std::collections::{BTreeMap, BTreeSet};

use crate::entry::{kind, SignedEntry};
use crate::error::{FeedError, Result};
use crate::keys::PublicDevice;
use crate::member::{MemberOp, Policy, Role};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberState {
    pub role: Role,
    pub devices: BTreeMap<String, PublicDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    pub team_id: String,
    pub team_name: String,
    pub policy: Policy,
    members: BTreeMap<String, MemberState>,
    consumed_invites: BTreeSet<String>,
}

impl Roster {
    /// Validate and fold the genesis entry. It must be seq 0, unchained,
    /// `team_id == ""`, signed by the device it names, and op = Genesis.
    ///
    /// # Errors
    /// `Membership` or signature errors.
    pub fn from_genesis(genesis: &SignedEntry) -> Result<Self> {
        let e = &genesis.entry;
        if e.kind != kind::MEMBER
            || e.seq != 0
            || e.prev_entry_hash.is_some()
            || !e.team_id.is_empty()
        {
            return Err(FeedError::Membership("not a genesis entry".into()));
        }
        let MemberOp::Genesis {
            team_name,
            member,
            device,
            policy,
        } = parse_op(genesis)?
        else {
            return Err(FeedError::Membership(
                "first entry must be op=genesis".into(),
            ));
        };
        genesis.verify(&device)?;
        let mut devices = BTreeMap::new();
        devices.insert(device.device_id.clone(), device);
        let mut members = BTreeMap::new();
        members.insert(
            member,
            MemberState {
                role: Role::Admin,
                devices,
            },
        );
        Ok(Self {
            team_id: genesis.entry_hash.clone(),
            team_name,
            policy,
            members,
            consumed_invites: BTreeSet::new(),
        })
    }

    pub fn device(&self, device_id: &str) -> Option<&PublicDevice> {
        self.members.values().find_map(|m| m.devices.get(device_id))
    }

    pub fn member_of_device(&self, device_id: &str) -> Option<&str> {
        self.members
            .iter()
            .find(|(_, m)| m.devices.contains_key(device_id))
            .map(|(n, _)| n.as_str())
    }

    pub fn role_of_device(&self, device_id: &str) -> Option<Role> {
        self.members
            .values()
            .find(|m| m.devices.contains_key(device_id))
            .map(|m| m.role)
    }

    pub fn admin_devices(&self) -> Vec<PublicDevice> {
        self.members
            .values()
            .filter(|m| m.role == Role::Admin)
            .flat_map(|m| m.devices.values().cloned())
            .collect()
    }

    /// Voting members (people, not devices).
    pub fn voters(&self) -> u32 {
        u32::try_from(self.members.values().filter(|m| m.role.votes()).count()).unwrap_or(u32::MAX)
    }

    pub fn members(&self) -> impl Iterator<Item = (&String, &MemberState)> {
        self.members.iter()
    }

    /// Every current device's age recipient, sorted by device id (deterministic headers).
    ///
    /// # Errors
    /// `Key` if a stored recipient fails to parse.
    pub fn recipients(&self) -> Result<Vec<age::x25519::Recipient>> {
        let mut devs: Vec<&PublicDevice> = self
            .members
            .values()
            .flat_map(|m| m.devices.values())
            .collect();
        devs.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        devs.into_iter().map(PublicDevice::recipient).collect()
    }

    /// Verify and fold a `member` entry against the current roster.
    ///
    /// # Errors
    /// `Membership` if the author lacks authority or the op is invalid.
    pub fn apply(&mut self, signed: &SignedEntry) -> Result<()> {
        let author = &signed.entry.device_id;
        if signed.entry.team_id != self.team_id {
            return Err(FeedError::Membership(
                "entry belongs to another team".into(),
            ));
        }
        if self.role_of_device(author) != Some(Role::Admin) {
            return Err(FeedError::Membership(format!("{author} is not an admin")));
        }
        if signed.entry.kind != kind::MEMBER {
            return Err(FeedError::Membership("not a membership entry".into()));
        }
        let key = self
            .device(author)
            .ok_or_else(|| FeedError::Membership("unknown author".into()))?;
        signed.verify(key)?;
        match parse_op(signed)? {
            MemberOp::Add {
                member,
                device,
                role,
                invite_id,
            } => {
                device.check_id()?;
                if self.device(&device.device_id).is_some() {
                    return Err(FeedError::Membership("device already in roster".into()));
                }
                if let Some(id) = invite_id
                    .as_ref()
                    .filter(|id| self.consumed_invites.contains(*id))
                {
                    return Err(FeedError::Membership(format!("invite {id} already used")));
                }
                if self.members.contains_key(&member) {
                    return Err(FeedError::Membership("member already exists".into()));
                }
                self.consumed_invites.extend(invite_id);
                let state = self.members.entry(member).or_insert_with(|| MemberState {
                    role,
                    devices: BTreeMap::new(),
                });
                state.devices.insert(device.device_id.clone(), device);
                Ok(())
            }
            MemberOp::Genesis { .. } => Err(FeedError::Membership("second genesis".into())),
            other => Err(FeedError::Membership(format!(
                "op not supported until Phase 3: {other:?}"
            ))),
        }
    }
}

fn parse_op(signed: &SignedEntry) -> Result<MemberOp> {
    serde_json::from_value(signed.entry.body.clone())
        .map_err(|e| FeedError::Membership(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{kind, next_entry, SignedEntry};
    use crate::keys::DeviceKeys;
    use std::collections::BTreeMap;

    pub(crate) fn genesis(ana: &DeviceKeys) -> SignedEntry {
        let op = MemberOp::Genesis {
            team_name: "payments".into(),
            member: "ana".into(),
            device: ana.public(),
            policy: Policy::default(),
        };
        let e = next_entry(
            None,
            "",
            &ana.public().device_id,
            BTreeMap::new(),
            kind::MEMBER,
            serde_json::to_value(op).unwrap(),
        )
        .unwrap();
        SignedEntry::sign(e, ana).unwrap()
    }

    fn add(
        ana: &DeviceKeys,
        prev: &SignedEntry,
        team_id: &str,
        dev: &DeviceKeys,
        role: Role,
    ) -> SignedEntry {
        let op = MemberOp::Add {
            member: "ben".into(),
            device: dev.public(),
            role,
            invite_id: Some("inv1".into()),
        };
        let e = next_entry(
            Some(prev),
            team_id,
            &ana.public().device_id,
            BTreeMap::new(),
            kind::MEMBER,
            serde_json::to_value(op).unwrap(),
        )
        .unwrap();
        SignedEntry::sign(e, ana).unwrap()
    }

    #[test]
    fn genesis_defines_team_id_and_admin() {
        let ana = DeviceKeys::generate().unwrap();
        let g = genesis(&ana);
        let r = Roster::from_genesis(&g).unwrap();
        assert_eq!(r.team_id, g.entry_hash);
        assert_eq!(r.role_of_device(&ana.public().device_id), Some(Role::Admin));
        assert_eq!(r.recipients().unwrap().len(), 1);
    }

    #[test]
    fn genesis_signed_by_someone_else_is_rejected() {
        let (ana, eve) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let mut g = genesis(&ana);
        g = SignedEntry::sign(g.entry, &eve).unwrap(); // eve signs ana's genesis
        assert!(Roster::from_genesis(&g).is_err());
    }

    #[test]
    fn admin_adds_member_and_invite_is_consumed_once() {
        let (ana, ben) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let g = genesis(&ana);
        let mut r = Roster::from_genesis(&g).unwrap();
        let a1 = add(&ana, &g, &r.team_id.clone(), &ben, Role::Voting);
        r.apply(&a1).unwrap();
        assert_eq!(
            r.role_of_device(&ben.public().device_id),
            Some(Role::Voting)
        );
        assert_eq!(r.voters(), 2);
        let a2 = add(
            &ana,
            &a1,
            &r.team_id.clone(),
            &DeviceKeys::generate().unwrap(),
            Role::Voting,
        );
        assert!(matches!(r.apply(&a2), Err(FeedError::Membership(m)) if m.contains("invite")));
    }

    #[test]
    fn approved_membership_refuses_existing_name_instead_of_inheriting_admin_role() {
        let admin = DeviceKeys::generate().unwrap();
        let guest = DeviceKeys::generate().unwrap();
        let genesis = genesis(&admin);
        let mut roster = Roster::from_genesis(&genesis).unwrap();
        let entry = next_entry(
            Some(&genesis),
            &roster.team_id,
            &admin.public().device_id,
            BTreeMap::new(),
            kind::MEMBER,
            serde_json::to_value(MemberOp::Add {
                member: "ana".into(),
                device: guest.public(),
                role: Role::Observer,
                invite_id: Some("observer-invite".into()),
            })
            .unwrap(),
        )
        .unwrap();
        assert!(roster
            .apply(&SignedEntry::sign(entry, &admin).unwrap())
            .is_err());
        assert!(roster.device(&guest.public().device_id).is_none());
    }

    #[test]
    fn approved_membership_rejects_forged_admin_signature() {
        let ana = DeviceKeys::generate().unwrap();
        let ben = DeviceKeys::generate().unwrap();
        let attacker = DeviceKeys::generate().unwrap();
        let genesis = genesis(&ana);
        let mut roster = Roster::from_genesis(&genesis).unwrap();
        let valid = add(&ana, &genesis, &roster.team_id, &ben, Role::Voting);
        let forged = SignedEntry::sign(valid.entry, &attacker).unwrap();
        assert!(roster.apply(&forged).is_err());
        assert!(roster.device(&ben.public().device_id).is_none());
    }

    #[test]
    fn non_admin_cannot_add() {
        let (ana, ben, carl) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let g = genesis(&ana);
        let mut r = Roster::from_genesis(&g).unwrap();
        let tid = r.team_id.clone();
        r.apply(&add(&ana, &g, &tid, &ben, Role::Voting)).unwrap();
        let op = MemberOp::Add {
            member: "carl".into(),
            device: carl.public(),
            role: Role::Admin,
            invite_id: None,
        };
        let e = next_entry(
            None,
            &tid,
            &ben.public().device_id,
            BTreeMap::new(),
            kind::MEMBER,
            serde_json::to_value(op).unwrap(),
        )
        .unwrap();
        assert!(r.apply(&SignedEntry::sign(e, &ben).unwrap()).is_err());
    }
}
