//! Verify-on-import (design §5.7, §5.12.3). A pure function of the set of
//! candidate entries: same set in any order ⇒ same outcome.

use std::collections::{BTreeMap, BTreeSet};

use crate::entry::{kind, SignedEntry};
use crate::roster::Roster;

#[derive(Debug, Default)]
pub struct ImportOutcome {
    /// Accepted entries keyed `(device_id, seq)`.
    pub accepted: BTreeMap<(String, u64), SignedEntry>,
    /// Waiting on membership or an earlier seq; retried next sync.
    pub pending: Vec<SignedEntry>,
    /// Failed verification; never merged. (entry, reason)
    pub quarantined: Vec<(SignedEntry, String)>,
    /// `None` until the genesis entry is among the candidates.
    pub roster: Option<Roster>,
}

/// Run to a fixpoint: each pass accepts every entry whose author is a
/// member and whose predecessor is accepted; member entries may admit new
/// authors for the next pass.
pub fn import(team_id: &str, candidates: Vec<SignedEntry>) -> ImportOutcome {
    let mut out = ImportOutcome::default();
    let mut seen = BTreeSet::new();
    let mut remaining = Vec::new();
    for c in candidates {
        match c.entry.entry_hash() {
            Ok(hash) if hash == c.entry_hash && c.entry.schema == crate::entry::FEED_SCHEMA => {}
            _ => {
                out.quarantined.push((c, "invalid hash or schema".into()));
                continue;
            }
        }
        let identity = (c.entry_hash.clone(), c.sig.clone());
        if seen.insert(identity) {
            remaining.push(c);
        }
    }
    remaining.sort_by(|a, b| {
        (&a.entry.device_id, a.entry.seq, &a.entry_hash, &a.sig).cmp(&(
            &b.entry.device_id,
            b.entry.seq,
            &b.entry_hash,
            &b.sig,
        ))
    });
    let mut waiting = Vec::new();
    for candidate in remaining {
        if candidate.entry_hash != team_id {
            waiting.push(candidate);
            continue;
        }
        match Roster::from_genesis(&candidate) {
            Ok(roster) if out.roster.is_none() => {
                out.accepted
                    .insert((candidate.entry.device_id.clone(), 0), candidate);
                out.roster = Some(roster);
            }
            Ok(_) => {}
            Err(e) => out
                .quarantined
                .push((candidate, format!("invalid genesis: {e}"))),
        }
    }
    let mut remaining = quarantine_genesis_forks(&mut out, waiting);

    while let Some(roster) = out.roster.as_mut() {
        let (waiting, progressed) =
            run_round(roster, &mut out.accepted, &mut out.quarantined, remaining);
        remaining = waiting;
        if !progressed {
            break;
        }
    }
    out.pending = remaining;
    out
}

fn quarantine_genesis_forks(
    out: &mut ImportOutcome,
    remaining: Vec<SignedEntry>,
) -> Vec<SignedEntry> {
    let Some(roster) = &out.roster else {
        return remaining;
    };
    let Some(genesis) = out.accepted.values().next().cloned() else {
        return remaining;
    };
    let Some(author) = roster.device(&genesis.entry.device_id).cloned() else {
        return remaining;
    };
    let conflicts = |candidate: &SignedEntry| {
        candidate.entry.device_id == genesis.entry.device_id
            && candidate.entry.seq == 0
            && candidate.entry_hash != genesis.entry_hash
            && candidate.verify(&author).is_ok()
    };
    if !remaining.iter().any(&conflicts) {
        return remaining;
    }
    let (forks, rest): (Vec<_>, Vec<_>) = remaining.into_iter().partition(conflicts);
    for fork in forks {
        out.quarantined
            .push((fork, "equivocation at genesis".into()));
    }
    out.accepted.clear();
    out.roster = None;
    out.quarantined
        .push((genesis, "equivocation at genesis".into()));
    rest
}

type Accepted = BTreeMap<(String, u64), SignedEntry>;
type Quarantined = Vec<(SignedEntry, String)>;

/// One pass over the waiting candidates. Returns (still waiting, progressed?).
fn run_round(
    roster: &mut Roster,
    accepted: &mut Accepted,
    quarantined: &mut Quarantined,
    candidates: Vec<SignedEntry>,
) -> (Vec<SignedEntry>, bool) {
    let mut progressed = false;
    let mut waiting = Vec::new();
    let mut verified: BTreeMap<(String, u64), BTreeMap<String, SignedEntry>> = BTreeMap::new();
    for candidate in candidates {
        if candidate.entry.team_id != roster.team_id {
            quarantined.push((candidate, "entry names a different team".into()));
            continue;
        }
        let Some(author) = roster.device(&candidate.entry.device_id) else {
            waiting.push(candidate);
            continue;
        };
        if let Err(error) = candidate.verify(author) {
            quarantined.push((candidate, format!("verification failed: {error}")));
            continue;
        }
        verified
            .entry((candidate.entry.device_id.clone(), candidate.entry.seq))
            .or_default()
            .entry(candidate.entry_hash.clone())
            .or_insert(candidate);
    }
    for (slot, variants) in verified {
        if variants.len() > 1 {
            for candidate in variants.into_values() {
                quarantined.push((
                    candidate,
                    "equivocation: two signed entries share (device, seq)".into(),
                ));
            }
            continue;
        }
        for candidate in variants.into_values() {
            match accepted.get(&slot) {
                Some(prior) if prior.entry_hash != candidate.entry_hash => {
                    quarantined.push((candidate, "equivocation against accepted entry".into()));
                    continue;
                }
                Some(_) => continue,
                None => {}
            }
            match step(roster, accepted, &candidate) {
                Step::Accept => match apply_membership(roster, &candidate) {
                    Ok(()) => {
                        accepted.insert(slot.clone(), candidate);
                        progressed = true;
                    }
                    Err(error) => quarantined.push((candidate, format!("membership: {error}"))),
                },
                Step::Wait => waiting.push(candidate),
                Step::Reject(why) => quarantined.push((candidate, why)),
            }
        }
    }
    (waiting, progressed)
}

/// Member entries change the roster; everything else is accepted as-is.
fn apply_membership(roster: &mut Roster, c: &SignedEntry) -> crate::error::Result<()> {
    if c.entry.kind == kind::MEMBER {
        roster.apply(c)
    } else {
        Ok(())
    }
}

enum Step {
    Accept,
    Wait,
    Reject(String),
}

fn step(roster: &Roster, accepted: &BTreeMap<(String, u64), SignedEntry>, c: &SignedEntry) -> Step {
    let e = &c.entry;
    if e.team_id != roster.team_id {
        return Step::Reject("entry names a different team".into());
    }
    let Some(author) = roster.device(&e.device_id) else {
        return Step::Wait; // not (yet) a member — Co-op "future script"
    };
    if let Err(err) = c.verify(author) {
        return Step::Reject(format!("verification failed: {err}"));
    }
    let expected_prev = match e.seq.checked_sub(1) {
        None => None,
        Some(prev_seq) => match accepted.get(&(e.device_id.clone(), prev_seq)) {
            Some(p) => Some(p.entry_hash.clone()),
            None => return Step::Wait, // gap: predecessor not here yet
        },
    };
    if e.prev_entry_hash != expected_prev {
        return Step::Reject(
            "broken chain: prev_entry_hash does not match accepted predecessor".into(),
        );
    }
    Step::Accept
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{kind, next_entry, SignedEntry};
    use crate::keys::DeviceKeys;
    use crate::member::{MemberOp, Policy, Role};
    use serde_json::json;
    use std::collections::BTreeMap;

    struct World {
        ana: DeviceKeys,
        ben: DeviceKeys,
        g: SignedEntry,
        add_ben: SignedEntry,
        ben0: SignedEntry,
        ben1: SignedEntry,
    }

    fn world() -> World {
        let (ana, ben) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let gop = MemberOp::Genesis {
            team_name: "t".into(),
            member: "ana".into(),
            device: ana.public(),
            policy: Policy::default(),
        };
        let g = SignedEntry::sign(
            next_entry(
                None,
                "",
                &ana.public().device_id,
                BTreeMap::new(),
                kind::MEMBER,
                serde_json::to_value(gop).unwrap(),
            )
            .unwrap(),
            &ana,
        )
        .unwrap();
        let tid = g.entry_hash.clone();
        let aop = MemberOp::Add {
            member: "ben".into(),
            device: ben.public(),
            role: Role::Voting,
            invite_id: Some("i".into()),
        };
        let add_ben = SignedEntry::sign(
            next_entry(
                Some(&g),
                &tid,
                &ana.public().device_id,
                BTreeMap::new(),
                kind::MEMBER,
                serde_json::to_value(aop).unwrap(),
            )
            .unwrap(),
            &ana,
        )
        .unwrap();
        let ben0 = SignedEntry::sign(
            next_entry(
                None,
                &tid,
                &ben.public().device_id,
                BTreeMap::new(),
                kind::PUBLISH,
                json!({"p": 0}),
            )
            .unwrap(),
            &ben,
        )
        .unwrap();
        let ben1 = SignedEntry::sign(
            next_entry(
                Some(&ben0),
                &tid,
                &ben.public().device_id,
                BTreeMap::new(),
                kind::PUBLISH,
                json!({"p": 1}),
            )
            .unwrap(),
            &ben,
        )
        .unwrap();
        World {
            ana,
            ben,
            g,
            add_ben,
            ben0,
            ben1,
        }
    }

    #[test]
    fn order_independent_convergence() {
        let w = world();
        let tid = w.g.entry_hash.clone();
        let a = import(
            &tid,
            vec![
                w.ben1.clone(),
                w.ben0.clone(),
                w.add_ben.clone(),
                w.g.clone(),
            ],
        );
        let b = import(
            &tid,
            vec![
                w.g.clone(),
                w.add_ben.clone(),
                w.ben0.clone(),
                w.ben1.clone(),
            ],
        );
        assert_eq!(a.accepted.len(), 4);
        assert_eq!(a.accepted, b.accepted);
        assert!(a.pending.is_empty() && a.quarantined.is_empty());
        assert_eq!(
            a.roster.unwrap().role_of_device(&w.ben.public().device_id),
            Some(Role::Voting)
        );
    }

    #[test]
    fn entries_from_unknown_devices_wait() {
        let w = world();
        let out = import(&w.g.entry_hash, vec![w.g.clone(), w.ben0.clone()]);
        assert_eq!(out.accepted.len(), 1);
        assert_eq!(out.pending.len(), 1);
    }

    #[test]
    fn gaps_wait_and_forgeries_are_quarantined() {
        let w = world();
        let tid = w.g.entry_hash.clone();
        let out = import(&tid, vec![w.g.clone(), w.add_ben.clone(), w.ben1.clone()]);
        assert_eq!(
            out.pending.len(),
            1,
            "seq 1 without seq 0 is a gap, not an error"
        );

        let mut forged = w.ben0.clone();
        forged.entry.body = json!({"p": "evil"});
        let out = import(&tid, vec![w.g, w.add_ben, forged]);
        assert_eq!(out.quarantined.len(), 1);
    }

    #[test]
    fn approved_sync_does_not_let_a_forged_duplicate_hide_a_valid_entry() {
        let w = world();
        let attacker = DeviceKeys::generate().unwrap();
        let forged = SignedEntry::sign(w.ben0.entry.clone(), &attacker).unwrap();
        for entries in [
            vec![forged.clone(), w.ben0.clone()],
            vec![w.ben0.clone(), forged],
        ] {
            let mut candidates = vec![w.g.clone(), w.add_ben.clone()];
            candidates.extend(entries);
            let result = import(&w.g.entry_hash, candidates);
            assert_eq!(
                result.accepted.get(&(w.ben.public().device_id, 0)),
                Some(&w.ben0)
            );
            assert_eq!(result.quarantined.len(), 1);
        }
    }

    #[test]
    fn approved_logbook_flags_a_signed_fork_at_genesis() {
        let w = world();
        let fork = SignedEntry::sign(
            next_entry(
                None,
                &w.g.entry_hash,
                &w.ana.public().device_id,
                BTreeMap::new(),
                kind::PUBLISH,
                json!({"title":"different first entry"}),
            )
            .unwrap(),
            &w.ana,
        )
        .unwrap();
        let result = import(&w.g.entry_hash, vec![w.g.clone(), fork]);
        assert!(result.roster.is_none());
        assert!(result.accepted.is_empty());
        assert_eq!(result.quarantined.len(), 2);
    }

    #[test]
    fn equivocation_is_quarantined_not_resolved() {
        let w = world();
        let tid = w.g.entry_hash.clone();
        let twin = SignedEntry::sign(
            next_entry(
                None,
                &tid,
                &w.ben.public().device_id,
                BTreeMap::new(),
                kind::PUBLISH,
                json!({"p": "twin"}),
            )
            .unwrap(),
            &w.ben,
        )
        .unwrap();
        let out = import(
            &tid,
            vec![w.g.clone(), w.add_ben.clone(), w.ben0.clone(), twin],
        );
        assert!(out
            .quarantined
            .iter()
            .any(|(_, why)| why.contains("equivocation")));
        let _ = &w.ana;
    }
}
