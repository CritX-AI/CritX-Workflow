//! `host service`: one local PostgreSQL for durable release, as a container
//! that listens on the loopback interface only.
//!
//! Every action is reconciled with what exists first: a step whose result is
//! already there is skipped, something this installer did not create is a
//! deviation with its mitigation and is never touched. Without `--apply` an
//! action prints its steps and changes nothing. Data goes away only with
//! `purge`, which names what it removes and asks for Enter on a terminal.
//!
//! The service record, the superuser password and each database's
//! connection file live in the installation's state directory, owner-only.
//! The one user-level file is the systemd user unit that `enable` writes and
//! `disable` removes.

use std::{
    fs,
    io::{IsTerminal as _, Read as _, Write as _},
    net::TcpListener,
    os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

use super::{Arguments, Probe, host_file, on_path, pretty, probe, read_json, sha256};

const FORMAT: &str = "critx-host-service/1";
const KIND: &str = "postgres";
const DEFAULT_NAME: &str = "critx-postgres";
const DEFAULT_IMAGE: &str = "docker.io/library/postgres:17";
const DEFAULT_PORT: u16 = 55432;
const LABEL: &str = "io.critx.host-service=postgres";
const ENGINE_LIMIT: Duration = Duration::from_secs(300);
const READY_LIMIT: Duration = Duration::from_secs(90);
/// Server settings sized for rehearsals on a workstation that also builds.
const SERVER_SETTINGS: [&str; 7] = [
    "max_connections=40",
    "shared_buffers=256MB",
    "effective_cache_size=512MB",
    "work_mem=8MB",
    "maintenance_work_mem=64MB",
    "idle_in_transaction_session_timeout=60s",
    "log_min_error_statement=panic",
];
/// UTF-8 with the builtin C.UTF-8 locale: collation never changes with the
/// container's C library, so retained databases keep their collation versions.
const INITDB: &str = "--encoding=UTF8 --locale-provider=builtin --builtin-locale=C.UTF-8 --locale=C.UTF-8 --auth-host=scram-sha-256 --auth-local=trust";

const USAGE: &str = "critx-workflow host service <action> postgres [options]

  status                 container, port, start at login and databases
  install    [--apply]   password, volume and container; then waits until the server is ready
  start | stop           the container (through systemd when start at login is enabled)
  enable     [--apply]   start at login: writes a systemd user unit and enables it
  disable    [--apply]   no start at login: disables and removes that unit
  database   [NAME] [--apply]  one role and database per run, and an owner-only connection file;
                         without NAME, list them
  uninstall  [--apply]   remove the container and the unit; keep the volume, password and
                         connection files, so install brings the same data back
  purge      [--apply]   uninstall, then remove the volume, password and connection files

Options: --root DIR, --state DIR (without an installation), --name NAME (default critx-postgres),
--port N (default 55432), --image REF, --memory SIZE (default 1g), --cpus N (default 2), --fix
(enable: replace a unit file someone else wrote, keeping a backup).
Without --apply nothing changes; the steps are printed. The server listens on 127.0.0.1 only.";

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct ServiceRecord {
    format: String,
    kind: String,
    engine: String,
    image: String,
    container: String,
    volume: String,
    host: String,
    port: u16,
    memory: String,
    cpus: String,
    /// Relative to the project root.
    password_file: String,
    /// Absolute path of the systemd user unit while start at login is enabled.
    unit: Option<String>,
    databases: Vec<Database>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Database {
    name: String,
    role: String,
    database: String,
    /// Relative to the project root.
    url_file: String,
}

struct Context {
    root: PathBuf,
    /// `<state>/services/<name>`, absolute.
    directory: PathBuf,
    name: String,
    port: u16,
    image: String,
    memory: String,
    cpus: String,
    apply: bool,
    fix: bool,
}

impl Context {
    fn record_path(&self) -> PathBuf {
        self.directory.join("service.json")
    }

    fn record(&self) -> Result<Option<ServiceRecord>, String> {
        let path = self.record_path();
        if !path.exists() {
            return Ok(None);
        }
        let value = read_json(&path)?;
        if value["format"] != FORMAT {
            return Err(format!("{} is not a {FORMAT} record", path.display()));
        }
        serde_json::from_value(value)
            .map(Some)
            .map_err(|error| format!("{}: {error}", path.display()))
    }

    fn save(&self, record: &ServiceRecord) -> Result<(), String> {
        private_dir(&self.directory)?;
        write_private(
            &self.record_path(),
            &pretty(&serde_json::to_value(record).map_err(|error| error.to_string())?),
        )
    }

    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .unwrap_or(path)
            .display()
            .to_string()
    }
}

fn private_dir(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|error| format!("{}: {error}", path.display()))?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))
        .map_err(|error| format!("{}: {error}", path.display()))
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    file.write_all(bytes)
        .map_err(|error| format!("{}: {error}", path.display()))
}

/// 24 random bytes as lowercase hexadecimal.
fn secret() -> Result<String, String> {
    use std::fmt::Write as _;

    let mut bytes = [0_u8; 24];
    fs::File::open("/dev/urandom")
        .and_then(|mut source| source.read_exact(&mut bytes))
        .map_err(|error| format!("no randomness from /dev/urandom: {error}"))?;
    let mut hex = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(hex, "{byte:02x}");
    }
    Ok(hex)
}

fn engine() -> Result<PathBuf, String> {
    on_path("podman").ok_or_else(|| "podman is not on PATH; install it (for example: sudo pacman -S podman), then run this again".to_owned())
}

fn run_engine(engine: &Path, argv: &[String]) -> Option<Probe> {
    probe(engine, argv, ENGINE_LIMIT)
}

fn words(argv: &[&str]) -> Vec<String> {
    argv.iter().map(|word| (*word).to_owned()).collect()
}

/// SQL and client diagnostics can both contain the generated password.
fn run_with_input(program: &Path, argv: &[String], input: &str) -> Result<(), String> {
    let mut child = Command::new(program)
        .args(argv)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("{}: {error}", program.display()))?;
    child
        .stdin
        .take()
        .ok_or("no input channel")?
        .write_all(input.as_bytes())
        .map_err(|error| error.to_string())?;
    let status = child.wait().map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("database client failed ({status})"))
    }
}

/// `running`, `exited`, … of a container, or `None` when there is none.
fn container_state(engine: &Path, name: &str) -> Option<String> {
    let result = run_engine(
        engine,
        &words(&[
            "container",
            "inspect",
            "--format",
            "{{.State.Status}}",
            name,
        ]),
    )?;
    (result.code == Some(0)).then(|| result.stdout.trim().to_owned())
}

/// Whether a container carries this installer's label.
fn container_is_ours(engine: &Path, name: &str) -> bool {
    run_engine(
        engine,
        &words(&[
            "container",
            "inspect",
            "--format",
            "{{index .Config.Labels \"io.critx.host-service\"}}",
            name,
        ]),
    )
    .is_some_and(|result| result.code == Some(0) && result.stdout.trim() == KIND)
}

fn volume_exists(engine: &Path, name: &str) -> bool {
    run_engine(engine, &words(&["volume", "exists", name]))
        .is_some_and(|result| result.code == Some(0))
}

fn wait_ready(engine: &Path, name: &str) -> Result<(), String> {
    let started = Instant::now();
    while started.elapsed() < READY_LIMIT {
        if run_engine(
            engine,
            &words(&["exec", name, "pg_isready", "-U", "postgres", "-q"]),
        )
        .is_some_and(|result| result.code == Some(0))
        {
            return Ok(());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    Err(format!(
        "the server in {name} did not accept connections within {} seconds; see: podman logs {name}",
        READY_LIMIT.as_secs()
    ))
}

fn systemctl() -> Result<PathBuf, String> {
    on_path("systemctl").ok_or_else(|| "systemctl is not on PATH: start at login needs systemd; start the container with host service start postgres instead".to_owned())
}

fn user_unit_dir() -> Result<PathBuf, String> {
    let base = match std::env::var_os("XDG_CONFIG_HOME")
        .filter(|value| Path::new(value).is_absolute())
    {
        Some(config) => PathBuf::from(config),
        None => PathBuf::from(std::env::var_os("HOME").ok_or("HOME is not set")?).join(".config"),
    };
    Ok(base.join("systemd/user"))
}

fn unit_text(engine: &Path, container: &str, port: u16) -> String {
    format!(
        "# Written by critx-workflow host service enable postgres; removed by disable.\n\
         [Unit]\n\
         Description=CritX PostgreSQL {container} on 127.0.0.1:{port}\n\
         Wants=network-online.target\n\
         After=network-online.target\n\
         \n\
         [Service]\n\
         Type=oneshot\n\
         RemainAfterExit=yes\n\
         ExecStart={engine} start {container}\n\
         ExecStop={engine} stop -t 30 {container}\n\
         \n\
         [Install]\n\
         WantedBy=default.target\n",
        engine = engine.display(),
    )
}

fn step(action: &str, what: &str) -> Result<(), String> {
    status_line!("  {action:<9}{what}");
    Ok(())
}

fn deviation(target: &str, found: &str, mitigation: &str) -> Result<(), String> {
    status_line!("deviation {target}");
    status_line!("  found    {found}");
    status_line!("  or       {mitigation}");
    Ok(())
}

fn finish(context: &Context, changes: usize) -> Result<u8, String> {
    if changes > 0 && !context.apply {
        status_line!("Nothing was changed; add --apply to run the steps marked above.");
    }
    Ok(0)
}

pub(super) fn run(args: &[String]) -> Result<u8, String> {
    if args
        .iter()
        .any(|arg| ["--help", "-h", "help"].contains(&arg.as_str()))
    {
        crate::terminal::output(USAGE)?;
        return Ok(0);
    }
    let arguments = Arguments::parse(
        args,
        &[
            "--root", "--state", "--name", "--port", "--image", "--memory", "--cpus",
        ],
        &["--apply", "--fix"],
    )?;
    let positionals: Vec<&str> = arguments.positionals.iter().map(String::as_str).collect();
    let (action, rest) = match positionals.as_slice() {
        [] => ("status", &[][..]),
        [action] => (*action, &[][..]),
        [action, service, rest @ ..] => {
            if *service != KIND {
                return Err(format!(
                    "{service:?} is not a service of this release; it offers postgres"
                ));
            }
            (*action, rest)
        }
    };
    let root = arguments.root()?;
    let name = arguments.one("--name")?.unwrap_or(DEFAULT_NAME).to_owned();
    if name.is_empty()
        || !name.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        })
    {
        return Err("--name may hold letters, digits, - and _ only".into());
    }
    let state = match (host_file(&root), arguments.one("--state")?) {
        (_, Some(state)) => state.to_owned(),
        (Some(host), None) => host["state"].as_str().unwrap_or(".critx/host").to_owned(),
        (None, None) => ".critx/host".to_owned(),
    };
    let directory = if Path::new(&state).is_absolute() {
        PathBuf::from(&state)
    } else {
        root.join(&state)
    }
    .join("services")
    .join(&name);
    let mut context = Context {
        root,
        directory,
        name,
        port: arguments.one("--port")?.map_or(Ok(DEFAULT_PORT), |port| {
            port.parse()
                .map_err(|_| format!("--port {port:?} is not a port number"))
        })?,
        image: arguments
            .one("--image")?
            .unwrap_or(DEFAULT_IMAGE)
            .to_owned(),
        memory: arguments.one("--memory")?.unwrap_or("1g").to_owned(),
        cpus: arguments.one("--cpus")?.unwrap_or("2").to_owned(),
        apply: arguments.switch("--apply"),
        fix: arguments.switch("--fix"),
    };
    // A recorded service keeps its port unless another one is named explicitly.
    if let Some(record) = context.record()?
        && arguments.one("--port")?.is_none()
    {
        context.port = record.port;
    }
    match (action, rest) {
        ("status", []) => status(&context),
        ("install", []) => install(&context),
        ("start", []) => start_stop(&context, true),
        ("stop", []) => start_stop(&context, false),
        ("enable", []) => enable(&context),
        ("disable", []) => disable(&context),
        ("database", []) => list_databases(&context),
        ("database", [database]) => create_database(&context, database),
        ("uninstall", []) => uninstall(&context, false),
        ("purge", []) => uninstall(&context, true),
        _ => Err(format!(
            "unknown service action {:?}; see critx-workflow host service --help",
            positionals.join(" ")
        )),
    }
}

/// One line for `host status`, when a service is recorded under this root.
pub(super) fn summary(root: &Path) -> Option<String> {
    let host = host_file(root)?;
    let directory = root.join(host["state"].as_str()?).join("services");
    let mut lines = Vec::new();
    for entry in fs::read_dir(directory).ok()?.filter_map(Result::ok) {
        let Ok(record) = read_json(&entry.path().join("service.json")).and_then(|value| {
            serde_json::from_value::<ServiceRecord>(value).map_err(|error| error.to_string())
        }) else {
            continue;
        };
        let state = engine()
            .ok()
            .and_then(|engine| container_state(&engine, &record.container))
            .unwrap_or_else(|| "no container".to_owned());
        lines.push(format!(
            "{} {} {state} on {}:{}{}; {} database(s)",
            record.kind,
            record.container,
            record.host,
            record.port,
            if record.unit.is_some() {
                ", starts at login"
            } else {
                ""
            },
            record.databases.len()
        ));
    }
    (!lines.is_empty()).then(|| lines.join("; "))
}

fn status(context: &Context) -> Result<u8, String> {
    let record = context.record()?;
    let engine = engine()?;
    let state = container_state(&engine, &context.name);
    status_line!(
        "service postgres {} on 127.0.0.1:{}",
        context.name,
        context.port
    );
    match (&record, &state) {
        (None, None) => {
            status_line!("  not installed; host service install postgres --apply sets it up");
            return Ok(0);
        }
        (None, Some(state)) => {
            deviation(
                &format!("container {}", context.name),
                &format!("{state}, not created by this installer"),
                "use --name OTHER for a separate service, or remove that container yourself",
            )?;
            return Ok(1);
        }
        (Some(_), None) => status_line!(
            "  container  missing; host service install postgres --apply creates it again on the retained volume"
        ),
        (Some(_), Some(state)) => status_line!("  container  {state}"),
    }
    let record = record.ok_or("unreachable")?;
    status_line!(
        "  volume     {} ({})",
        record.volume,
        if volume_exists(&engine, &record.volume) {
            "present"
        } else {
            "missing: its databases are gone"
        }
    );
    status_line!("  image      {}", record.image);
    status_line!(
        "  at login   {}",
        match &record.unit {
            Some(unit) => format!("starts ({unit})"),
            None => "does not start; host service enable postgres --apply".to_owned(),
        }
    );
    status_line!("  password   {}", record.password_file);
    for database in &record.databases {
        status_line!(
            "  database   {}  role {}  connection file {}",
            database.database,
            database.role,
            database.url_file
        );
    }
    if record.databases.is_empty() {
        status_line!("  databases  none; host service database postgres NAME --apply creates one");
    }
    Ok(0)
}

fn install(context: &Context) -> Result<u8, String> {
    let engine = engine()?;
    let record = context.record()?;
    let password = context.directory.join("password");
    let volume = context.name.clone();
    let state = container_state(&engine, &context.name);
    status_line!(
        "service postgres {} on 127.0.0.1:{}, image {}",
        context.name,
        context.port,
        context.image
    );
    // What exists and was not created here stops the installation before any step.
    let mut blocked = false;
    if record.is_none() {
        if let Some(state) = &state {
            blocked = true;
            deviation(
                &format!("container {}", context.name),
                &format!(
                    "{state}{}",
                    if container_is_ours(&engine, &context.name) {
                        ", labelled by this installer but without its record"
                    } else {
                        ", not created by this installer"
                    }
                ),
                &format!(
                    "use --name OTHER for a separate service, or remove it yourself (podman rm -f {}) when it is not needed",
                    context.name
                ),
            )?;
        }
        if volume_exists(&engine, &volume) {
            blocked = true;
            deviation(
                &format!("volume {volume}"),
                "exists without this installer's record: its data and superuser password are not known here",
                &format!(
                    "use --name OTHER, or remove it yourself (podman volume rm {volume}) when its data is not needed"
                ),
            )?;
        }
    }
    if state.is_none() && TcpListener::bind(("127.0.0.1", context.port)).is_err() {
        blocked = true;
        deviation(
            &format!("port 127.0.0.1:{}", context.port),
            "in use by another process",
            "choose another with --port N",
        )?;
    }
    if blocked {
        status_line!("Nothing was changed.");
        return Ok(1);
    }
    let mut changes = 0;
    if password.exists() {
        step(
            "present",
            &format!("password {}", context.relative(&password)),
        )?;
    } else {
        changes += 1;
        step(
            "create",
            &format!("password {} (owner-only)", context.relative(&password)),
        )?;
        if context.apply {
            private_dir(&context.directory)?;
            write_private(&password, secret()?.as_bytes())?;
        }
    }
    if volume_exists(&engine, &volume) {
        step("present", &format!("volume {volume}"))?;
    } else {
        changes += 1;
        if record
            .as_ref()
            .is_some_and(|record| !record.databases.is_empty())
        {
            status_line!(
                "note   the volume is gone, and with it the recorded databases; create them again with host service database"
            );
        }
        step("create", &format!("volume {volume}"))?;
        if context.apply {
            match run_engine(
                &engine,
                &words(&["volume", "create", "--label", LABEL, &volume]),
            ) {
                Some(result) if result.code == Some(0) => {}
                _ => return Err(format!("podman volume create {volume} failed")),
            }
        }
    }
    let argv = {
        let port = format!("127.0.0.1:{}:5432", context.port);
        let secret_mount = format!("{}:/run/secrets/pg-password:ro,Z", password.display());
        let data_mount = format!("{volume}:/var/lib/postgresql/data");
        let mut argv = words(&[
            "run",
            "-d",
            "--name",
            &context.name,
            "--label",
            LABEL,
            "--memory",
            &context.memory,
            "--memory-swap",
            &context.memory,
            "--cpus",
            &context.cpus,
            "--pids-limit",
            "256",
            "--shm-size",
            "256m",
            "-p",
            &port,
            "-e",
            "POSTGRES_PASSWORD_FILE=/run/secrets/pg-password",
            "-e",
            &format!("POSTGRES_INITDB_ARGS={INITDB}"),
            "-v",
            &secret_mount,
            "-v",
            &data_mount,
            &context.image,
        ]);
        for setting in SERVER_SETTINGS {
            argv.extend(["-c".to_owned(), setting.to_owned()]);
        }
        argv
    };
    match state.as_deref() {
        Some("running") => step("present", &format!("container {} (running)", context.name))?,
        Some(other) => {
            changes += 1;
            step("start", &format!("container {} ({other})", context.name))?;
            if context.apply {
                start_container(&engine, record.as_ref(), &context.name)?;
            }
        }
        None => {
            changes += 1;
            step(
                "create",
                &format!("container {}: podman {}", context.name, argv.join(" ")),
            )?;
            if context.apply {
                match run_engine(&engine, &argv) {
                    Some(result) if result.code == Some(0) => {}
                    _ => {
                        return Err(format!(
                            "podman run failed; see: podman logs {}",
                            context.name
                        ));
                    }
                }
            }
        }
    }
    if context.apply {
        wait_ready(&engine, &context.name)?;
        step("ready", "the server accepts connections")?;
        let mut saved = record.unwrap_or(ServiceRecord {
            format: FORMAT.to_owned(),
            kind: KIND.to_owned(),
            engine: engine.display().to_string(),
            image: context.image.clone(),
            container: context.name.clone(),
            volume,
            host: "127.0.0.1".to_owned(),
            port: context.port,
            memory: context.memory.clone(),
            cpus: context.cpus.clone(),
            password_file: context.relative(&password),
            unit: None,
            databases: Vec::new(),
        });
        saved.engine = engine.display().to_string();
        context.save(&saved)?;
        status_line!(
            "installed: next, host service database postgres NAME --apply for each release run"
        );
    } else if changes == 0 {
        status_line!("installed and running; nothing to do");
    }
    finish(context, changes)
}

/// Start through systemd when the unit is enabled, so its state stays true.
fn start_container(
    engine: &Path,
    record: Option<&ServiceRecord>,
    name: &str,
) -> Result<(), String> {
    let done = match record.and_then(|record| record.unit.as_ref()) {
        Some(_) => probe(
            &systemctl()?,
            &words(&["--user", "start", &format!("{name}.service")]),
            ENGINE_LIMIT,
        ),
        None => run_engine(engine, &words(&["start", name])),
    };
    match done {
        Some(result) if result.code == Some(0) => Ok(()),
        _ => Err(format!("{name} did not start; see: podman logs {name}")),
    }
}

fn start_stop(context: &Context, start: bool) -> Result<u8, String> {
    let engine = engine()?;
    let record = context.record()?.ok_or_else(|| {
        format!(
            "no service {} is installed here; host service install postgres --apply",
            context.name
        )
    })?;
    let state = container_state(&engine, &record.container).ok_or_else(|| {
        format!(
            "container {} is missing; host service install postgres --apply creates it again",
            record.container
        )
    })?;
    match (start, state.as_str()) {
        (true, "running") => status_line!(
            "{} is already running on 127.0.0.1:{}",
            record.container,
            record.port
        ),
        (true, _) => {
            start_container(&engine, Some(&record), &record.container)?;
            wait_ready(&engine, &record.container)?;
            status_line!("{} running on 127.0.0.1:{}", record.container, record.port);
        }
        (false, "running") => {
            // The unit may be inactive while the container runs (started by hand): stop
            // the unit first so systemd's state stays true, then the container itself.
            if record.unit.is_some() {
                let _ = probe(
                    &systemctl()?,
                    &words(&["--user", "stop", &format!("{}.service", record.container)]),
                    ENGINE_LIMIT,
                );
            }
            if container_state(&engine, &record.container).as_deref() == Some("running") {
                let _ = run_engine(&engine, &words(&["stop", "-t", "30", &record.container]));
            }
            match container_state(&engine, &record.container) {
                Some(state) if state != "running" => status_line!("{} stopped", record.container),
                _ => {
                    return Err(format!(
                        "{} did not stop; see: podman logs {}",
                        record.container, record.container
                    ));
                }
            }
        }
        (false, _) => status_line!("{} is not running ({state})", record.container),
    }
    Ok(0)
}

fn enable(context: &Context) -> Result<u8, String> {
    let engine = engine()?;
    let systemctl = systemctl()?;
    let mut record = context.record()?.ok_or_else(|| {
        format!(
            "no service {} is installed here; host service install postgres --apply",
            context.name
        )
    })?;
    let unit = user_unit_dir()?.join(format!("{}.service", record.container));
    let text = unit_text(&engine, &record.container, record.port);
    let mut changes = 0;
    status_line!("start at login for {}", record.container);
    match fs::read(&unit) {
        Ok(bytes) if bytes == text.as_bytes() => {
            step("present", &format!("unit {}", unit.display()))?;
        }
        Ok(bytes) if record.unit.is_none() && !context.fix => {
            deviation(
                &format!("unit {}", unit.display()),
                &format!(
                    "{} bytes ({}), not written by this installer",
                    bytes.len(),
                    sha256(&bytes)
                ),
                "--fix replaces it and keeps a backup beside the service record; or remove it yourself",
            )?;
            status_line!("Nothing was changed.");
            return Ok(1);
        }
        Ok(bytes) => {
            changes += 1;
            step("replace", &format!("unit {}", unit.display()))?;
            if context.apply && record.unit.is_none() {
                write_private(&context.directory.join("unit.backup"), &bytes)?;
            }
        }
        Err(_) => {
            changes += 1;
            step("create", &format!("unit {}", unit.display()))?;
        }
    }
    changes += 1;
    step(
        "run",
        &format!(
            "systemctl --user daemon-reload; systemctl --user enable {}.service",
            record.container
        ),
    )?;
    if context.apply {
        fs::create_dir_all(unit.parent().ok_or("unit has no directory")?)
            .map_err(|error| format!("{}: {error}", unit.display()))?;
        fs::write(&unit, &text).map_err(|error| format!("{}: {error}", unit.display()))?;
        for argv in [
            words(&["--user", "daemon-reload"]),
            words(&["--user", "enable", &format!("{}.service", record.container)]),
        ] {
            if probe(&systemctl, &argv, ENGINE_LIMIT).is_none_or(|result| result.code != Some(0)) {
                return Err(format!("systemctl {} failed", argv.join(" ")));
            }
        }
        record.unit = Some(unit.display().to_string());
        context.save(&record)?;
        let linger = probe(
            Path::new("loginctl"),
            &words(&[
                "show-user",
                &std::env::var("USER").unwrap_or_default(),
                "--property=Linger",
                "--value",
            ]),
            Duration::from_secs(5),
        );
        if linger.is_none_or(|result| result.stdout.trim() != "yes") {
            status_line!(
                "note   the service starts when you log in. To start it at boot without a login: loginctl enable-linger"
            );
        }
        status_line!("enabled: {} starts at login", record.container);
    }
    finish(context, changes)
}

fn disable(context: &Context) -> Result<u8, String> {
    let mut record = context
        .record()?
        .ok_or_else(|| format!("no service {} is installed here", context.name))?;
    let Some(unit) = record.unit.clone() else {
        status_line!(
            "{} does not start at login; nothing to do",
            record.container
        );
        return Ok(0);
    };
    disable_steps(context, &record, &unit)?;
    if context.apply {
        disable_unit(context, &mut record, &unit, true)?;
    }
    finish(context, 1)
}

fn disable_steps(context: &Context, record: &ServiceRecord, unit: &str) -> Result<(), String> {
    step(
        "run",
        &format!(
            "systemctl --user stop and disable {}.service (the container keeps its state)",
            record.container
        ),
    )?;
    step(
        if context.directory.join("unit.backup").exists() {
            "restore"
        } else {
            "remove"
        },
        &format!("unit {unit}"),
    )?;
    step("run", "systemctl --user daemon-reload")
}

fn disable_unit(
    context: &Context,
    record: &mut ServiceRecord,
    unit: &str,
    keep_running: bool,
) -> Result<(), String> {
    let systemctl = systemctl()?;
    let name = format!("{}.service", record.container);
    let backup = context.directory.join("unit.backup");
    {
        // A unit that systemd started stays loaded after its file is gone; stop it
        // (its ExecStop stops the container) and start the container again when it
        // is to keep running without the unit.
        let running = engine()
            .ok()
            .and_then(|engine| container_state(&engine, &record.container))
            .as_deref()
            == Some("running");
        let _ = probe(&systemctl, &words(&["--user", "stop", &name]), ENGINE_LIMIT);
        if running
            && keep_running
            && let Ok(engine) = engine()
        {
            let _ = run_engine(&engine, &words(&["start", &record.container]));
        }
        let _ = probe(
            &systemctl,
            &words(&["--user", "disable", &name]),
            ENGINE_LIMIT,
        );
        if backup.exists() {
            fs::copy(&backup, unit).map_err(|error| format!("{unit}: {error}"))?;
            let _ = fs::remove_file(&backup);
        } else {
            let _ = fs::remove_file(unit);
        }
        let _ = probe(
            &systemctl,
            &words(&["--user", "daemon-reload"]),
            ENGINE_LIMIT,
        );
        record.unit = None;
        context.save(record)?;
        status_line!("disabled: {} no longer starts at login", record.container);
    }
    Ok(())
}

fn list_databases(context: &Context) -> Result<u8, String> {
    let record = context
        .record()?
        .ok_or_else(|| format!("no service {} is installed here", context.name))?;
    if record.databases.is_empty() {
        status_line!("no databases; host service database postgres NAME --apply creates one");
    }
    for database in &record.databases {
        status_line!(
            "{}  role {}  connection file {}",
            database.database,
            database.role,
            database.url_file
        );
    }
    Ok(0)
}

fn create_database(context: &Context, name: &str) -> Result<u8, String> {
    let valid = name.len() <= 40
        && name.starts_with(|character: char| character.is_ascii_lowercase())
        && name.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '_'
        });
    if !valid {
        return Err(
            "a database NAME starts with a-z and holds a-z, 0-9 and _ only, at most 40 characters"
                .into(),
        );
    }
    let engine = engine()?;
    let mut record = context.record()?.ok_or_else(|| {
        format!(
            "no service {} is installed here; host service install postgres --apply",
            context.name
        )
    })?;
    let (role, database) = (format!("run_{name}"), format!("release_{name}"));
    let url_file = context
        .directory
        .join("databases")
        .join(format!("{name}.url"));
    if let Some(known) = record.databases.iter().find(|known| known.name == name) {
        status_line!(
            "present  {}  connection file {}",
            known.database,
            known.url_file
        );
        return Ok(0);
    }
    if container_state(&engine, &record.container).as_deref() != Some("running") {
        return Err(format!(
            "{} is not running; host service start postgres",
            record.container
        ));
    }
    let query = format!(
        "SELECT 1 FROM pg_database WHERE datname = '{database}' UNION ALL SELECT 1 FROM pg_roles WHERE rolname = '{role}'"
    );
    let existing = run_engine(
        &engine,
        &words(&[
            "exec",
            &record.container,
            "psql",
            "-U",
            "postgres",
            "-Atc",
            &query,
        ]),
    )
    .ok_or("psql did not answer")?;
    if !existing.stdout.trim().is_empty() {
        deviation(
            &format!("database {database}"),
            "it or its role exists and was not created by this installer",
            "choose another NAME, or drop them yourself when they are not needed",
        )?;
        return Ok(1);
    }
    status_line!(
        "database {database} for role {role} in {}",
        record.container
    );
    step(
        "create",
        &format!(
            "role {role} (login, random password) and database {database} owned by it; PUBLIC loses access"
        ),
    )?;
    step(
        "write",
        &format!(
            "connection file {} (owner-only)",
            context.relative(&url_file)
        ),
    )?;
    if !context.apply {
        return finish(context, 1);
    }
    let password = secret()?;
    let sql = format!(
        "CREATE ROLE {role} LOGIN PASSWORD '{password}';\nCREATE DATABASE {database} OWNER {role};\nREVOKE ALL ON DATABASE {database} FROM PUBLIC;\n"
    );
    run_with_input(
        &engine,
        &words(&[
            "exec",
            "-i",
            &record.container,
            "psql",
            "-U",
            "postgres",
            "-v",
            "ON_ERROR_STOP=1",
            "-q",
        ]),
        &sql,
    )
    .map_err(|error| format!("creating {database}: {error}; check the role and database for partial changes before continuing"))?;
    private_dir(url_file.parent().ok_or("no directory")?)?;
    write_private(
        &url_file,
        format!(
            "postgresql://{role}:{password}@127.0.0.1:{}/{database}?sslmode=disable",
            record.port
        )
        .as_bytes(),
    )?;
    record.databases.push(Database {
        name: name.to_owned(),
        role,
        database: database.clone(),
        url_file: context.relative(&url_file),
    });
    context.save(&record)?;
    status_line!(
        "created: pass --database-url-file {} to critx-workflow-release",
        url_file.display()
    );
    Ok(0)
}

fn uninstall(context: &Context, purge: bool) -> Result<u8, String> {
    let engine = engine()?;
    let Some(mut record) = context.record()? else {
        return Err(format!(
            "no service {} is installed here; nothing to {}",
            context.name,
            if purge { "purge" } else { "uninstall" }
        ));
    };
    let state = container_state(&engine, &record.container);
    status_line!(
        "{} postgres {}",
        if purge { "purge" } else { "uninstall" },
        record.container
    );
    if let Some(unit) = record.unit.clone() {
        disable_steps(context, &record, &unit)?;
    }
    match &state {
        Some(state) if container_is_ours(&engine, &record.container) => step(
            "remove",
            &format!("container {} ({state})", record.container),
        )?,
        Some(state) => {
            deviation(
                &format!("container {}", record.container),
                &format!("{state}, not labelled by this installer"),
                "remove it yourself when it is not needed",
            )?;
            return Ok(1);
        }
        None => step("gone", &format!("container {}", record.container))?,
    }
    if purge {
        let lost: Vec<&str> = record
            .databases
            .iter()
            .map(|database| database.database.as_str())
            .collect();
        step(
            "remove",
            &format!(
                "volume {} and every database in it{}",
                record.volume,
                if lost.is_empty() {
                    String::new()
                } else {
                    format!(": {}", lost.join(", "))
                }
            ),
        )?;
        step(
            "remove",
            &format!(
                "password, connection files and record in {}",
                context.relative(&context.directory)
            ),
        )?;
    } else {
        status_line!(
            "  keep     volume {}, password and {} connection file(s); host service install postgres --apply brings them back, purge removes them",
            record.volume,
            record.databases.len()
        );
    }
    if !context.apply {
        return finish(context, 1);
    }
    if purge && std::io::stdin().is_terminal() {
        let mut out = std::io::stdout().lock();
        write!(
            out,
            "This deletes the data for good. Enter to purge, n to stop: "
        )
        .and_then(|()| out.flush())
        .map_err(|_io| crate::terminal::OUTPUT_FAILED)?;
        let mut answer = String::new();
        let read = std::io::stdin()
            .read_line(&mut answer)
            .map_err(|e| format!("cannot read purge response: {e}; nothing was changed"))?;
        if read == 0 || !answer.trim().is_empty() {
            status_line!("stopped; nothing was changed");
            return Ok(1);
        }
    }
    if let Some(unit) = record.unit.clone() {
        disable_unit(context, &mut record, &unit, false)?;
    }
    if state.is_some()
        && run_engine(
            &engine,
            &words(&["rm", "-f", "-t", "30", &record.container]),
        )
        .is_none_or(|result| result.code != Some(0))
    {
        return Err(format!("podman rm {} failed", record.container));
    }
    if purge {
        if volume_exists(&engine, &record.volume)
            && run_engine(&engine, &words(&["volume", "rm", &record.volume]))
                .is_none_or(|result| result.code != Some(0))
        {
            return Err(format!("podman volume rm {} failed", record.volume));
        }
        fs::remove_dir_all(&context.directory)
            .map_err(|error| format!("{}: {error}", context.directory.display()))?;
        if let Some(parent) = context.directory.parent() {
            let _ = fs::remove_dir(parent);
        }
        status_line!("purged: container, volume, password and connection files are gone");
    } else {
        context.save(&record)?;
        status_line!(
            "uninstalled: the container is gone; the data stays in volume {}",
            record.volume
        );
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_unit_starts_and_stops_one_named_container_and_nothing_else() {
        let text = unit_text(Path::new("/usr/bin/podman"), "critx-postgres", 55432);
        assert!(text.contains("ExecStart=/usr/bin/podman start critx-postgres\n"));
        assert!(text.contains("ExecStop=/usr/bin/podman stop -t 30 critx-postgres\n"));
        assert!(text.contains("WantedBy=default.target"));
        assert!(INITDB.contains("--builtin-locale=C.UTF-8") && INITDB.contains("scram-sha-256"));
        assert!(
            SERVER_SETTINGS
                .iter()
                .all(|setting| !setting.starts_with("fsync")
                    && !setting.starts_with("synchronous_commit"))
        );
        assert_eq!(secret().map(|secret| secret.len()), Ok(48));
    }
}
