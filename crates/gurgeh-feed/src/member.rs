//! Membership vocabulary (design §5.6). Phase 1 applies Genesis and Add;
//! the remaining ops are defined now so the wire format is stable, and the
//! roster rejects them until Phase 3 implements them.

use serde::{Deserialize, Serialize};

use crate::keys::PublicDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Voting,
    Observer,
}

impl Role {
    pub fn votes(self) -> bool {
        matches!(self, Role::Admin | Role::Voting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LlmPolicy {
    Any,
    LocalOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum History {
    Full,
    SinceJoin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quorum {
    Majority,
    All,
    Count(u32),
}

impl Quorum {
    /// Approvals required given `voters` voting members (never more than voters).
    pub fn required(self, voters: u32) -> u32 {
        match self {
            // A majority of n is floor(n/2)+1: 3→2, 4→3; no voters → 0.
            Quorum::Majority => {
                if voters == 0 {
                    0
                } else {
                    (voters / 2).saturating_add(1)
                }
            }
            Quorum::All => voters,
            Quorum::Count(n) => n.min(voters),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub redact: bool,
    pub llm: LlmPolicy,
    pub history: History,
    pub quorum: Quorum,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            redact: true,
            llm: LlmPolicy::Any,
            history: History::Full,
            quorum: Quorum::Majority,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum MemberOp {
    Genesis {
        team_name: String,
        member: String,
        device: PublicDevice,
        policy: Policy,
    },
    Add {
        member: String,
        device: PublicDevice,
        role: Role,
        invite_id: Option<String>,
    },
    AddDevice {
        member: String,
        device: PublicDevice,
    },
    RemoveDevice {
        device_id: String,
    },
    Remove {
        member: String,
    },
    Role {
        member: String,
        role: Role,
    },
    Policy {
        policy: Policy,
    },
    RotateKey {
        old_device_id: String,
        device: PublicDevice,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_matches_founder_decisions() {
        let p = Policy::default();
        assert!(p.redact); // OQ1
        assert_eq!(p.llm, LlmPolicy::Any);
        assert_eq!(p.history, History::Full); // OQ9
        assert_eq!(p.quorum, Quorum::Majority); // OQ4
    }

    #[test]
    fn quorum_counts() {
        assert_eq!(Quorum::Majority.required(3), 2);
        assert_eq!(Quorum::Majority.required(4), 3);
        assert_eq!(Quorum::All.required(3), 3);
        assert_eq!(Quorum::Count(5).required(3), 3); // never more than voters
        assert_eq!(Quorum::Majority.required(0), 0);
    }

    #[test]
    fn member_op_wire_format_is_tagged() {
        let op = MemberOp::Remove {
            member: "ben".into(),
        };
        assert_eq!(
            serde_json::to_value(&op).unwrap(),
            serde_json::json!({"op": "remove", "member": "ben"})
        );
    }
}
