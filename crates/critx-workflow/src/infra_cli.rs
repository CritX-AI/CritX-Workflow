//! CLI subcommand parser for `critx-workflow infra`.

use clap::{Args, Subcommand, ValueEnum};
use critx_workflow::{
    RepositoryRoot,
    infra::{DiagramDepth, InfraFormat, InfraRequest, execute},
    terminal::{self, diagnostic},
};
use std::process::ExitCode;

#[derive(Debug, Args)]
pub(super) struct InfraCli {
    #[command(subcommand)]
    action: Action,
}

#[derive(Debug, Subcommand)]
enum Action {
    /// Scaffold a hardened runner and verification-infrastructure manifest and plan.
    Init {
        /// Fresh directory outside `.critx` for the scaffolded manifest and plan.
        #[arg(long, value_name = "NEW_DIR")]
        output: String,
        /// Deployment manifest format to scaffold.
        #[arg(long, value_enum, default_value_t = CliFormat::Compose)]
        format: CliFormat,
        /// Logical runner cell identifier.
        #[arg(long, default_value = "verify-cell")]
        cell: String,
        /// Include a loopback-bound verification `PostgreSQL` service.
        #[arg(long)]
        with_postgres: bool,
        /// Include the offline CERT service. Use a multi-service format, not a standalone Pod.
        #[arg(long)]
        with_validators: bool,
    },
    /// Transform infrastructure manifests with `ReGen`, check rollout waves, and stage or apply.
    Setup {
        /// Source runner or verification-infrastructure specification.
        #[arg(long, value_name = "FILE")]
        input: String,
        /// Source format of `--input`.
        #[arg(long, value_enum)]
        from: CliFormat,
        /// Comma-separated target deployment formats to emit.
        #[arg(long, value_enum, value_delimiter = ',', num_args = 1..=13)]
        to: Vec<CliFormat>,
        /// Fresh output directory outside `.critx` for the inventory-bound bundle.
        #[arg(long, value_name = "NEW_DIR")]
        output: String,
        /// Explicit absolute path to the `regen` executable.
        #[arg(long, value_name = "ABS_PATH")]
        regen: Option<String>,
        /// Logical runner cell identifier.
        #[arg(long, default_value = "verify-cell")]
        cell: String,
        /// Optional multi-depth `ReGen` transformation and rollout diagram generation.
        #[arg(long, value_enum)]
        diagram_depth: Option<CliDepth>,
        /// Execute the target provisioner in startup-wave order after staging and verification.
        #[arg(long)]
        apply: bool,
    },
    /// Verify a staged infrastructure bundle offline against its `critx.inventory/1` manifest.
    Verify {
        /// Staged infrastructure bundle directory containing `inventory.json` and `setup.json`.
        #[arg(long, value_name = "DIR")]
        bundle: String,
    },
    /// Report staged bundle bindings and local runner-infrastructure state.
    Status {
        /// Optional staged infrastructure bundle directory to inspect.
        #[arg(long, value_name = "DIR")]
        bundle: Option<String>,
        /// Optional runner cell identifier to inspect in user state.
        #[arg(long)]
        cell: Option<String>,
        /// Emit JSON record output (default).
        #[arg(long)]
        json: bool,
    },
    /// Tear down applied runner and verification infrastructure in reverse startup-wave order.
    Teardown {
        /// Staged infrastructure bundle directory whose services should be stopped and removed.
        #[arg(long, value_name = "DIR")]
        bundle: String,
        /// Execute teardown commands; omit to inspect the reverse-wave plan without mutating the host.
        #[arg(long)]
        apply: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum CliFormat {
    Compose,
    Quadlet,
    K8s,
    Pod,
    Nixos,
    Ansible,
    Terraform,
    Puppet,
    Chef,
    Salt,
    Json,
    Yaml,
    Toml,
}

impl From<CliFormat> for InfraFormat {
    fn from(value: CliFormat) -> Self {
        match value {
            CliFormat::Compose => Self::Compose,
            CliFormat::Quadlet => Self::Quadlet,
            CliFormat::K8s => Self::K8s,
            CliFormat::Pod => Self::Pod,
            CliFormat::Nixos => Self::Nixos,
            CliFormat::Ansible => Self::Ansible,
            CliFormat::Terraform => Self::Terraform,
            CliFormat::Puppet => Self::Puppet,
            CliFormat::Chef => Self::Chef,
            CliFormat::Salt => Self::Salt,
            CliFormat::Json => Self::Json,
            CliFormat::Yaml => Self::Yaml,
            CliFormat::Toml => Self::Toml,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, ValueEnum)]
enum CliDepth {
    Summary,
    Steps,
    Structure,
    Full,
}

impl From<CliDepth> for DiagramDepth {
    fn from(value: CliDepth) -> Self {
        match value {
            CliDepth::Summary => Self::Summary,
            CliDepth::Steps => Self::Steps,
            CliDepth::Structure => Self::Structure,
            CliDepth::Full => Self::Full,
        }
    }
}

impl InfraCli {
    pub(super) fn execute(&self, root: &RepositoryRoot) -> ExitCode {
        let req = match &self.action {
            Action::Init {
                output,
                format,
                cell,
                with_postgres,
                with_validators,
            } => InfraRequest::Init {
                output: output.clone(),
                format: (*format).into(),
                cell: cell.clone(),
                with_postgres: *with_postgres,
                with_validators: *with_validators,
            },
            Action::Setup {
                input,
                from,
                to,
                output,
                regen,
                cell,
                diagram_depth,
                apply,
            } => InfraRequest::Setup {
                input: input.clone(),
                from: (*from).into(),
                to: to.iter().copied().map(Into::into).collect(),
                output: output.clone(),
                regen: regen.clone(),
                cell: cell.clone(),
                diagram_depth: diagram_depth.map(Into::into),
                apply: *apply,
            },
            Action::Verify { bundle } => InfraRequest::Verify {
                bundle: bundle.clone(),
            },
            Action::Status {
                bundle,
                cell,
                json: _,
            } => InfraRequest::Status {
                bundle: bundle.clone(),
                cell: cell.clone(),
            },
            Action::Teardown { bundle, apply } => InfraRequest::Teardown {
                bundle: bundle.clone(),
                apply: *apply,
            },
        };
        let outcome = execute(root, &req, false);
        if let Some(diag) = &outcome.diagnostic_line {
            diagnostic(format_args!("{diag}"));
        }
        ExitCode::from(terminal::deliver(outcome.record, outcome.exit_code))
    }
}
