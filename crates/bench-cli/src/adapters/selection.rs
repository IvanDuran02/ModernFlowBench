//! A launcher may identify a choice. Only the coordinator can confirm it.
//! Neither step is account, runtime or spending evidence.
use crate::broker::{Id, boot_ms};
use serde::{Deserialize, Serialize};
use std::{fs::File, io::Read};

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Declaration {
    pub provider: String,
    pub harness: String,
    pub model: String,
    pub effort: Option<String>,
    pub tier: Option<String>,
}

pub fn label(s: &str) -> bool {
    (1..=96).contains(&s.len())
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

impl Declaration {
    pub fn valid(&self) -> bool {
        [&self.provider, &self.harness, &self.model]
            .into_iter()
            .all(|v| label(v))
            && self.effort.as_deref().is_none_or(label)
            && self.tier.as_deref().is_none_or(label)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Debug)]
pub enum Source {
    ExplicitPreset,
    SimulatedLauncher,
    AgentRelay,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Owner {
    pub principal: Id,
    pub project: Id,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Challenge {
    pub owner: Owner,
    pub nonce: Id,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    ApprovalRequired,
    InvalidSelection,
    InvalidHandoff,
    Entropy,
}

/// Private single-use fake launcher slot. It never reads T3 state.
/// Only the reference crosses the simulated boundary.
pub struct Slot {
    challenge: Challenge,
    reference: [u8; 32],
    expires: i64,
    choice: Option<Declaration>,
}

impl Slot {
    pub fn issue(challenge: Challenge, choice: Declaration) -> Result<(Self, [u8; 32]), Refusal> {
        if !choice.valid() {
            return Err(Refusal::InvalidSelection);
        }
        let mut reference = [0; 32];
        File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut reference))
            .map_err(|_| Refusal::Entropy)?;
        Ok((
            Self {
                challenge,
                reference,
                expires: boot_ms() + 60_000,
                choice: Some(choice),
            },
            reference,
        ))
    }

    fn redeem(
        &mut self,
        challenge: Challenge,
        reference: [u8; 32],
    ) -> Result<Declaration, Refusal> {
        if self.challenge != challenge || self.reference != reference || boot_ms() >= self.expires {
            return Err(Refusal::InvalidHandoff);
        }
        self.choice.take().ok_or(Refusal::InvalidHandoff)
    }
}

#[derive(Serialize)]
pub struct Preset {
    pub(super) owner: Owner,
    pub(super) requested: Declaration,
    pub(super) source: Source,
}
impl Preset {
    pub fn requested(&self) -> &Declaration {
        &self.requested
    }
    pub fn source(&self) -> Source {
        self.source
    }
}

/// Explicit choices are already confirmed private presets. For either import
/// the user confirms the exact preview. A failed handoff cannot fall through
/// to another route. Unattended callers decline confirmation.
pub fn resolve(
    challenge: Challenge,
    explicit: Option<Declaration>,
    launcher: Option<(&mut Slot, [u8; 32])>,
    relayed: &[Declaration],
    confirm: impl FnOnce(&Declaration, Source) -> bool,
) -> Result<Preset, Refusal> {
    let (requested, source) = if let Some(preset) = explicit {
        (preset, Source::ExplicitPreset)
    } else if let Some((slot, reference)) = launcher {
        (
            slot.redeem(challenge, reference)?,
            Source::SimulatedLauncher,
        )
    } else if let [single] = relayed {
        (single.clone(), Source::AgentRelay)
    } else {
        return Err(Refusal::ApprovalRequired);
    };
    if !requested.valid() {
        return Err(Refusal::InvalidSelection);
    }
    if source != Source::ExplicitPreset && !confirm(&requested, source) {
        return Err(Refusal::ApprovalRequired);
    }
    Ok(Preset {
        owner: challenge.owner,
        requested,
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> (Challenge, Declaration) {
        (
            Challenge {
                owner: Owner {
                    principal: Id::of(b"user"),
                    project: Id::of(b"project"),
                },
                nonce: Id::of(b"challenge"),
            },
            Declaration {
                provider: "lab".into(),
                harness: "codex".into(),
                model: "astra".into(),
                effort: None,
                tier: None,
            },
        )
    }

    #[test]
    fn ambiguous_absent_or_unconfirmed_requires_approval() {
        let (c, d) = input();
        for choices in [vec![], vec![d.clone()], vec![d.clone(), d.clone()]] {
            assert!(matches!(
                resolve(c, None, None, &choices, |_, _| choices.len() != 1),
                Err(Refusal::ApprovalRequired)
            ));
        }
        let p = resolve(c, None, None, std::slice::from_ref(&d), |v, source| {
            *v == d && source == Source::AgentRelay
        })
        .unwrap();
        assert_eq!(p.source(), Source::AgentRelay);
        assert_eq!((&p.requested().effort, &p.requested().tier), (&None, &None));
        let mut invalid = d;
        invalid.model = "--resume".into();
        assert!(matches!(
            resolve(c, Some(invalid), None, &[], |_, _| true),
            Err(Refusal::InvalidSelection)
        ));
    }

    #[test]
    fn precedence_binding_expiry_and_replay() {
        let (c, d) = input();
        let (mut slot, r) = Slot::issue(c, d.clone()).unwrap();
        let p = resolve(
            c,
            Some(d.clone()),
            Some((&mut slot, r)),
            &[],
            |_, _| panic!(),
        )
        .unwrap();
        assert_eq!(p.source(), Source::ExplicitPreset);
        let mut forged = r;
        forged[0] ^= 1;
        let other = Id::of(b"wrong");
        for (challenge, reference) in [
            (c, forged),
            (Challenge { nonce: other, ..c }, r),
            (
                Challenge {
                    owner: Owner {
                        principal: other,
                        ..c.owner
                    },
                    ..c
                },
                r,
            ),
            (
                Challenge {
                    owner: Owner {
                        project: other,
                        ..c.owner
                    },
                    ..c
                },
                r,
            ),
        ] {
            assert!(matches!(
                resolve(
                    challenge,
                    None,
                    Some((&mut slot, reference)),
                    std::slice::from_ref(&d),
                    |_, _| true
                ),
                Err(Refusal::InvalidHandoff)
            ));
        }
        let p = resolve(c, None, Some((&mut slot, r)), &[], |_, _| true).unwrap();
        assert_eq!(p.source(), Source::SimulatedLauncher);
        assert!(slot.redeem(c, r).is_err());
        let (mut expired, r) = Slot::issue(c, d).unwrap();
        expired.expires = boot_ms();
        assert!(expired.redeem(c, r).is_err());
    }
}
