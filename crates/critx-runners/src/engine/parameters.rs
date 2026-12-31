//! Native parameter bounds from the registered tool, not a portable check contract.
use critx_state::{
    records::{Result, StateError},
    runtime::{MAX_TEXT_BYTES, id},
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
pub(crate) fn text(value: &str) -> Result<()> {
    if value.len() > MAX_TEXT_BYTES || value.contains('\0') {
        return Err(StateError::Invalid("bounded text"));
    }
    Ok(())
}
pub(crate) fn unique<'a>(values: impl IntoIterator<Item = &'a str>, maximum: usize) -> Result<()> {
    let mut seen = BTreeSet::new();
    for value in values {
        id(value)?;
        if !seen.insert(value) || seen.len() > maximum {
            return Err(StateError::Invalid(
                "duplicate or excessive identity population",
            ));
        }
    }
    Ok(())
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParameterType {
    Boolean,
    Integer,
    Decimal,
    String,
    Artifact,
    Binding,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum TypedValue {
    Boolean(bool),
    Integer(String),
    Decimal(String),
    String(String),
    Artifact(String),
    Binding(String),
}
impl TypedValue {
    pub fn kind(&self) -> ParameterType {
        match self {
            Self::Boolean(_) => ParameterType::Boolean,
            Self::Integer(_) => ParameterType::Integer,
            Self::Decimal(_) => ParameterType::Decimal,
            Self::String(_) => ParameterType::String,
            Self::Artifact(_) => ParameterType::Artifact,
            Self::Binding(_) => ParameterType::Binding,
        }
    }
    pub fn byte_len(&self) -> usize {
        match self {
            Self::Boolean(true) => 4,
            Self::Boolean(false) => 5,
            Self::Integer(v)
            | Self::Decimal(v)
            | Self::String(v)
            | Self::Artifact(v)
            | Self::Binding(v) => v.len(),
        }
    }
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Boolean(_) => Ok(()),
            Self::Integer(value) => canonical_integer(value),
            Self::Decimal(value) => canonical_decimal(value),
            Self::String(value) => text(value),
            Self::Artifact(value) | Self::Binding(value) => id(value),
        }
    }
}
fn canonical_integer(value: &str) -> Result<()> {
    let digits = value.strip_prefix('-').unwrap_or(value);
    if value.len() > 128
        || digits.is_empty()
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || digits.len() > 1 && digits.starts_with('0')
        || value == "-0"
    {
        return Err(StateError::Invalid("canonical integer"));
    }
    Ok(())
}
fn canonical_decimal(value: &str) -> Result<()> {
    let Some((whole, fraction)) = value.split_once('.') else {
        return canonical_integer(value);
    };
    canonical_integer(if whole == "-0" { "0" } else { whole })?;
    if value.len() > 128
        || fraction.is_empty()
        || !fraction.bytes().all(|b| b.is_ascii_digit())
        || fraction.ends_with('0')
    {
        return Err(StateError::Invalid("canonical decimal"));
    }
    Ok(())
}

fn numeric_order(left: &str, right: &str) -> std::cmp::Ordering {
    let negative_left = left.starts_with('-');
    let negative_right = right.starts_with('-');
    if negative_left != negative_right {
        return if negative_left {
            std::cmp::Ordering::Less
        } else {
            std::cmp::Ordering::Greater
        };
    }
    let left = left.strip_prefix('-').unwrap_or(left);
    let right = right.strip_prefix('-').unwrap_or(right);
    let (left_whole, left_fraction) = left.split_once('.').unwrap_or((left, ""));
    let (right_whole, right_fraction) = right.split_once('.').unwrap_or((right, ""));
    let mut order = left_whole
        .len()
        .cmp(&right_whole.len())
        .then_with(|| left_whole.cmp(right_whole));
    if order.is_eq() {
        for index in 0..left_fraction.len().max(right_fraction.len()) {
            order = left_fraction
                .as_bytes()
                .get(index)
                .copied()
                .unwrap_or(b'0')
                .cmp(
                    &right_fraction
                        .as_bytes()
                        .get(index)
                        .copied()
                        .unwrap_or(b'0'),
                );
            if !order.is_eq() {
                break;
            }
        }
    }
    if negative_left {
        order.reverse()
    } else {
        order
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Parameter {
    pub check: String,
    pub name: String,
    pub value: TypedValue,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterRule {
    pub name: String,
    pub kind: ParameterType,
    pub required: bool,
    pub maximum_bytes: u64,
    pub minimum: Option<String>,
    pub maximum: Option<String>,
    pub permitted_values: Vec<TypedValue>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParameterSchema {
    pub rules: Vec<ParameterRule>,
}
impl ParameterSchema {
    pub fn validate(&self) -> Result<()> {
        unique(self.rules.iter().map(|r| r.name.as_str()), 32)?;
        for rule in &self.rules {
            if rule.maximum_bytes == 0
                || rule.maximum_bytes > MAX_TEXT_BYTES as u64
                || rule.permitted_values.len() > 256
            {
                return Err(StateError::Invalid("parameter bound"));
            }
            for bound in rule.minimum.iter().chain(rule.maximum.iter()) {
                match rule.kind {
                    ParameterType::Integer => canonical_integer(bound)?,
                    ParameterType::Decimal => canonical_decimal(bound)?,
                    _ => {
                        return Err(StateError::Invalid(
                            "numeric bounds on nonnumeric parameter",
                        ));
                    }
                }
            }
            if rule
                .minimum
                .as_ref()
                .zip(rule.maximum.as_ref())
                .is_some_and(|(min, max)| numeric_order(min, max).is_gt())
            {
                return Err(StateError::Invalid("inverted numeric bounds"));
            }
            for value in &rule.permitted_values {
                value.validate()?;
                if value.kind() != rule.kind {
                    return Err(StateError::Invalid("parameter rule type"));
                }
            }
        }
        Ok(())
    }
}
impl ParameterSchema {
    pub fn validate_values(&self, check: &str, parameters: &[Parameter]) -> Result<()> {
        self.validate()?;
        id(check)?;
        unique(parameters.iter().map(|p| p.name.as_str()), 32)?;
        for parameter in parameters {
            if parameter.check != check {
                return Err(StateError::Invalid("parameter check binding"));
            }
            parameter.value.validate()?;
            let rule = self
                .rules
                .iter()
                .find(|r| r.name == parameter.name)
                .ok_or(StateError::Invalid("unregistered parameter"))?;
            if rule.kind != parameter.value.kind()
                || parameter.value.byte_len() as u64 > rule.maximum_bytes
                || !rule.permitted_values.is_empty()
                    && !rule.permitted_values.contains(&parameter.value)
            {
                return Err(StateError::Invalid("parameter bounds"));
            }
            if let TypedValue::Integer(value) | TypedValue::Decimal(value) = &parameter.value
                && (rule
                    .minimum
                    .as_ref()
                    .is_some_and(|min| numeric_order(value, min).is_lt())
                    || rule
                        .maximum
                        .as_ref()
                        .is_some_and(|max| numeric_order(value, max).is_gt()))
            {
                return Err(StateError::Invalid("numeric parameter bounds"));
            }
        }
        if self
            .rules
            .iter()
            .any(|r| r.required && !parameters.iter().any(|p| p.name == r.name))
        {
            return Err(StateError::Invalid("required parameter missing"));
        }
        Ok(())
    }
}
