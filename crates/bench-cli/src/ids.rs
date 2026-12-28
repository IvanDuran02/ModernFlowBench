//! A private run namespace plus the fixed M1 vocabulary determines every ID.
//! Constructors are intentionally one-way. No deserialization grants authority.
use crate::{Result, require};
use serde::Serialize;

pub struct Namespace<'a>(&'a str);
impl<'a> Namespace<'a> {
    pub fn checked(value: &'a str) -> Result<Self> {
        require(
            value == "demo"
                || (value.len() == 32
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())),
        )?;
        Ok(Self(value))
    }

    pub fn attempt(&self, arm: &str, rep: usize) -> Result<AttemptId> {
        require(matches!(arm, "baseline" | "current") && (1..=2).contains(&rep))?;
        Ok(AttemptId(if self.0 == "demo" {
            format!("{arm}{rep}")
        } else {
            format!("{arm}{rep}_{}", self.0)
        }))
    }
}

macro_rules! stage {
    ($ty:ident,$name:ident) => {
        #[derive(Serialize)]
        pub struct $ty(String);
        impl Namespace<'_> {
            pub fn $name(&self) -> $ty {
                $ty(format!("{}_{}", stringify!($name), self.0))
            }
        }
    };
}
stage!(InventoryId, inventory);
stage!(EnvironmentId, environment);
stage!(CandidateId, candidate);
stage!(ValidationId, validation);
stage!(SuiteId, suite);
stage!(PlanId, plan);
stage!(RunId, run);
stage!(ReportId, report);

#[derive(Serialize)]
pub struct AttemptId(String);
#[derive(Serialize)]
pub struct LeaseId(String);
#[derive(Serialize)]
pub struct GradeId(String);

impl AttemptId {
    pub fn lease(&self) -> LeaseId {
        LeaseId(format!("lease_{}", self.0))
    }
    pub fn grade(&self) -> GradeId {
        GradeId(format!("grade_{}", self.0))
    }
    pub fn slot(&self, kind: &str) -> String {
        format!("{kind}/{}", self.0)
    }
}
impl LeaseId {
    pub fn key(&self) -> &str {
        &self.0
    }
}
