// SPDX-License-Identifier: SUL-1.0
//! Native CLI enrollment and custody are independent of any OCI executor or
//! check qualification. This module opens only explicitly enrolled native
//! handles, and never treats a package/request as a grant.
use super::pg_driver as postgres;
use super::*;
use crate::native::{self, custody::Custody};
use critx_state::governance::{AuthenticatedPrincipal, HostTrust};
use critx_state::records::{Subject, Validity};
use regen_build::host::HostRoot;
use std::{
    ffi::OsString,
    fs::File,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::Arc,
};
#[path = "fixtures.rs"]
pub mod fixtures;
struct FileCancellation(Option<File>);
impl Cancellation for FileCancellation {
    fn is_cancelled(&self) -> bool {
        self.0
            .as_ref()
            .is_some_and(|file| file.metadata().map_or(true, |m| m.len() != 0))
    }
}
fn cancellation(path: Option<&String>, uid: u32) -> Result<Arc<dyn Cancellation + Send + Sync>> {
    let file = path
        .map(|path| {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
                .open(path)
                .map_err(db_error)?;
            let m = file.metadata().map_err(db_error)?;
            if !m.is_file() || m.uid() != uid || m.mode() & 0o777 != 0o600 {
                return Err(invalid(
                    "trust_required",
                    "native-owned regular 0600 cancellation flag required",
                ));
            }
            Ok(file)
        })
        .transpose()?;
    Ok(Arc::new(FileCancellation(file)))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Enrollment {
    format: String,
    uid: u32,
    mission: String,
    binary: Digest,
    nonce: Digest,
}
/// Shares the sole native governance file, custody and account authenticator.
/// No registry, executor, check installation or historical authorization clock.
struct NativeAuthority {
    custody: Custody,
    trust: HostTrust,
    governance: Governance,
    _lock: File,
}
impl NativeAuthority {
    fn initialize(root: &Path, mission: &str) -> Result<()> {
        let custody = Custody::open(root, true).map_err(db_error)?;
        let _lock = custody.lock().map_err(db_error)?;
        if custody.root.join("governance.json").exists()
            || custody.root.join("enrollment.json").exists()
            || custody.root.join("database-enrollment.json").exists()
        {
            return Err(invalid(
                "target_conflict",
                "native authority root already initialized",
            ));
        }
        let now = now_ms()?;
        let (trust, actor) = native::account(custody.uid, now).map_err(db_error)?;
        let governance = Governance::initialize(mission, &actor, trust, now).map_err(db_error)?;
        let enrollment = Enrollment {
            format: "critx-workflow-db-enrollment/1".into(),
            uid: custody.uid,
            mission: mission.into(),
            binary: native::binary().map_err(db_error)?,
            nonce: native::custody::random().map_err(db_error)?,
        };
        custody
            .save("governance.json", governance.mission(), false)
            .map_err(db_error)?;
        custody
            .save("database-enrollment.json", &enrollment, false)
            .map_err(db_error)
    }
    fn load(root: &Path) -> Result<Self> {
        let custody = Custody::open(root, false).map_err(db_error)?;
        let lock = custody.lock().map_err(db_error)?;
        let now = now_ms()?;
        let mission: critx_state::records::Mission =
            custody.load("governance.json", 1 << 20).map_err(db_error)?;
        if custody.root.join("database-enrollment.json").exists() {
            let enrollment: Enrollment = custody
                .load("database-enrollment.json", 4096)
                .map_err(db_error)?;
            if enrollment.format != "critx-workflow-db-enrollment/1"
                || enrollment.uid != custody.uid
                || enrollment.binary != native::binary().map_err(db_error)?
                || enrollment.mission != mission.id
            {
                return Err(invalid(
                    "trust_required",
                    "native DB enrollment custody mismatch",
                ));
            }
        } else {
            let enrollment: native::Enrollment =
                custody.load("enrollment.json", 4096).map_err(db_error)?;
            let installation = custody
                .read("installation.json", native::MAX_INSTALLATION)
                .map_err(db_error)?;
            if enrollment.uid != custody.uid
                || enrollment.binary != native::binary().map_err(db_error)?
                || enrollment.installation != Digest::from_bytes(&installation)
            {
                return Err(invalid(
                    "trust_required",
                    "native engine enrollment custody mismatch",
                ));
            }
            let installation: native::Installation =
                native::decode(&installation, native::MAX_INSTALLATION).map_err(db_error)?;
            if installation.format != "critx-workflow-installation/2"
                || installation.mission != mission.id
            {
                return Err(invalid(
                    "trust_required",
                    "native installation format or mission mismatch",
                ));
            }
        }
        let (trust, _) = native::account(custody.uid, now).map_err(db_error)?;
        let governance =
            Governance::from_committed(mission, trust.clone(), now).map_err(db_error)?;
        native::authenticate(&trust, &governance, custody.uid, now).map_err(db_error)?;
        Ok(Self {
            custody,
            trust,
            governance,
            _lock: lock,
        })
    }
    fn actor(&self) -> Result<AuthenticatedPrincipal> {
        native::authenticate(&self.trust, &self.governance, self.custody.uid, now_ms()?)
            .map_err(db_error)
    }
    fn capability(
        &self,
        binding: &str,
        action: Action,
        bytes: &[u8],
        destination: Option<&str>,
    ) -> Result<Capability> {
        self.governance
            .authorize(
                &self.actor()?,
                &scope(
                    &self.governance.mission().id,
                    binding,
                    action,
                    bytes,
                    destination,
                ),
                now_ms()?,
            )
            .map_err(|_| {
                invalid(
                    "trust_required",
                    "current exact native database authority required",
                )
            })
    }
    fn authorize_import(&mut self, plan: &ImportPlan, until: u64) -> Result<()> {
        let now = now_ms()?;
        let actor = self.actor()?;
        let destination = format!("native:database:{}", plan.target);
        let scope = scope(
            &self.governance.mission().id,
            &plan.target,
            Action::ExternalOperation,
            plan.bytes(),
            Some(&destination),
        );
        let authority = self
            .trust
            .attest_authority(
                &self.governance,
                &actor,
                scope,
                Validity {
                    not_before: now,
                    expires: until,
                    revoked: false,
                },
                now,
            )
            .map_err(db_error)?;
        let id = format!("db-import-{}", &regen_core::sha256(plan.bytes())[..40]);
        self.governance
            .issue_authority_grant(
                &authority,
                &id,
                Subject::Principal(actor.principal().into()),
                now,
            )
            .map_err(db_error)?;
        self.custody
            .save("governance.json", self.governance.mission(), true)
            .map_err(db_error)
    }
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeBinding {
    id: String,
    generation: String,
    mode: Mode,
    connection: ConnectionSpec,
    selection: Vec<Relation>,
    policy: PathBuf,
}
#[derive(serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Source,
    FreshTarget,
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "engine", rename_all = "snake_case", deny_unknown_fields)]
enum ConnectionSpec {
    Sqlite {
        path: PathBuf,
        device: u64,
        inode: u64,
        version: String,
        source_id: String,
    },
    Postgresql {
        credential_file: PathBuf,
        schema: String,
    },
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct PgCredentials {
    socket_directory: PathBuf,
    port: u16,
    database: String,
    user: String,
    password: Option<String>,
}
fn pg_connect(path: &Path, uid: u32, readonly: bool) -> Result<postgres::Client> {
    let bytes = native::custody::private_file(path, uid, 1 << 20).map_err(db_error)?;
    let c: PgCredentials = native::decode(&bytes, 1 << 20).map_err(db_error)?;
    if !c.socket_directory.is_absolute()
        || !c.socket_directory.is_dir()
        || c.database.is_empty()
        || c.user.is_empty()
        || c.port == 0
    {
        return Err(invalid(
            "trust_required",
            "explicit local PostgreSQL socket, port, database and user required",
        ));
    }
    let mut config = postgres::Config::new();
    config
        .host_path(&c.socket_directory)
        .port(c.port)
        .dbname(&c.database)
        .user(&c.user)
        .connect_timeout(std::time::Duration::from_secs(2))
        .application_name("critx-workflow-native-db");
    if let Some(password) = &c.password {
        config.password(password);
    }
    config.options(if readonly {
        "-c default_transaction_read_only=on"
    } else {
        "-c default_transaction_read_only=off"
    });
    let socket = c.socket_directory.join(format!(".s.PGSQL.{}", c.port));
    postgres::Client::connect(&config, &socket, Limits::default())
}
fn binding_name(id: &str) -> Result<String> {
    if !regen_core::valid_id(id) || id.contains(['/', '\\']) {
        return Err(invalid("unsafe_target", "safe native binding ID required"));
    }
    Ok(format!("database-binding-{id}.json"))
}
fn plan_name(id: &str) -> Result<String> {
    if !regen_core::valid_id(id) || id.contains(['/', '\\']) {
        return Err(invalid("unsafe_target", "safe native plan ID required"));
    }
    Ok(format!("database-plan-{id}.json"))
}
fn checked_file(path: &Path, device: u64, inode: u64) -> Result<()> {
    let meta = std::fs::symlink_metadata(path).map_err(db_error)?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || meta.dev() != device
        || meta.ino() != inode
    {
        return Err(invalid(
            "target_conflict",
            "original enrolled SQLite file identity changed",
        ));
    }
    Ok(())
}
fn policy(binding: &NativeBinding, host: &NativeAuthority) -> Result<(Vec<u8>, Limits)> {
    let bytes = native::custody::private_file(&binding.policy, host.custody.uid, 1 << 20)
        .map_err(db_error)?;
    let cancel = regen_core::NeverCancel;
    let budget = Budget::new(Limits::default(), &cancel)?;
    let (_, limits) = regen_db::provider::validate_codec_policy(&bytes, &budget)?;
    Ok((bytes, limits))
}
fn storage(host: &NativeAuthority, label: &str, limits: Limits) -> Result<CaptureStorage> {
    if !regen_core::valid_id(label) || label.contains(['/', '\\']) {
        return Err(invalid("unsafe_target", "owned operation label required"));
    }
    let root = HostRoot::authorize(&host.custody.root)?;
    CaptureStorage::create(
        &root,
        &host.custody.root,
        &format!("db-spool-{label}"),
        &format!("db-sort-{label}"),
        limits,
    )
}
fn capture(
    host: &NativeAuthority,
    binding: &NativeBinding,
    request_id: &str,
    storage: &mut CaptureStorage,
    cancel: &(dyn Cancellation + Sync),
) -> Result<CapturePackage> {
    if binding.mode != Mode::Source {
        return Err(invalid(
            "trust_required",
            "source-only native enrollment required",
        ));
    }
    let (policy, limits) = policy(binding, host)?;
    let selection = Selection::new(binding.selection.clone(), limits)?;
    let profile = match &binding.connection {
        ConnectionSpec::Sqlite { .. } => regen_db::SQLITE,
        ConnectionSpec::Postgresql { .. } => regen_db::PG,
    };
    let request = CaptureRequest::new(request_id, &binding.id, &selection, profile, limits)?;
    let cap = host.capability(&binding.id, Action::Read, request.bytes(), None)?;
    let authority = Authority {
        governance: &host.governance,
        capability: &cap,
    };
    host.custody
        .save_bytes(
            &format!("database-capture-request-{}.json", request.id()?),
            request.bytes(),
            false,
        )
        .map_err(db_error)?;
    match &binding.connection {
        ConnectionSpec::Sqlite {
            path,
            device,
            inode,
            version,
            source_id,
        } => {
            checked_file(path, *device, *inode)?;
            let mut source = SqliteSource::open(
                path,
                &binding.id,
                selection,
                SqliteBuild {
                    version: version.clone(),
                    source_id: source_id.clone(),
                },
            )?;
            source.capture(&request, &authority, &policy, storage, cancel)
        }
        ConnectionSpec::Postgresql {
            credential_file, ..
        } => {
            let client = pg_connect(credential_file, host.custody.uid, true)?;
            let mut source = PostgresSource::enroll(client, &binding.id, selection)?;
            source.capture(&request, &authority, &policy, storage, cancel)
        }
    }
}
fn package_path(path: &str) -> Result<()> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
    {
        return Err(invalid(
            "unsafe_target",
            "native relative candidate package path required",
        ));
    }
    Ok(())
}
fn load_package(
    host: &NativeAuthority,
    path: &str,
    storage: &mut CaptureStorage,
    budget: &Budget<'_>,
) -> Result<CapturePackage> {
    package_path(path)?;
    let root = HostRoot::authorize(&host.custody.root)?;
    let inventory = root.capture(
        &format!("{path}/inventory.json"),
        budget.limits.control_bytes,
    )?;
    let value = regen_db::json::parse(&inventory, budget, false)?;
    let mut references = Vec::new();
    let mut sources = std::collections::BTreeMap::new();
    for entry in value.get("entries")?.as_array()? {
        if references.len() as u64 >= budget.limits.artifacts {
            return Err(limit());
        }
        let a = regen_db::codec::artifact(entry.get("artifact")?)?;
        sources.insert(
            a.id().to_owned(),
            format!("{path}/{}", package::artifact_filename(a.id())?),
        );
        references.push(a);
    }
    let metadata = references.iter().collect::<Vec<_>>();
    let reader = regen_core::with_artifact_views(&metadata, |refs| {
        root.open_artifacts(&refs.iter().collect::<Vec<_>>(), &sources, &storage.limits)
    })?;
    CapturePackage::acquire(&inventory, &reader, storage, budget)
}
fn export(
    host: &NativeAuthority,
    path: &str,
    package: &CapturePackage,
    storage: &CaptureStorage,
    budget: &Budget<'_>,
) -> Result<()> {
    package_path(path)?;
    if host.custody.root.join(path).exists() {
        return Err(invalid(
            "target_conflict",
            "new candidate destination required; never replace an active candidate",
        ));
    }
    package.verify(budget)?;
    let root = HostRoot::authorize(&host.custody.root)?;
    let destinations = package
        .generation
        .outputs()
        .iter()
        .map(|a| {
            Ok((
                a.metadata.id().to_owned(),
                package::artifact_filename(a.metadata.id())?,
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    package::install(&root, package, &destinations, path, storage)?;
    // The owning ReGen installer handles spool/readback/recovery. The ordinary
    // inventory is written last: a partial candidate never has a sealed closure.
    host.custody
        .save_bytes(
            &format!("{path}/inventory.json"),
            &package.generation.inventory_json()?,
            false,
        )
        .map_err(db_error)
}
fn load_plan(
    host: &NativeAuthority,
    id: &str,
    package: &CapturePackage,
    binding: &NativeBinding,
    budget: &Budget<'_>,
) -> Result<ImportPlan> {
    let bytes = host
        .custody
        .read(&plan_name(id)?, budget.limits.control_bytes as usize)
        .map_err(db_error)?;
    import::restore_plan(&bytes, package, &binding.id, &binding.generation, budget)
}
fn target_apply(
    host: &NativeAuthority,
    binding: &NativeBinding,
    plan: &ImportPlan,
    package: &CapturePackage,
    budget: &Budget<'_>,
    reconcile: bool,
    cancel: &(dyn Cancellation + Sync),
) -> Result<ImportObservation> {
    if binding.mode != Mode::FreshTarget {
        return Err(invalid(
            "trust_required",
            "separately enrolled fresh target required",
        ));
    }
    let cap = host.capability(
        &binding.id,
        Action::ExternalOperation,
        plan.bytes(),
        Some(&format!("native:database:{}", binding.id)),
    )?;
    let auth = Authority {
        governance: &host.governance,
        capability: &cap,
    };
    match &binding.connection {
        ConnectionSpec::Sqlite {
            path,
            device,
            inode,
            version,
            source_id,
        } => {
            checked_file(path, *device, *inode)?;
            let connection = rusqlite::Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                    | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
            )
            .map_err(db_error)?;
            let mut target = SqliteTarget::enroll(
                connection,
                &binding.id,
                &binding.generation,
                SqliteBuild {
                    version: version.clone(),
                    source_id: source_id.clone(),
                },
            )?;
            if reconcile {
                target.reconcile(plan, &auth, budget)
            } else {
                target.apply(plan, package, &auth, budget, cancel)
            }
        }
        ConnectionSpec::Postgresql {
            credential_file,
            schema,
        } => {
            let mut target = PostgresTarget::enroll(
                pg_connect(credential_file, host.custody.uid, false)?,
                &binding.id,
                &binding.generation,
                schema,
            )?;
            if reconcile {
                target.reconcile(plan, &auth, budget)
            } else {
                target.apply(plan, package, &auth, budget, cancel)
            }
        }
    }
}
/// Actual command dispatch, also callable by an isolated native consumer.
pub fn run(args: Vec<OsString>) -> u8 {
    use clap::{Arg, Command};
    let arg = |id: &'static str, help: &'static str| {
        Arg::new(id).long(id).help(help).num_args(1).required(true)
    };
    let root = || arg("root", "Private database authority directory");
    let configuration = || arg("configuration", "Private configuration file");
    let binding = || arg("binding", "Enrolled database binding ID");
    let request = || arg("request", "Capture or import request ID");
    let output = || arg("output", "New capture package destination");
    let package = || arg("package", "Captured package to examine");
    let plan = || arg("plan-id", "Import plan ID");
    let command = Command::new("critx-workflow database")
        .about("Operate an enrolled database and verify captures")
        .subcommand_required(true)
        .arg(
            Arg::new("cancel-file")
                .long("cancel-file")
                .global(true)
                .num_args(1)
                .help("Private 0600 file; writing to it requests cancellation"),
        )
        .subcommand(
            Command::new("init")
                .about("Initialize a fresh authority root")
                .arg(root())
                .arg(arg("mission", "Mission ID")),
        )
        .subcommand(Command::new("sqlite-build").about("Show the SQLite version and source ID"))
        .subcommand(
            Command::new("enroll")
                .about("Bind a source or fresh target")
                .arg(root())
                .arg(configuration()),
        )
        .subcommand(
            Command::new("capture")
                .about("Capture the selected relations")
                .arg(root())
                .arg(binding())
                .arg(request())
                .arg(output()),
        )
        .subcommand(
            Command::new("plan-import")
                .about("Plan an import into a fresh target")
                .arg(root())
                .arg(binding())
                .arg(package())
                .arg(request())
                .arg(plan()),
        )
        .subcommand(
            Command::new("authorize-import")
                .about("Record authority for one import plan")
                .arg(root())
                .arg(binding())
                .arg(package())
                .arg(plan())
                .arg(arg(
                    "until-ms",
                    "Expiry in milliseconds since the Unix epoch",
                )),
        )
        .subcommand(
            Command::new("apply-import")
                .about("Apply the authorized import plan")
                .arg(root())
                .arg(binding())
                .arg(package())
                .arg(plan()),
        )
        .subcommand(
            Command::new("reconcile-import")
                .about("Check the original import against observed state")
                .arg(root())
                .arg(binding())
                .arg(package())
                .arg(plan())
                .arg(arg(
                    "observation-id",
                    "ID for the reconciliation observation",
                )),
        )
        .subcommand(
            Command::new("recapture-verify")
                .about("Compare a new capture to the supplied package")
                .arg(root())
                .arg(binding())
                .arg(package())
                .arg(request())
                .arg(output()),
        )
        .subcommand(
            Command::new("git-check")
                .about("Check selected Git index inputs")
                .arg(root())
                .arg(configuration())
                .arg(request()),
        );
    let matches = match command.try_get_matches_from(args) {
        Ok(m) => m,
        Err(e) => return crate::terminal::usage(&e, std::io::stderr()),
    };
    let result = (|| -> Result<Option<Vec<u8>>> {
        let (name, m) = matches
            .subcommand()
            .ok_or_else(|| invalid("unsupported_type", "database command required"))?;
        let v = |id: &str| {
            m.get_one::<String>(id)
                .map(String::as_str)
                .ok_or_else(|| invalid("unsupported_type", "required database option missing"))
        };
        if name == "init" {
            NativeAuthority::initialize(Path::new(v("root")?), v("mission")?)?;
            return Ok(None);
        }
        if name == "sqlite-build" {
            let b = SqliteBuild::observe()?;
            return Ok(Some(
                Json::object([
                    ("version", Json::string(b.version)),
                    ("source_id", Json::string(b.source_id)),
                ])
                .canonical(1 << 20)?,
            ));
        }
        let mut host = NativeAuthority::load(Path::new(v("root")?))?;
        if name == "enroll" {
            let bytes = native::custody::private_file(
                Path::new(v("configuration")?),
                host.custody.uid,
                1 << 20,
            )
            .map_err(db_error)?;
            let binding: NativeBinding = native::decode(&bytes, 1 << 20).map_err(db_error)?;
            let (_, limits) = policy(&binding, &host)?;
            let selection = Selection::new(binding.selection.clone(), limits)?;
            let cap = host.capability(&binding.id, Action::Read, &bytes, None)?;
            Authority {
                governance: &host.governance,
                capability: &cap,
            }
            .check(&binding.id, Action::Read, &bytes, None)?;
            match &binding.connection {
                ConnectionSpec::Sqlite {
                    path,
                    device,
                    inode,
                    version,
                    source_id,
                } => {
                    checked_file(path, *device, *inode)?;
                    let flags = if binding.mode == Mode::Source {
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    } else {
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                    };
                    let c = rusqlite::Connection::open_with_flags(
                        path,
                        flags | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
                    )
                    .map_err(db_error)?;
                    let build = SqliteBuild {
                        version: version.clone(),
                        source_id: source_id.clone(),
                    };
                    if binding.mode == Mode::Source {
                        SqliteSource::enroll(c, &binding.id, selection, build)?;
                    } else {
                        SqliteTarget::enroll(c, &binding.id, &binding.generation, build)?;
                    }
                }
                ConnectionSpec::Postgresql {
                    credential_file,
                    schema,
                } => {
                    let c = pg_connect(
                        credential_file,
                        host.custody.uid,
                        binding.mode == Mode::Source,
                    )?;
                    if binding.mode == Mode::Source {
                        PostgresSource::enroll(c, &binding.id, selection)?;
                    } else {
                        PostgresTarget::enroll(c, &binding.id, &binding.generation, schema)?;
                    }
                }
            }
            host.custody
                .save(&binding_name(&binding.id)?, &binding, false)
                .map_err(db_error)?;
            return Ok(None);
        }
        let cancel = cancellation(m.get_one::<String>("cancel-file"), host.custody.uid)?;
        if name == "git-check" {
            return git_command(&host, Path::new(v("configuration")?), v("request")?, cancel);
        }
        let binding: NativeBinding = host
            .custody
            .load(&binding_name(v("binding")?)?, 1 << 20)
            .map_err(db_error)?;
        if binding.id != v("binding")? {
            return Err(invalid(
                "trust_required",
                "native binding identity mismatch",
            ));
        }
        let (_, limits) = policy(&binding, &host)?;
        let budget = Budget::new(limits, cancel.as_ref())?;
        let operation = if name == "capture" || name == "recapture-verify" {
            v("request")?.to_owned()
        } else {
            format!("{}-{name}", v("plan-id")?)
        };
        let mut storage = storage(&host, &operation, limits)?;
        if name == "capture" {
            let package = capture(
                &host,
                &binding,
                v("request")?,
                &mut storage,
                cancel.as_ref(),
            )?;
            export(&host, v("output")?, &package, &storage, &budget)?;
            return Ok(Some(package.snapshot.canonical(limits.control_bytes)?));
        }
        let source = load_package(&host, v("package")?, &mut storage, &budget)?;
        if name == "recapture-verify" {
            let recapture = capture(
                &host,
                &binding,
                v("request")?,
                &mut storage,
                cancel.as_ref(),
            )?;
            let comparisons = compare_recapture(&source, &recapture, &budget)?;
            export(&host, v("output")?, &recapture, &storage, &budget)?;
            let observation =
                verification::record(&source, &recapture, &comparisons, &mut storage, &budget)?;
            observation.save(
                &host.custody.root,
                &format!("{}-evidence", v("request")?),
                &storage,
                &budget,
            )?;
            host.custody
                .save_bytes(
                    &format!("{}-verification.json", v("request")?),
                    &observation.record,
                    false,
                )
                .map_err(db_error)?;
            return Ok(Some(observation.record));
        }
        if name == "plan-import" {
            if binding.mode != Mode::FreshTarget {
                return Err(invalid(
                    "trust_required",
                    "fresh target enrollment required",
                ));
            }
            let plan = match &binding.connection {
                ConnectionSpec::Sqlite {
                    path,
                    device,
                    inode,
                    version,
                    source_id,
                } => {
                    checked_file(path, *device, *inode)?;
                    let c = rusqlite::Connection::open_with_flags(
                        path,
                        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
                            | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
                    )
                    .map_err(db_error)?;
                    SqliteTarget::enroll(
                        c,
                        &binding.id,
                        &binding.generation,
                        SqliteBuild {
                            version: version.clone(),
                            source_id: source_id.clone(),
                        },
                    )?
                    .plan(&source, v("request")?, v("plan-id")?, &budget)?
                }
                ConnectionSpec::Postgresql {
                    credential_file,
                    schema,
                } => PostgresTarget::enroll(
                    pg_connect(credential_file, host.custody.uid, false)?,
                    &binding.id,
                    &binding.generation,
                    schema,
                )?
                .plan(&source, v("request")?, v("plan-id")?, &budget)?,
            };
            host.custody
                .save_bytes(
                    &format!(
                        "database-import-request-{}.json",
                        regen_core::sha256(v("request")?.as_bytes())
                    ),
                    plan.bytes(),
                    false,
                )
                .map_err(db_error)?;
            host.custody
                .save_bytes(
                    &format!("{}-authority-scope.json", v("plan-id")?),
                    plan.authority_scope_bytes(),
                    false,
                )
                .map_err(db_error)?;
            host.custody
                .save_bytes(&plan_name(v("plan-id")?)?, plan.bytes(), false)
                .map_err(db_error)?;
            return Ok(Some(plan.bytes().to_vec()));
        }
        let plan = load_plan(&host, v("plan-id")?, &source, &binding, &budget)?;
        if name == "authorize-import" {
            host.authorize_import(&plan, v("until-ms")?.parse().map_err(db_error)?)?;
            return Ok(None);
        }
        let observation = target_apply(
            &host,
            &binding,
            &plan,
            &source,
            &budget,
            name == "reconcile-import",
            cancel.as_ref(),
        )?;
        let bytes = observation.receipt.canonical(limits.control_bytes)?;
        let observation_id = if name == "reconcile-import" {
            v("observation-id")?
        } else {
            v("plan-id")?
        };
        let _ = plan_name(observation_id)?;
        host.custody
            .save_bytes(
                &format!("{observation_id}-{name}-observation.json"),
                &observation.evidence.canonical(limits.control_bytes)?,
                false,
            )
            .map_err(db_error)?;
        host.custody
            .save_bytes(
                &format!("{observation_id}-{name}-receipt.json"),
                &bytes,
                false,
            )
            .map_err(db_error)?;
        Ok(Some(bytes))
    })();
    match result {
        Ok(Some(bytes)) => crate::terminal::native_output(&bytes, b"\n"),
        Ok(None) => 0,
        Err(error) => {
            crate::terminal::diagnostic(format_args!(
                "database: {}: {}",
                error.code, error.message
            ));
            2
        }
    }
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct GitConfiguration {
    binding: String,
    git: PathBuf,
    git_sha256: String,
    git_dir: PathBuf,
    work_tree: PathBuf,
    checker_sha256: String,
    policy: git::GitPolicy,
}
fn git_command(
    host: &NativeAuthority,
    path: &Path,
    request: &str,
    cancel: Arc<dyn Cancellation + Send + Sync>,
) -> Result<Option<Vec<u8>>> {
    let bytes = native::custody::private_file(path, host.custody.uid, 1 << 20).map_err(db_error)?;
    let config: GitConfiguration = native::decode(&bytes, 1 << 20).map_err(db_error)?;
    let limits = Limits::default();
    let budget = Budget::new(limits, cancel.as_ref())?;
    let checker = git::TrustedIndex::enroll(
        &config.git,
        &config.git_sha256,
        &config.git_dir,
        &config.work_tree,
        &config.binding,
        config.policy,
        &config.checker_sha256,
        &budget,
        cancel.clone(),
    )?;
    let cap = host.capability(&config.binding, Action::Read, checker.request_bytes(), None)?;
    let mut storage = storage(host, request, limits)?;
    let observation = checker.check(
        &Authority {
            governance: &host.governance,
            capability: &cap,
        },
        &mut storage,
        limits,
    )?;
    host.custody
        .save_bytes(
            &format!("{request}-trusted-git-config.json"),
            checker.request_bytes(),
            false,
        )
        .map_err(db_error)?;
    host.custody
        .save_bytes(
            &format!("{request}-git-policy.schema.json"),
            git::POLICY_SCHEMA,
            false,
        )
        .map_err(db_error)?;
    host.custody
        .save_bytes(
            &format!("{request}-common.schema.json"),
            regen_core::COMMON_SCHEMA_BYTES,
            false,
        )
        .map_err(db_error)?;
    host.custody
        .save_bytes(
            &format!("{request}-checker-runtime.json"),
            checker.runtime_binding_bytes(),
            false,
        )
        .map_err(db_error)?;
    host.custody
        .save_bytes(
            &format!("{request}-git-index-observation.json"),
            &observation
                .native_observation
                .canonical(limits.evidence_bytes)?,
            false,
        )
        .map_err(db_error)?;
    for (i, e) in observation.codec_observations.iter().enumerate() {
        host.custody
            .save_bytes(
                &format!("{request}-git-codec-{i}.json"),
                &e.canonical(limits.control_bytes)?,
                false,
            )
            .map_err(db_error)?;
    }
    let bytes = observation.record.canonical(limits.evidence_bytes)?;
    host.custody
        .save_bytes(&format!("{request}-git-check.json"), &bytes, false)
        .map_err(db_error)?;
    Ok(Some(bytes))
}
