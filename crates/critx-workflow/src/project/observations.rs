//! Declare the measured environment separately from the required floor.
//! CERT examines the original streams and traces. Workflow never runs a probe.

use super::{RepositoryRoot, Result, inspect, stage::Originals};
use critx_protocol::{
    equivalence::{
        EquivalenceAuthorityBoundary, INSTRUMENTATION_EQUIVALENCE_FORMAT,
        InstrumentationEquivalence, InstrumentationKind, ProbeIsolationDeclaration, ProbeSinkKind,
        TimingEquivalenceBudget,
    },
    measurement::{
        ChannelBudget, MAX_CHANNELS, MeasurementAuthorityBoundary, MeasurementEnvironment,
        MeasurementProvenance, SampleStreamBinding, SampleStreamFormat, TARGET_MEASUREMENT_FORMAT,
        TargetMeasurement,
    },
};
use serde::{Deserialize, Deserializer, de::IntoDeserializer as _};
use serde_json::{Value, json};
use std::{num::NonZeroU64, path::PathBuf};

#[cfg(feature = "cli")]
fn token<T: serde::de::DeserializeOwned>(name: &str) -> serde_json::Result<T> {
    serde_json::from_value(Value::String(name.to_owned()))
}

// Serde enums also accept a one-key map. The MCP fields are string tokens only.
fn read_token<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<T, D::Error> {
    T::deserialize(String::deserialize(d)?.into_deserializer())
}

fn optional_token<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    read_token(d).map(Some)
}

// An explicit null must not silently remove a bound or a timing obligation.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> std::result::Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

#[derive(Debug, Deserialize)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars")
)]
struct Campaign {
    #[cfg_attr(feature = "cli", arg(long))]
    id: String,
    /// Where the observations were recorded.
    #[cfg_attr(feature = "cli", arg(long, value_parser = token::<MeasurementEnvironment>, value_name = "sil_simulation|hil_bench|embedded_target"))]
    #[cfg_attr(feature = "mcp", schemars(with = "String", extend("enum" = ["sil_simulation", "hil_bench", "embedded_target"])))]
    #[serde(deserialize_with = "read_token")]
    environment: MeasurementEnvironment,
    /// Minimum acceptable environment, independent of the recorded one.
    #[cfg_attr(feature = "cli", arg(long, value_parser = token::<MeasurementEnvironment>, value_name = "sil_simulation|hil_bench|embedded_target"))]
    #[cfg_attr(feature = "mcp", schemars(with = "String", extend("enum" = ["sil_simulation", "hil_bench", "embedded_target"])))]
    #[serde(default, deserialize_with = "optional_token")]
    required_environment: Option<MeasurementEnvironment>,
    #[cfg_attr(feature = "cli", arg(long, value_name = "NEW_DIR"))]
    output: PathBuf,
}

/// Integer channel bounds are inclusive and expressed in units of 1/scale.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars")
)]
struct ChannelInput {
    id: String,
    column: String,
    unit: String,
    scale: NonZeroU64,
    min_samples: NonZeroU64,
    #[serde(default, deserialize_with = "present")]
    #[cfg_attr(feature = "mcp", schemars(with = "i64"))]
    min_value: Option<i64>,
    #[serde(default, deserialize_with = "present")]
    #[cfg_attr(feature = "mcp", schemars(with = "i64"))]
    max_value: Option<i64>,
    #[serde(default)]
    requirement_ids: Vec<String>,
}

#[cfg(feature = "cli")]
impl std::str::FromStr for ChannelInput {
    type Err = &'static str;

    fn from_str(spec: &str) -> std::result::Result<Self, Self::Err> {
        const SYNTAX: &str = "use ID:COL:UNIT:SCALE:MIN_SAMPLES:[MIN]..[MAX][:REQ1,REQ2]";
        let mut fields = spec.split(':');
        let id = fields.next().ok_or(SYNTAX)?;
        let column = fields.next().ok_or(SYNTAX)?;
        let unit = fields.next().ok_or(SYNTAX)?;
        let scale = fields
            .next()
            .ok_or(SYNTAX)?
            .parse()
            .map_err(|_number| SYNTAX)?;
        let min_samples = fields
            .next()
            .ok_or(SYNTAX)?
            .parse()
            .map_err(|_number| SYNTAX)?;
        let (low, high) = fields
            .next()
            .and_then(|v| v.split_once(".."))
            .ok_or(SYNTAX)?;
        let bound = |v: &str| {
            (!v.is_empty())
                .then(|| v.parse())
                .transpose()
                .map_err(|_number| SYNTAX)
        };
        let requirement_ids = fields
            .next()
            .map_or_else(Vec::new, |s| s.split(',').map(str::to_owned).collect());
        if fields.next().is_some() {
            return Err(SYNTAX);
        }
        Ok(Self {
            id: id.into(),
            column: column.into(),
            unit: unit.into(),
            scale,
            min_samples,
            min_value: bound(low)?,
            max_value: bound(high)?,
            requirement_ids,
        })
    }
}

impl From<&ChannelInput> for ChannelBudget {
    fn from(c: &ChannelInput) -> Self {
        Self {
            id: c.id.clone(),
            column: c.column.clone(),
            unit: c.unit.clone(),
            scale: c.scale,
            min_samples: c.min_samples,
            min_value: c.min_value,
            max_value: c.max_value,
            requirement_ids: c.requirement_ids.clone(),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars")
)]
pub struct Measurement {
    #[serde(flatten)]
    #[cfg_attr(feature = "cli", command(flatten))]
    campaign: Campaign,
    #[cfg_attr(feature = "cli", arg(long))]
    target_id: String,
    #[cfg_attr(feature = "cli", arg(long))]
    clock_domain: String,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    artifact: String,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    stimulus: String,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    samples: String,
    /// Defaults to `telemetry_csv`.
    #[cfg_attr(feature = "cli", arg(long, value_parser = token::<SampleStreamFormat>, value_name = "telemetry_csv|jsonl"))]
    #[cfg_attr(feature = "mcp", schemars(with = "String", extend("enum" = ["telemetry_csv", "jsonl"])))]
    #[serde(default, deserialize_with = "optional_token")]
    stream_format: Option<SampleStreamFormat>,
    /// Defaults to seq.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default, deserialize_with = "present")]
    #[cfg_attr(feature = "mcp", schemars(with = "String"))]
    sequence_column: Option<String>,
    /// Defaults to `timestamp_us`.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default, deserialize_with = "present")]
    #[cfg_attr(feature = "mcp", schemars(with = "String"))]
    timestamp_column: Option<String>,
    /// Repeat for each channel. Give at least one inclusive scaled integer bound.
    #[cfg_attr(
        feature = "cli",
        arg(
            long = "channel",
            required = true,
            value_name = "ID:COL:UNIT:SCALE:MIN_SAMPLES:[MIN]..[MAX][:REQ1,REQ2]"
        )
    )]
    #[cfg_attr(feature = "mcp", schemars(length(min = 1, max = 128)))]
    channels: Vec<ChannelInput>,
}

impl Measurement {
    pub(super) fn stage(&self, root: &RepositoryRoot, mcp: bool) -> Result<Value> {
        inspect::bound(
            "measurement/max_channels",
            self.channels.len() as u64,
            MAX_CHANNELS as u64,
        )?;
        let campaign = &self.campaign;
        let mut files = Originals::new(root, &campaign.output, mcp)?;
        let record = TargetMeasurement {
            format: TARGET_MEASUREMENT_FORMAT.into(),
            id: campaign.id.clone(),
            revision: NonZeroU64::MIN,
            environment: campaign.environment,
            required_environment: campaign.required_environment,
            provenance: MeasurementProvenance {
                target_id: self.target_id.clone(),
                clock_domain: self.clock_domain.clone(),
                artifact: files.copy(&self.artifact)?,
                stimulus: files.copy(&self.stimulus)?,
            },
            samples: SampleStreamBinding {
                source: files.copy(&self.samples)?,
                stream_format: self
                    .stream_format
                    .unwrap_or(SampleStreamFormat::TelemetryCsv),
                sequence_column: self.sequence_column.as_deref().unwrap_or("seq").into(),
                timestamp_column: self
                    .timestamp_column
                    .as_deref()
                    .unwrap_or("timestamp_us")
                    .into(),
            },
            channels: self.channels.iter().map(ChannelBudget::from).collect(),
            inventory: files.inventory()?,
            authority: MeasurementAuthorityBoundary {
                target_qualified: false,
                certified: false,
                authorized: false,
            },
        };
        files.publish(
            "target-measurement.json",
            &record.encode()?,
            &record.inventory,
            &record.authority,
        )
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "cli", derive(clap::Args))]
#[cfg_attr(
    feature = "mcp",
    derive(rmcp::schemars::JsonSchema),
    schemars(crate = "rmcp::schemars")
)]
pub struct Equivalence {
    #[serde(flatten)]
    #[cfg_attr(feature = "cli", command(flatten))]
    campaign: Campaign,
    #[cfg_attr(feature = "cli", arg(long, value_parser = token::<InstrumentationKind>, value_name = "coverage|tracing|sanitizer|assertion_probes|profiling"))]
    #[cfg_attr(feature = "mcp", schemars(with = "String", extend("enum" = ["coverage","tracing","sanitizer","assertion_probes","profiling"])))]
    #[serde(deserialize_with = "read_token")]
    instrumentation_kind: InstrumentationKind,
    /// Declare isolated probes with no shared mutable control state or control-loop allocation.
    #[cfg_attr(feature = "cli", arg(long, value_parser = token::<ProbeSinkKind>, value_name = "ring_buffer|separate_uart|host_file|disabled_in_release"))]
    #[cfg_attr(feature = "mcp", schemars(with = "String", extend("enum" = ["ring_buffer","separate_uart","host_file","disabled_in_release"])))]
    #[serde(deserialize_with = "read_token")]
    probe_sink: ProbeSinkKind,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    uninstrumented_artifact: String,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    instrumented_artifact: String,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    stimulus_corpus: String,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    uninstrumented_trace: String,
    #[cfg_attr(feature = "cli", arg(long, value_name = "PATH"))]
    instrumented_trace: String,
    /// Supply both timing limits or omit the timing budget.
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default, deserialize_with = "present")]
    #[cfg_attr(feature = "mcp", schemars(with = "NonZeroU64"))]
    deadline_us: Option<NonZeroU64>,
    #[cfg_attr(feature = "cli", arg(long))]
    #[serde(default, deserialize_with = "present")]
    #[cfg_attr(feature = "mcp", schemars(with = "u64"))]
    max_overhead_us: Option<u64>,
    #[serde(default)]
    #[cfg_attr(feature = "cli", arg(long))]
    require_instrumented_within_deadline: bool,
    /// Relax the instrumented deadline outside CX-VERIFY-EQUIV.
    #[serde(default)]
    #[cfg_attr(
        feature = "cli",
        arg(long, conflicts_with = "require_instrumented_within_deadline")
    )]
    allow_instrumented_over_deadline: bool,
    #[serde(default)]
    #[cfg_attr(
        feature = "cli",
        arg(long = "requirement-id", value_name = "ID", value_delimiter = ',')
    )]
    requirement_ids: Vec<String>,
}

impl Equivalence {
    pub(super) fn stage(&self, root: &RepositoryRoot, mcp: bool) -> Result<Value> {
        if self.require_instrumented_within_deadline && self.allow_instrumented_over_deadline {
            return Err("conflicting instrumented deadline policies".into());
        }
        let timing_budget = match (self.deadline_us, self.max_overhead_us) {
            (None, None)
                if !self.require_instrumented_within_deadline
                    && !self.allow_instrumented_over_deadline =>
            {
                None
            }
            (Some(deadline_us), Some(max_overhead_us)) => Some(TimingEquivalenceBudget {
                deadline_us,
                max_overhead_us,
                require_instrumented_within_deadline: !self.allow_instrumented_over_deadline,
            }),
            _ => {
                return Err(
                    "supply both deadline_us and max_overhead_us for a timing budget".into(),
                );
            }
        };
        let campaign = &self.campaign;
        let mut files = Originals::new(root, &campaign.output, mcp)?;
        let record = InstrumentationEquivalence {
            format: INSTRUMENTATION_EQUIVALENCE_FORMAT.into(),
            id: campaign.id.clone(),
            revision: NonZeroU64::MIN,
            environment: campaign.environment,
            required_environment: campaign.required_environment,
            instrumentation_kind: self.instrumentation_kind,
            uninstrumented_artifact: files.copy(&self.uninstrumented_artifact)?,
            instrumented_artifact: files.copy(&self.instrumented_artifact)?,
            stimulus_corpus: files.copy(&self.stimulus_corpus)?,
            uninstrumented_trace: files.copy(&self.uninstrumented_trace)?,
            instrumented_trace: files.copy(&self.instrumented_trace)?,
            inventory: files.inventory()?,
            isolation: ProbeIsolationDeclaration {
                shared_mutable_control_state: false,
                allocates_in_control_loop: false,
                probe_sink: self.probe_sink,
            },
            timing_budget,
            requirement_ids: self.requirement_ids.clone(),
            authority: EquivalenceAuthorityBoundary {
                target_wcet_established: false,
                certified: false,
                authorized: false,
            },
        };
        let mut result = files.publish(
            "instrumentation-equivalence.json",
            &record.encode()?,
            &record.inventory,
            &record.authority,
        )?;
        if self.allow_instrumented_over_deadline {
            result
                .as_object_mut()
                .ok_or("missing project record")?
                .insert(
                    "policy_warning".into(),
                    json!("Outside CX-VERIFY-EQUIV: the instrumented run may exceed the deadline."),
                );
        }
        Ok(result)
    }
}
