//! Explicit operator-selected native commands.
use std::ffi::OsString;
pub fn run(args: Vec<OsString>) -> u8 {
    use crate::native::*;
    use clap::{Arg, Command};
    use critx_state::{ledger::Permission, runtime::ArtifactBinding};
    use std::io::Read;
    let arg = |id: &'static str, help: &'static str| {
        Arg::new(id).long(id).help(help).required(true).num_args(1)
    };
    let root = || arg("root", "Private provider state directory");
    let attempt = || arg("attempt", "Original attempt ID");
    let request = || arg("request", "Original request ID");
    let command = Command::new("critx-workflow native")
        .about("Operate an explicitly enrolled native provider")
        .subcommand_required(true)
        .subcommand(
            Command::new("install")
                .about("Enroll the provider")
                .arg(root())
                .arg(arg("installation", "Private installation record")),
        )
        .subcommand(
            Command::new("authorize")
                .about("Record a time-limited grant for the exact plan")
                .arg(root())
                .arg(arg("plan", "Plan file (at most 1 MiB)"))
                .arg(arg(
                    "until-ms",
                    "Expiry in milliseconds since the Unix epoch",
                ))
                .arg(arg(
                    "permissions",
                    "Comma-separated admit, execute, pause, resume or cancel permissions",
                )),
        )
        .subcommand(
            Command::new("revoke")
                .about("Revoke a native grant")
                .arg(root())
                .arg(arg("grant", "Grant ID")),
        )
        .subcommand(
            Command::new("capture")
                .about("Bind the exact bytes of a local file")
                .arg(arg("id", "Artifact ID"))
                .arg(arg("format", "Artifact format identifier"))
                .arg(arg("file", "Input file (at most 64 MiB)")),
        )
        .subcommand(
            Command::new("manifest")
                .about("Inspect a registration without enrolling it")
                .arg(arg("registration", "Registration file (at most 1 MiB)")),
        )
        .subcommand(
            Command::new("project")
                .about("Show the current attempt state")
                .arg(root())
                .arg(attempt()),
        )
        .subcommand(
            Command::new("work")
                .about("Run work for the selected attempt")
                .arg(root())
                .arg(attempt())
                .arg(arg("roots", "Private input roots record")),
        )
        .subcommand(
            Command::new("recover")
                .about("Resume the original request")
                .arg(root())
                .arg(attempt())
                .arg(request()),
        )
        .subcommand(
            Command::new("reconcile")
                .about("Resolve the original operation from its evidence")
                .arg(root())
                .arg(attempt())
                .arg(arg("activity", "Activity ID to reconcile"))
                .arg(arg("fence", "Original activity fence"))
                .arg(request())
                .arg(arg(
                    "evidence",
                    "Private observation and captured artifacts",
                ))
                .arg(
                    Arg::new("completed-at-ms")
                        .long("completed-at-ms")
                        .help("Observed completion time in milliseconds since the Unix epoch")
                        .num_args(1),
                ),
        )
        .subcommand(
            Command::new("serve")
                .about("Serve the enrolled provider over a local socket")
                .arg(root())
                .arg(arg("socket", "Local socket path"))
                .arg(arg("credential-file", "Private service credential file"))
                .arg(arg("service", "Service identifier"))
                .arg(
                    Arg::new("roots")
                        .long("roots")
                        .help("Private input roots record")
                        .num_args(1),
                ),
        );
    let matches = match command.try_get_matches_from(args) {
        Ok(m) => m,
        Err(e) => return crate::terminal::usage(&e, std::io::stderr()),
    };
    let result = (|| -> Result<Option<Vec<u8>>> {
        let (name, m) = matches.subcommand().ok_or(Error::Invalid)?;
        let value = |id: &str| {
            m.get_one::<String>(id)
                .map(String::as_str)
                .ok_or(Error::Invalid)
        };
        let file = |id: &str, max: usize| -> Result<Vec<u8>> {
            let text = value(id)?;
            let path = Path::new(text);
            if text.is_empty()
                || text.len() > 4096
                || text.chars().any(char::is_control)
                || text.contains('\\')
                || text.contains("://")
                || text
                    .as_bytes()
                    .get(..2)
                    .is_some_and(|p| p[0].is_ascii_alphabetic() && p[1] == b':')
                || text.split('/').any(|part| matches!(part, "." | ".."))
            {
                return Err(Error::Invalid);
            }
            let mut current = std::path::PathBuf::new();
            for component in path.components() {
                current.push(component.as_os_str());
                if std::fs::symlink_metadata(&current)
                    .map_err(|_| Error::Invalid)?
                    .file_type()
                    .is_symlink()
                {
                    return Err(Error::Invalid);
                }
            }
            let opened = std::fs::File::open(path).map_err(|_| Error::Invalid)?;
            let metadata = opened.metadata().map_err(|_| Error::Invalid)?;
            if !metadata.is_file() || metadata.len() > max as u64 {
                return Err(Error::Invalid);
            }
            let mut bytes = Vec::with_capacity(metadata.len() as usize);
            opened
                .take(max as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(|_| Error::Invalid)?;
            if bytes.len() > max {
                return Err(Error::Bound);
            }
            Ok(bytes)
        };
        let output = match name {
            "capture" => Some(
                critx_wire::canonical_json_bytes(&CapturedArtifact::capture(
                    value("id")?.into(),
                    value("format")?.into(),
                    &file("file", 64 * 1024 * 1024)?,
                )?)
                .map_err(|_| Error::Invalid)?,
            ),
            "manifest" => {
                let metadata: LocalInstallation =
                    decode(&file("registration", 1024 * 1024)?, 1024 * 1024)?;
                Some(
                    critx_wire::canonical_json_bytes(&serde_json::json!({
                        "format":"critx-workflow-local-installation-inspection/2",
                        "registration":metadata,"qualification":"not_verified",
                        "executable_registration":"not_created"
                    }))
                    .map_err(|_| Error::Invalid)?,
                )
            }
            "install" => {
                let bytes = custody_file(Path::new(value("installation")?), MAX_INSTALLATION)?;
                let installation: Installation = decode(&bytes, MAX_INSTALLATION)?;
                NativeProvider::install(Path::new(value("root")?), &installation)?;
                None
            }
            _ => {
                let mut host = NativeProvider::load(Path::new(value("root")?))?;
                match name {
                    "authorize" => {
                        let mut permissions = Vec::new();
                        for permission in value("permissions")?.split(',') {
                            permissions.push(match permission {
                                "admit" => Permission::Admit,
                                "execute" => Permission::Execute,
                                "pause" => Permission::Pause,
                                "resume" => Permission::Resume,
                                "cancel" => Permission::Cancel,
                                _ => return Err(Error::Invalid),
                            });
                        }
                        host.authorize_plan(
                            &file("plan", 1024 * 1024)?,
                            value("until-ms")?.parse().map_err(|_| Error::Invalid)?,
                            &permissions,
                        )?;
                        None
                    }
                    "revoke" => {
                        host.revoke_grant(value("grant")?)?;
                        None
                    }
                    "project" => Some(
                        critx_wire::canonical_json_bytes(&host.project_job(value("attempt")?)?)
                            .map_err(|_| Error::Invalid)?,
                    ),
                    "work" => {
                        host.roots = decode(
                            &custody_file(Path::new(value("roots")?), 1024 * 1024)?,
                            1024 * 1024,
                        )?;
                        host.work(value("attempt")?)?;
                        Some(
                            critx_wire::canonical_json_bytes(&host.project_job(value("attempt")?)?)
                                .map_err(|_| Error::Invalid)?,
                        )
                    }
                    "recover" => {
                        host.recover(value("attempt")?, value("request")?)?;
                        Some(
                            critx_wire::canonical_json_bytes(&host.project_job(value("attempt")?)?)
                                .map_err(|_| Error::Invalid)?,
                        )
                    }
                    "reconcile" => {
                        #[derive(serde::Deserialize)]
                        #[serde(deny_unknown_fields)]
                        struct Evidence {
                            observation: ArtifactBinding,
                            artifacts: Vec<CapturedArtifact>,
                        }
                        let evidence: Evidence = decode(
                            &custody_file(Path::new(value("evidence")?), MAX_INSTALLATION)?,
                            MAX_INSTALLATION,
                        )?;
                        let artifacts = evidence
                            .artifacts
                            .iter()
                            .map(CapturedArtifact::open)
                            .collect::<Result<Vec<_>>>()?;
                        let key = critx_wire::Key::parse(&evidence.observation.id)
                            .map_err(|_| Error::Invalid)?;
                        let id = critx_protocol::ViewId::Attempt(key.clone());
                        let supplied = artifacts
                            .iter()
                            .map(|a| critx_wire::SealedArtifact {
                                key: a.binding.id.as_str(),
                                bytes: &a.bytes,
                            })
                            .collect::<Vec<_>>();
                        let set = || {
                            critx_wire::ArtifactSet::new(&supplied, Default::default())
                                .map_err(|_| Error::Invalid)
                        };
                        let mut views = critx_protocol::BindingViews::default();
                        views.sets.insert(id.clone(), set()?);
                        views
                            .sets
                            .insert(critx_protocol::ViewId::AttemptInputs(key.clone()), set()?);
                        if let critx_protocol::Record::Run(r) = critx_protocol::decode(
                            critx_protocol::Run::FORMAT,
                            views.sets[&id].get(&key).map_err(|_| Error::Invalid)?,
                            &Default::default(),
                        )
                        .map_err(|_| Error::Invalid)?
                            && let Some(p) = r.plan
                        {
                            views
                                .sets
                                .insert(critx_protocol::ViewId::Baseline(p.key), set()?);
                        }
                        let run = critx_state::lifecycle::ValidatedRecord::read(
                            critx_protocol::Run::FORMAT,
                            id,
                            &key,
                            &views,
                            &Default::default(),
                        )
                        .map_err(|_| Error::Invalid)?;
                        if ArtifactBinding::record(run.reference()) != evidence.observation {
                            return Err(Error::Conflict);
                        }
                        let completed = m
                            .get_one::<String>("completed-at-ms")
                            .map(|s| s.parse().map_err(|_| Error::Invalid))
                            .transpose()?;
                        host.reconcile(
                            value("attempt")?,
                            value("activity")?,
                            value("fence")?.parse().map_err(|_| Error::Invalid)?,
                            value("request")?,
                            &run,
                            completed,
                            &artifacts,
                        )?;
                        Some(
                            critx_wire::canonical_json_bytes(&host.project_job(value("attempt")?)?)
                                .map_err(|_| Error::Invalid)?,
                        )
                    }
                    "serve" => {
                        let service: ArtifactBinding = decode(&file("service", 4096)?, 4096)?;
                        transport::serve(
                            Path::new(value("root")?),
                            Path::new(value("socket")?),
                            Path::new(value("credential-file")?),
                            &service,
                            m.get_one::<String>("roots").map(Path::new),
                        )?;
                        None
                    }
                    _ => return Err(Error::Invalid),
                }
            }
        };
        Ok(output)
    })();
    match result {
        Ok(Some(bytes)) => crate::terminal::native_output(&bytes, b"\n"),
        Ok(None) => 0,
        Err(error) => {
            crate::terminal::diagnostic(format_args!(
                "native: {error}; check the enrollment and original request"
            ));
            2
        }
    }
}
