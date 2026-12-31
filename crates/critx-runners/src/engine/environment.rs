//! Native tool environment shared by all executors.
use super::{
    TypedValue,
    parameters::{text, unique},
};
use critx_state::{
    records::{Result, StateError},
    runtime::{ArtifactBinding, MAX_ARTIFACTS, id},
};
use serde::{Deserialize, Serialize};
pub(crate) fn artifacts(rows: &[ArtifactBinding]) -> Result<()> {
    unique(rows.iter().map(|r| r.id.as_str()), MAX_ARTIFACTS)?;
    for r in rows {
        r.validate()?;
    }
    Ok(())
}
pub(crate) fn texts(rows: &[String]) -> Result<()> {
    if rows.len() > MAX_ARTIFACTS {
        return Err(StateError::Invalid("text population"));
    }
    for v in rows {
        text(v)?;
    }
    Ok(())
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ComponentIdentity {
    pub id: String,
    pub version: Option<String>,
    pub artifact: Option<ArtifactBinding>,
    pub unavailable_reason: Option<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnvironmentVariable {
    pub name: String,
    pub value: TypedValue,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEnvironment {
    pub id: String,
    pub requested: Vec<ComponentIdentity>,
    pub observed: Vec<ComponentIdentity>,
    pub os: String,
    pub architecture: String,
    pub kernel: Option<String>,
    pub runtime: Option<ArtifactBinding>,
    pub locale: String,
    pub timezone: String,
    pub clock: String,
    pub seed: Option<String>,
    pub variables: Vec<EnvironmentVariable>,
    pub inputs: Vec<ArtifactBinding>,
    pub configurations: Vec<ArtifactBinding>,
    pub mounts: Vec<String>,
    pub network: Vec<String>,
    pub devices: Vec<String>,
    pub secret_bindings: Vec<String>,
    pub isolation_profile: String,
    pub unknowns: Vec<String>,
    pub limitations: Vec<String>,
}
impl ToolEnvironment {
    pub fn validate(&self) -> Result<()> {
        id(&self.id)?;
        for s in [
            &self.os,
            &self.architecture,
            &self.locale,
            &self.timezone,
            &self.clock,
            &self.isolation_profile,
        ] {
            id(s)?;
        }
        for value in self.kernel.iter().chain(self.seed.iter()) {
            text(value)?;
        }
        for identities in [&self.requested, &self.observed] {
            unique(identities.iter().map(|v| v.id.as_str()), MAX_ARTIFACTS)?;
            for item in identities {
                if let Some(v) = &item.version {
                    text(v)?;
                }
                if let Some(a) = &item.artifact {
                    a.validate()?;
                }
                if let Some(reason) = &item.unavailable_reason {
                    text(reason)?;
                    if reason.is_empty() {
                        return Err(StateError::Invalid("empty identity limitation"));
                    }
                }
                if item.artifact.is_none() && item.unavailable_reason.is_none() {
                    return Err(StateError::Invalid("unbound identity requires limitation"));
                }
            }
        }
        unique(self.variables.iter().map(|v| v.name.as_str()), 256)?;
        for variable in &self.variables {
            variable.value.validate()?;
        }
        for refs in [&self.inputs, &self.configurations] {
            artifacts(refs)?;
        }
        for values in [
            &self.mounts,
            &self.network,
            &self.devices,
            &self.secret_bindings,
            &self.unknowns,
            &self.limitations,
        ] {
            texts(values)?;
        }
        if let Some(runtime) = &self.runtime {
            runtime.validate()?;
        }
        Ok(())
    }
}
