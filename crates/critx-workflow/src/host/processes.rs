//! `host processes`: what the suite runs on this machine right now, and the
//! three things a person does with it: open a served page, read its status,
//! terminate it.
//!
//! An entry is one of:
//!
//! - a systemd user unit named `critx-*` (documentation previews, the
//!   validation guard, the PostgreSQL service's start-at-login unit);
//! - a process of one of this suite's executables, owned by this account,
//!   that listens on a TCP port and belongs to no such unit (a preview or
//!   `serve` started in a pane);
//! - a container labelled by `host service`.
//!
//! A listening port is a served page when it answers HTTP; its primary URL is
//! the first of `/` and `/index.html` that does not answer 404. Nothing here
//! starts anything. `stop` acts only on an entry that discovery returns at
//! that moment, never on an arbitrary process.
//!
//! `--watch` is the herdr pane: a list that refreshes itself, where a left
//! click opens the primary URL in the browser and a right click opens a menu
//! with the status overview and terminate. `--dock` first moves that pane to
//! the left edge of its tab and routes right clicks to it.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read as _, Write as _},
    net::{SocketAddr, TcpStream},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

#[cfg(not(target_os = "macos"))]
use std::os::unix::fs::MetadataExt as _;

use serde::Serialize;
use serde_json::Value;

use super::{Arguments, herdr, on_path, probe};

#[cfg(any(target_os = "macos", test))]
mod macos;

/// Executables of the suite whose listening processes are listed.
const SERVERS: [&str; 5] = [
    "critx-workflow",
    "critx-regen",
    "regen",
    "critx-cert",
    "critx-workflow-release",
];
const UNIT_PREFIX: &str = "critx-";
const CONTAINER_LABEL: &str = "label=io.critx.host-service";
const COMMAND_LIMIT: Duration = Duration::from_secs(10);
const HTTP_LIMIT: Duration = Duration::from_millis(400);
const REFRESH: Duration = Duration::from_secs(2);
const DOCK_WIDTH: u16 = 38;

#[derive(Clone, Debug, Serialize, PartialEq)]
pub(crate) struct Entry {
    /// `unit:NAME`, `pid:N` or `container:NAME`.
    pub id: String,
    pub kind: &'static str,
    pub title: String,
    pub state: String,
    pub pids: Vec<u32>,
    pub ports: Vec<u16>,
    pub url: Option<String>,
    pub rss_kib: u64,
    /// Seconds since the oldest process started.
    pub age_seconds: Option<u64>,
    pub container: Option<String>,
}

// ---------------------------------------------------------------- discovery

#[cfg(not(target_os = "macos"))]
fn own_uid() -> Option<u32> {
    fs::metadata("/proc/self")
        .ok()
        .map(|metadata| metadata.uid())
}

/// Listening TCP sockets by inode: port and whether only IPv6 loopback answers.
fn listening() -> BTreeMap<u64, (u16, bool)> {
    let mut sockets = BTreeMap::new();
    for (file, v6) in [("/proc/net/tcp", false), ("/proc/net/tcp6", true)] {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        for line in text.lines().skip(1) {
            let fields: Vec<&str> = line.split_whitespace().collect();
            if fields.len() < 10 || fields[3] != "0A" {
                continue;
            }
            let Some((address, port)) = fields[1].split_once(':') else {
                continue;
            };
            let (Ok(port), Ok(inode)) = (u16::from_str_radix(port, 16), fields[9].parse::<u64>())
            else {
                continue;
            };
            // IPv6 loopback only: ::1 is 00000000000000000000000001000000 in /proc's word order.
            let v6_loopback = v6 && address == "00000000000000000000000001000000";
            sockets.entry(inode).or_insert((port, v6_loopback));
        }
    }
    sockets
}

fn socket_inodes(pid: u32) -> Vec<u64> {
    let Ok(entries) = fs::read_dir(format!("/proc/{pid}/fd")) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .filter_map(|entry| fs::read_link(entry.path()).ok())
        .filter_map(|target| {
            target
                .to_str()?
                .strip_prefix("socket:[")?
                .strip_suffix(']')?
                .parse()
                .ok()
        })
        .collect()
}

fn ports(pids: &[u32], sockets: &BTreeMap<u64, (u16, bool)>) -> Vec<(u16, bool)> {
    let mut found: BTreeSet<(u16, bool)> = BTreeSet::new();
    for pid in pids {
        for inode in socket_inodes(*pid) {
            if let Some(socket) = sockets.get(&inode) {
                found.insert(*socket);
            }
        }
    }
    found.into_iter().collect()
}

/// The HTTP status code a loopback port answers for `path`, if it speaks HTTP.
fn http_status(port: u16, v6: bool, path: &str) -> Option<u16> {
    let address: SocketAddr = if v6 {
        ([0, 0, 0, 0, 0, 0, 0, 1], port).into()
    } else {
        ([127, 0, 0, 1], port).into()
    };
    let mut stream = TcpStream::connect_timeout(&address, HTTP_LIMIT).ok()?;
    stream.set_read_timeout(Some(HTTP_LIMIT)).ok()?;
    stream.set_write_timeout(Some(HTTP_LIMIT)).ok()?;
    let host = if v6 { "[::1]" } else { "127.0.0.1" };
    write!(
        stream,
        "GET {path} HTTP/1.0\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    let mut head = [0_u8; 16];
    let mut read = 0;
    while read < head.len() {
        match stream.read(&mut head[read..]) {
            Ok(0) | Err(_) => break,
            Ok(count) => read += count,
        }
    }
    let text = std::str::from_utf8(&head[..read]).ok()?;
    text.strip_prefix("HTTP/")?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

/// The primary URL of the first port that serves a page.
fn primary_url(ports: &[(u16, bool)]) -> Option<String> {
    for (port, v6) in ports {
        let host = if *v6 {
            "[::1]".to_owned()
        } else {
            "127.0.0.1".to_owned()
        };
        let mut answered = false;
        for path in ["/", "/index.html"] {
            match http_status(*port, *v6, path) {
                Some(404) => answered = true,
                Some(_) => return Some(format!("http://{host}:{port}{path}")),
                None => break,
            }
        }
        if answered {
            return Some(format!("http://{host}:{port}/"));
        }
    }
    None
}

fn cgroup_pids(group: &Path, out: &mut Vec<u32>, depth: usize) {
    if let Ok(text) = fs::read_to_string(group.join("cgroup.procs")) {
        out.extend(
            text.lines()
                .filter_map(|line| line.trim().parse::<u32>().ok()),
        );
    }
    if depth < 4 {
        for entry in fs::read_dir(group)
            .into_iter()
            .flatten()
            .filter_map(Result::ok)
        {
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                cgroup_pids(&entry.path(), out, depth + 1);
            }
        }
    }
}

fn rss_kib(pid: u32) -> u64 {
    fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|text| {
            text.lines()
                .find_map(|line| line.strip_prefix("VmRSS:").map(str::to_owned))
        })
        .and_then(|value| value.split_whitespace().next()?.parse().ok())
        .unwrap_or(0)
}

/// Seconds since a process started, from its start tick and the system uptime.
fn age(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name may hold spaces; fields resume after its closing parenthesis.
    let rest = &stat[stat.rfind(')')? + 2..];
    let ticks: u64 = rest.split_whitespace().nth(19)?.parse().ok()?;
    let uptime: f64 = fs::read_to_string("/proc/uptime")
        .ok()?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    // USER_HZ is 100 on every Linux architecture this crate supports.
    Some((uptime as u64).saturating_sub(ticks / 100))
}

#[cfg(not(target_os = "macos"))]
fn arguments_of(pid: u32) -> Vec<String> {
    fs::read(format!("/proc/{pid}/cmdline"))
        .map(|bytes| {
            bytes
                .split(|byte| *byte == 0)
                .filter(|part| !part.is_empty())
                .map(|part| String::from_utf8_lossy(part).into_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// A short title for a process: the executable, its subcommand and the tail
/// of the directory it serves.
fn process_title(argv: &[String]) -> String {
    let name = argv
        .first()
        .and_then(|first| Path::new(first).file_name())
        .map_or_else(
            || "?".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        );
    // Only a first argument that is not an option is a subcommand; later ones may be option values.
    let subcommand = argv.get(1).filter(|arg| !arg.starts_with('-')).cloned();
    let served = ["--source", "--source-root", "--root"]
        .iter()
        .find_map(|option| {
            let index = argv.iter().position(|arg| arg == option)?;
            let path = Path::new(argv.get(index + 1)?);
            let tail: Vec<String> = path
                .components()
                .rev()
                .take(2)
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect();
            Some(tail.into_iter().rev().collect::<Vec<_>>().join("/"))
        });
    [Some(name), subcommand, served]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ")
}

fn command_lines(program: &Path, argv: &[&str]) -> Option<String> {
    let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
    probe(program, &argv, COMMAND_LIMIT)
        .filter(|result| result.code == Some(0))
        .map(|result| result.stdout)
}

fn units() -> Vec<(String, String)> {
    let Some(systemctl) = on_path("systemctl") else {
        return Vec::new();
    };
    command_lines(
        &systemctl,
        &[
            "--user",
            "list-units",
            "--type=service",
            "--state=active",
            "--no-legend",
            "--plain",
            &format!("{UNIT_PREFIX}*"),
        ],
    )
    .unwrap_or_default()
    .lines()
    .filter_map(|line| {
        let fields: Vec<&str> = line.split_whitespace().collect();
        // UNIT LOAD ACTIVE SUB DESCRIPTION
        (fields.len() >= 4 && fields[0].starts_with(UNIT_PREFIX))
            .then(|| (fields[0].to_owned(), fields[3].to_owned()))
    })
    .collect()
}

/// A unit's cgroup directory and main process.
fn unit_group(unit: &str) -> (Option<PathBuf>, Option<u32>) {
    let Some(text) = on_path("systemctl").and_then(|systemctl| {
        command_lines(
            &systemctl,
            &[
                "--user",
                "show",
                "--property=ControlGroup",
                "--property=MainPID",
                unit,
            ],
        )
    }) else {
        return (None, None);
    };
    let value = |key: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(key))
            .map(str::trim)
            .filter(|value| !value.is_empty())
    };
    (
        value("ControlGroup=")
            .map(|group| Path::new("/sys/fs/cgroup").join(group.trim_start_matches('/'))),
        value("MainPID=")
            .and_then(|pid| pid.parse().ok())
            .filter(|pid| *pid != 0),
    )
}

/// The suite executable a process runs, when it is one of [`SERVERS`].
fn server_name(pid: u32) -> Option<String> {
    let exe = fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let name = exe
        .file_name()?
        .to_str()?
        .trim_end_matches(" (deleted)")
        .to_owned();
    SERVERS.contains(&name.as_str()).then_some(name)
}

/// Containers labelled by `host service`: name, status, published host ports.
fn containers() -> Vec<(String, String, Vec<u16>)> {
    let Some(podman) = on_path("podman") else {
        return Vec::new();
    };
    command_lines(
        &podman,
        &[
            "ps",
            "--filter",
            CONTAINER_LABEL,
            "--format",
            "{{.Names}}|{{.Status}}|{{.Ports}}",
        ],
    )
    .unwrap_or_default()
    .lines()
    .filter_map(|line| {
        let mut parts = line.splitn(3, '|');
        let (name, status, published) = (parts.next()?, parts.next()?, parts.next().unwrap_or(""));
        let ports = published
            .split(',')
            .filter_map(|mapping| {
                mapping
                    .split("->")
                    .next()?
                    .rsplit(':')
                    .next()?
                    .trim()
                    .parse()
                    .ok()
            })
            .collect();
        Some((name.to_owned(), status.to_owned(), ports))
    })
    .collect()
}

pub(crate) fn discover() -> Vec<Entry> {
    let sockets = listening();
    let mut entries = Vec::new();
    let mut claimed: BTreeSet<u32> = BTreeSet::new();
    let containers = containers();
    for (unit, sub) in units() {
        let mut pids = Vec::new();
        let (group, main) = unit_group(&unit);
        if let Some(group) = group {
            cgroup_pids(&group, &mut pids, 0);
        }
        pids.sort_unstable();
        pids.dedup();
        // A unit is its main process and its helpers. A suite server that some
        // other process in it started (a test, a script) is an entry of its own.
        pids.retain(|pid| {
            Some(*pid) == main || server_name(*pid).is_none() || ports(&[*pid], &sockets).is_empty()
        });
        claimed.extend(&pids);
        let found = ports(&pids, &sockets);
        let name = unit.trim_end_matches(".service");
        let container = containers
            .iter()
            .find(|(container, _, _)| container == name);
        entries.push(Entry {
            id: format!("unit:{unit}"),
            kind: "unit",
            title: name.trim_start_matches(UNIT_PREFIX).to_owned(),
            state: container.map_or(sub, |(_, status, _)| status.clone()),
            url: primary_url(&found),
            ports: container.map_or_else(
                || found.iter().map(|(port, _)| *port).collect(),
                |(_, _, ports)| ports.clone(),
            ),
            rss_kib: pids.iter().map(|pid| rss_kib(*pid)).sum(),
            age_seconds: pids.iter().filter_map(|pid| age(*pid)).max(),
            container: container.map(|(name, _, _)| name.clone()),
            pids,
        });
    }
    for (name, status, published) in &containers {
        if entries
            .iter()
            .any(|entry| entry.container.as_deref() == Some(name.as_str()))
        {
            continue;
        }
        entries.push(Entry {
            id: format!("container:{name}"),
            kind: "container",
            title: name.trim_start_matches(UNIT_PREFIX).to_owned(),
            state: status.clone(),
            pids: Vec::new(),
            ports: published.clone(),
            url: None,
            rss_kib: 0,
            age_seconds: None,
            container: Some(name.clone()),
        });
    }
    cfg_select! {
        target_os = "macos" => {
            entries.extend(macos::discover(&macos::Native, &claimed, std::process::id()));
        }
        _ => {
            discover_procfs(&mut entries, &claimed, &sockets);
        }
    }
    entries
}

#[cfg(not(target_os = "macos"))]
fn discover_procfs(
    entries: &mut Vec<Entry>,
    claimed: &BTreeSet<u32>,
    sockets: &BTreeMap<u64, (u16, bool)>,
) {
    let uid = own_uid();
    let mut processes: Vec<u32> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| !claimed.contains(pid) && *pid != std::process::id())
        .collect();
    processes.sort_unstable();
    for pid in processes {
        if uid.is_none()
            || fs::metadata(format!("/proc/{pid}"))
                .ok()
                .map(|metadata| metadata.uid())
                != uid
        {
            continue;
        }
        if server_name(pid).is_none() {
            continue;
        }
        let found = ports(&[pid], sockets);
        if found.is_empty() {
            continue;
        }
        entries.push(Entry {
            id: format!("pid:{pid}"),
            kind: "process",
            title: process_title(&arguments_of(pid)),
            state: "running".to_owned(),
            url: primary_url(&found),
            ports: found.iter().map(|(port, _)| *port).collect(),
            rss_kib: rss_kib(pid),
            age_seconds: age(pid),
            container: None,
            pids: vec![pid],
        });
    }
}

// ---------------------------------------------------------------- actions

fn find(id: &str) -> Result<Entry, String> {
    discover()
        .into_iter()
        .find(|entry| entry.id == id)
        .ok_or_else(|| format!("{id} is not running now; host processes lists what is"))
}

fn duration(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds} s"),
        60..3600 => format!("{} min", seconds / 60),
        3600..86400 => format!("{} h {} min", seconds / 3600, seconds % 3600 / 60),
        _ => format!("{} d {} h", seconds / 86400, seconds % 86400 / 3600),
    }
}

/// The status overview of one entry, as lines.
pub(crate) fn status_lines(entry: &Entry) -> Vec<String> {
    let mut lines = vec![
        format!("{}  ({})", entry.title, entry.kind),
        format!("state    {}", entry.state),
    ];
    if let Some(url) = &entry.url {
        lines.push(format!("url      {url}"));
    }
    if !entry.ports.is_empty() {
        lines.push(format!(
            "ports    {}",
            entry
                .ports
                .iter()
                .map(u16::to_string)
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(age) = entry.age_seconds {
        lines.push(format!("running  {}", duration(age)));
    }
    if entry.rss_kib > 0 {
        lines.push(format!(
            "memory   {} MiB in {} process(es)",
            entry.rss_kib / 1024,
            entry.pids.len()
        ));
    }
    lines.push(String::new());
    // Command lines, working directories and service logs can contain credentials.
    lines.push(format!("id       {}", entry.id));
    if !entry.pids.is_empty() {
        let pids = entry
            .pids
            .iter()
            .take(16)
            .map(u32::to_string)
            .collect::<Vec<_>>();
        lines.push(format!("pids     {}", pids.join(", ")));
    }
    lines
}

fn terminate_process(pid: &str) -> bool {
    pid.parse::<i32>()
        .ok()
        .filter(|pid| *pid > 0)
        .and_then(rustix::process::Pid::from_raw)
        .is_some_and(|pid| {
            rustix::process::kill_process(pid, rustix::process::Signal::TERM).is_ok()
        })
}

/// Terminate one entry and wait until discovery no longer lists it.
pub(crate) fn stop(entry: &Entry) -> Result<String, String> {
    let done = match (entry.kind, entry.id.split_once(':')) {
        ("unit", Some((_, unit))) => on_path("systemctl")
            .and_then(|systemctl| command_lines(&systemctl, &["--user", "stop", unit]))
            .is_some(),
        ("container", Some((_, name))) => on_path("podman")
            .and_then(|podman| command_lines(&podman, &["stop", "-t", "30", name]))
            .is_some(),
        ("process", Some((_, pid))) => terminate_process(pid),
        _ => false,
    };
    if !done {
        return Err(format!("{} could not be stopped", entry.title));
    }
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(15) {
        if !discover().iter().any(|known| known.id == entry.id) {
            return Ok(format!("stopped {}", entry.title));
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    Err(format!(
        "{} was asked to stop and still runs; see its status",
        entry.title
    ))
}

/// Open a URL in the person's browser, detached from this process.
pub(crate) fn open(url: &str) -> Result<String, String> {
    let opener = on_path("xdg-open")
        .or_else(|| on_path("open"))
        .ok_or("no xdg-open on PATH to open the browser")?;
    Command::new(opener)
        .arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| format!("opened {url}"))
        .map_err(|error| format!("could not open {url}: {error}"))
}

pub(super) fn run(args: &[String]) -> Result<u8, String> {
    let arguments = Arguments::parse(
        args,
        &["--root", "--width"],
        &["--json", "--watch", "--dock"],
    )?;
    let words: Vec<&str> = arguments.positionals.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] if arguments.switch("--watch") => {
            let width = arguments.one("--width")?.map_or(Ok(DOCK_WIDTH), |width| width.parse().map_err(|_| "--width must be a number of columns".to_owned()))?;
            if arguments.switch("--dock") {
                dock(width);
            }
            watch()
        }
        [] => {
            let entries = discover();
            if arguments.switch("--json") {
                crate::terminal::output(serde_json::json!({"format": "critx-host-processes/1", "processes": entries}))?;
            } else if entries.is_empty() {
                status_line!("no CritX process is running");
            } else {
                for entry in &entries {
                    status_line!("{:<34} {:<9} {:<22} {}", entry.id, entry.kind, entry.title, entry.url.as_deref().unwrap_or(&entry.state));
                }
            }
            Ok(0)
        }
        ["open-pane"] => open_pane(),
        ["open", id] => {
            let entry = find(id)?;
            let url = entry.url.ok_or_else(|| format!("{} serves no page", entry.title))?;
            status_line!("{}", open(&url)?);
            Ok(0)
        }
        ["status", id] => {
            for line in status_lines(&find(id)?) {
                status_line!("{line}");
            }
            Ok(0)
        }
        ["stop", id] => {
            status_line!("{}", stop(&find(id)?)?);
            Ok(0)
        }
        _ => Err("use: host processes [--json] | open ID | status ID | stop ID | --watch [--dock] [--width N]".into()),
    }
}

// ---------------------------------------------------------------- herdr dock

const PANE_LABEL: &str = "CritX processes";

/// The herdr action: focus this tab's processes pane, or open one beside the
/// focused pane (it docks itself on start).
fn open_pane() -> Result<u8, String> {
    let herdr = herdr::binary();
    let plugin = std::env::var("HERDR_PLUGIN_ID").unwrap_or_else(|_| herdr::PLUGIN_ID.to_owned());
    let call = |argv: &[&str]| -> Option<Value> {
        let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
        probe(&herdr, &argv, Duration::from_secs(5))
            .filter(|result| result.code == Some(0))
            .and_then(|result| serde_json::from_str(&result.stdout).ok())
    };
    let panes = call(&["pane", "list"])
        .map(|value| value["result"]["panes"].clone())
        .unwrap_or(Value::Null);
    let tab = std::env::var("HERDR_TAB_ID").ok();
    let workspace = std::env::var("HERDR_WORKSPACE_ID").ok();
    let here = |entry: &&Value| match (&tab, &workspace) {
        (Some(tab), _) => entry["tab_id"] == tab.as_str(),
        (None, Some(workspace)) => entry["workspace_id"] == workspace.as_str(),
        (None, None) => entry["focused"] == true,
    };
    let in_tab: Vec<&Value> = panes
        .as_array()
        .into_iter()
        .flatten()
        .filter(here)
        .collect();
    if let Some(existing) = in_tab
        .iter()
        .find(|entry| entry["label"] == PANE_LABEL)
        .and_then(|entry| entry["pane_id"].as_str())
    {
        call(&[
            "plugin",
            "pane",
            "focus",
            "--plugin",
            &plugin,
            "--entrypoint",
            "processes",
        ]);
        status_line!("{PANE_LABEL} is open in {existing}");
        return Ok(0);
    }
    let target = std::env::var("HERDR_PANE_ID")
        .ok()
        .or_else(|| {
            in_tab
                .iter()
                .find(|entry| entry["focused"] == true)
                .or(in_tab.first())
                .and_then(|entry| entry["pane_id"].as_str().map(str::to_owned))
        })
        .ok_or("no herdr pane to open beside; run this from a herdr action or pane")?;
    call(&[
        "plugin",
        "pane",
        "open",
        "--plugin",
        &plugin,
        "--entrypoint",
        "processes",
        "--placement",
        "split",
        "--target-pane",
        &target,
        "--direction",
        "right",
        "--focus",
    ])
    .ok_or("herdr did not open the pane; is the critx.suite plugin linked?")?;
    Ok(0)
}

/// Move the calling herdr pane to the left edge of its tab, narrow it, and let
/// it receive right clicks. Display only: any failure leaves the pane where it is.
fn dock(width: u16) {
    let Ok(pane) = std::env::var("HERDR_PANE_ID") else {
        return;
    };
    let herdr = herdr::binary();
    let call = |argv: &[&str]| -> Option<Value> {
        let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
        probe(&herdr, &argv, Duration::from_secs(3))
            .filter(|result| result.code == Some(0))
            .and_then(|result| serde_json::from_str(&result.stdout).ok())
    };
    call(&["pane", "input", "--right-click", "pane", &pane]);
    let layout = |call: &dyn Fn(&[&str]) -> Option<Value>| {
        call(&["pane", "layout", "--pane", &pane]).map(|value| value["result"]["layout"].clone())
    };
    let Some(current) = layout(&call) else { return };
    let rect = |layout: &Value, id: &str| {
        layout["panes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|entry| entry["pane_id"] == id)
            .map(|entry| entry["rect"].clone())
    };
    // One step left at a time: the other panes keep their order.
    let mut x = rect(&current, &pane).and_then(|own| own["x"].as_u64());
    for _ in 0..16 {
        if x.is_none_or(|x| x == 0) {
            break;
        }
        call(&["pane", "swap", "--pane", &pane, "--direction", "left"]);
        let moved = layout(&call)
            .and_then(|now| rect(&now, &pane))
            .and_then(|own| own["x"].as_u64());
        if moved == x {
            break;
        }
        x = moved;
    }
    let Some(after) = layout(&call) else { return };
    let (Some(own), Some(total)) = (rect(&after, &pane), after["area"]["width"].as_f64()) else {
        return;
    };
    let own_width = own["width"].as_f64().unwrap_or(0.0);
    if own["x"].as_u64() != Some(0) || total <= 0.0 || own_width <= 0.0 {
        return;
    }
    let delta = (own_width - f64::from(width)) / total;
    if delta.abs() > 0.01 {
        let amount = format!("{:.3}", delta.abs());
        call(&[
            "pane",
            "resize",
            "--pane",
            &pane,
            "--direction",
            if delta > 0.0 { "left" } else { "right" },
            "--amount",
            &amount,
        ]);
    }
}

// ---------------------------------------------------------------- the watching pane

/// One input event of the watching pane.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Event {
    Click { button: u8, column: u16, row: u16 },
    Key(char),
    Up,
    Down,
    Enter,
    Escape,
}

/// Parse SGR mouse reports (`ESC [ < b ; x ; y M`), arrow keys and plain keys.
/// Releases, motion and wheel reports are dropped.
pub(crate) fn parse_events(bytes: &[u8]) -> Vec<Event> {
    let mut events = Vec::new();
    let mut index = 0;
    while index < bytes.len() {
        let rest = &bytes[index..];
        if rest.starts_with(b"\x1b[<") {
            let end = rest.iter().position(|byte| *byte == b'M' || *byte == b'm');
            let Some(end) = end else { break };
            let body = String::from_utf8_lossy(&rest[3..end]).into_owned();
            let numbers: Vec<u16> = body
                .split(';')
                .filter_map(|part| part.parse().ok())
                .collect();
            if rest[end] == b'M' && numbers.len() == 3 && numbers[0] < 3 {
                events.push(Event::Click {
                    button: numbers[0] as u8,
                    column: numbers[1],
                    row: numbers[2],
                });
            }
            index += end + 1;
        } else if rest.starts_with(b"\x1b[A") || rest.starts_with(b"\x1bOA") {
            events.push(Event::Up);
            index += 3;
        } else if rest.starts_with(b"\x1b[B") || rest.starts_with(b"\x1bOB") {
            events.push(Event::Down);
            index += 3;
        } else if rest[0] == 0x1b {
            // A lone escape, or a sequence this pane does not use.
            let length = if rest.len() > 1 && rest[1] == b'[' {
                rest.iter()
                    .skip(2)
                    .position(|byte| byte.is_ascii_alphabetic() || *byte == b'~')
                    .map_or(rest.len(), |position| position + 3)
            } else {
                1
            };
            if length == 1 {
                events.push(Event::Escape);
            }
            index += length;
        } else if rest[0] == b'\r' || rest[0] == b'\n' {
            events.push(Event::Enter);
            index += 1;
        } else {
            if rest[0].is_ascii_graphic() {
                events.push(Event::Key(rest[0] as char));
            }
            index += 1;
        }
    }
    events
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MenuItem {
    Open,
    Status,
    Terminate,
    Confirm,
    Keep,
}

impl MenuItem {
    const fn label(self) -> &'static str {
        match self {
            Self::Open => "Open in browser",
            Self::Status => "Status overview",
            Self::Terminate => "Terminate…",
            Self::Confirm => "Terminate now",
            Self::Keep => "Keep running",
        }
    }
}

enum Mode {
    List,
    Menu {
        entry: usize,
        row: u16,
        items: Vec<MenuItem>,
        selected: usize,
    },
    Status {
        lines: Vec<String>,
    },
}

struct Screen {
    entries: Vec<Entry>,
    selected: usize,
    mode: Mode,
    message: String,
    /// Screen row (1-based) to entry index, from the last frame.
    rows: BTreeMap<u16, usize>,
    /// Screen row to menu item index, from the last frame.
    menu_rows: BTreeMap<u16, usize>,
    width: u16,
    height: u16,
}

fn truncate(text: &str, width: usize) -> String {
    let text = crate::terminal::line(text);
    if text.chars().count() <= width {
        return text;
    }
    let mut out: String = text.chars().take(width.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    if text.is_empty() {
        return vec![String::new()];
    }
    let characters: Vec<char> = crate::terminal::line(text).chars().collect();
    characters
        .chunks(width.max(1))
        .map(|chunk| chunk.iter().collect())
        .collect()
}

impl Screen {
    fn frame(&mut self) -> String {
        // The last column stays empty: writing it would wrap on some terminals.
        let width = usize::from(self.width.max(10)) - 1;
        let mut lines: Vec<String> = Vec::new();
        self.rows.clear();
        self.menu_rows.clear();
        lines.push(format!(
            "\x1b[1mCritX processes\x1b[0m \x1b[2m{}\x1b[0m",
            self.entries.len()
        ));
        lines.push(format!("\x1b[2m{}\x1b[0m", "─".repeat(width)));
        match &self.mode {
            Mode::Status { lines: status } => {
                for line in status {
                    lines.extend(wrap(line, width));
                }
                lines.push(String::new());
                lines.push("\x1b[2mclick or any key: back\x1b[0m".to_owned());
            }
            _ => {
                if self.entries.is_empty() {
                    lines.push("\x1b[2mnothing running\x1b[0m".to_owned());
                }
                for (index, entry) in self.entries.iter().enumerate() {
                    let dot = if entry.state.starts_with("running") || entry.state.starts_with("Up")
                    {
                        "\x1b[32m●\x1b[0m"
                    } else {
                        "\x1b[33m●\x1b[0m"
                    };
                    let marker = if index == self.selected {
                        "\x1b[7m"
                    } else {
                        ""
                    };
                    let row = lines.len() as u16 + 1;
                    self.rows.insert(row, index);
                    self.rows.insert(row + 1, index);
                    lines.push(format!(
                        "{dot} {marker}{}\x1b[0m",
                        truncate(&entry.title, width - 2)
                    ));
                    let detail = entry.url.clone().unwrap_or_else(|| {
                        if entry.ports.is_empty() {
                            entry.state.clone()
                        } else {
                            format!(
                                "{} · port {}",
                                entry.state,
                                entry
                                    .ports
                                    .iter()
                                    .map(u16::to_string)
                                    .collect::<Vec<_>>()
                                    .join(",")
                            )
                        }
                    });
                    lines.push(format!("  \x1b[2m{}\x1b[0m", truncate(&detail, width - 2)));
                }
                if let Mode::Menu {
                    row,
                    items,
                    selected,
                    entry,
                } = &self.mode
                {
                    let title = self
                        .entries
                        .get(*entry)
                        .map(|entry| entry.title.clone())
                        .unwrap_or_default();
                    let mut menu = vec![format!("\x1b[1m{}\x1b[0m", truncate(&title, width - 2))];
                    for (index, item) in items.iter().enumerate() {
                        let style = if index == *selected { "\x1b[7m" } else { "" };
                        menu.push(format!("{style} {} \x1b[0m", item.label()));
                    }
                    // Over the list, starting at the clicked row, kept on screen.
                    let start = usize::from(*row)
                        .saturating_sub(1)
                        .min(usize::from(self.height).saturating_sub(menu.len() + 2))
                        .max(2);
                    while lines.len() < start + menu.len() {
                        lines.push(String::new());
                    }
                    for (offset, line) in menu.into_iter().enumerate() {
                        lines[start + offset] = format!("\x1b[48;5;236m{line}\x1b[K\x1b[0m");
                        if offset > 0 {
                            self.menu_rows
                                .insert((start + offset + 1) as u16, offset - 1);
                        }
                    }
                }
            }
        }
        let footer = if self.message.is_empty() {
            "click: open · right: menu · q: quit".to_owned()
        } else {
            self.message.clone()
        };
        let mut out = String::from("\x1b[H");
        let height = usize::from(self.height.max(4));
        for line in lines.iter().take(height - 1) {
            out.push_str(line);
            out.push_str("\x1b[K\r\n");
        }
        out.push_str("\x1b[J");
        out.push_str(&format!(
            "\x1b[{height};1H\x1b[2m{}\x1b[0m\x1b[K",
            truncate(&footer, width)
        ));
        out
    }

    fn menu_for(&self, entry: usize) -> Vec<MenuItem> {
        let mut items = Vec::new();
        if self
            .entries
            .get(entry)
            .is_some_and(|entry| entry.url.is_some())
        {
            items.push(MenuItem::Open);
        }
        items.extend([MenuItem::Status, MenuItem::Terminate]);
        items
    }

    /// Apply one event; returns false when the pane should close.
    fn handle(&mut self, event: Event) -> bool {
        match (&mut self.mode, event) {
            (Mode::Status { .. }, _) => self.mode = Mode::List,
            (Mode::Menu { .. }, Event::Escape | Event::Key('n') | Event::Key('q')) => {
                self.mode = Mode::List
            }
            (
                Mode::Menu {
                    selected, items, ..
                },
                Event::Up,
            ) => *selected = selected.saturating_sub(1).min(items.len() - 1),
            (
                Mode::Menu {
                    selected, items, ..
                },
                Event::Down,
            ) => *selected = (*selected + 1).min(items.len() - 1),
            (
                Mode::Menu {
                    entry,
                    items,
                    selected,
                    ..
                },
                Event::Enter,
            ) => {
                let (entry, item) = (*entry, items[*selected]);
                self.choose(entry, item);
            }
            (Mode::Menu { entry, items, .. }, Event::Click { row, .. }) => {
                let entry = *entry;
                let item = self
                    .menu_rows
                    .get(&row)
                    .and_then(|index| items.get(*index))
                    .copied();
                match item {
                    Some(item) => self.choose(entry, item),
                    None => self.mode = Mode::List,
                }
            }
            (Mode::Menu { .. }, _) => {}
            (Mode::List, Event::Key('q') | Event::Escape) => return false,
            (Mode::List, Event::Up) => self.selected = self.selected.saturating_sub(1),
            (Mode::List, Event::Down) => {
                self.selected = (self.selected + 1).min(self.entries.len().saturating_sub(1))
            }
            (Mode::List, Event::Enter | Event::Key('o')) => self.activate(self.selected),
            (Mode::List, Event::Key('s')) => self.choose(self.selected, MenuItem::Status),
            (Mode::List, Event::Key('t') | Event::Key('m')) => self.open_menu(self.selected, 3),
            (Mode::List, Event::Key('r')) => self.refresh(),
            (Mode::List, Event::Click { button, row, .. }) => {
                if let Some(index) = self.rows.get(&row).copied() {
                    self.selected = index;
                    if button == 2 {
                        self.open_menu(index, row)
                    } else if button == 0 {
                        self.activate(index)
                    }
                }
            }
            (Mode::List, Event::Key(_)) => {}
        }
        true
    }

    fn open_menu(&mut self, entry: usize, row: u16) {
        if entry < self.entries.len() {
            let items = self.menu_for(entry);
            self.mode = Mode::Menu {
                entry,
                row,
                items,
                selected: 0,
            };
        }
    }

    /// Left click or Enter: the page in the browser, or the status when nothing is served.
    fn activate(&mut self, entry: usize) {
        match self.entries.get(entry).map(|entry| entry.url.clone()) {
            Some(Some(url)) => self.message = open(&url).unwrap_or_else(|error| error),
            Some(None) => self.choose(entry, MenuItem::Status),
            None => {}
        }
    }

    fn choose(&mut self, entry: usize, item: MenuItem) {
        let Some(target) = self.entries.get(entry).cloned() else {
            self.mode = Mode::List;
            return;
        };
        self.mode = Mode::List;
        match item {
            MenuItem::Open => self.activate(entry),
            MenuItem::Status => {
                self.mode = Mode::Status {
                    lines: status_lines(&target),
                }
            }
            MenuItem::Terminate => {
                let row = self
                    .rows
                    .iter()
                    .find(|(_, index)| **index == entry)
                    .map_or(3, |(row, _)| *row);
                self.mode = Mode::Menu {
                    entry,
                    row,
                    items: vec![MenuItem::Confirm, MenuItem::Keep],
                    selected: 0,
                };
                self.message = format!("Terminate {}? Enter confirms, n keeps it", target.title);
            }
            MenuItem::Confirm => {
                self.message = format!("stopping {}…", target.title);
                self.message = stop(&target).unwrap_or_else(|error| error);
                self.refresh();
            }
            MenuItem::Keep => self.message.clear(),
        }
    }

    fn refresh(&mut self) {
        self.entries = discover();
        self.selected = self.selected.min(self.entries.len().saturating_sub(1));
    }
}

/// Terminal state the watching pane changes, restored on drop.
struct Terminal {
    saved: Option<String>,
}

fn stty(argv: &[&str]) -> Option<String> {
    let output = Command::new("stty")
        .args(argv)
        .stdin(Stdio::inherit())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

impl Terminal {
    fn enter() -> Result<Self, String> {
        let saved = stty(&["-g"]).ok_or("--watch needs a terminal")?;
        stty(&["raw", "-echo", "min", "0", "time", "5"]).ok_or("the terminal refused raw mode")?;
        // Alternate screen, hidden cursor, button presses as SGR mouse reports.
        let terminal = Self { saved: Some(saved) };
        Self::draw("\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h")?;
        Ok(terminal)
    }

    fn draw(frame: &str) -> Result<(), String> {
        let mut out = std::io::stdout().lock();
        out.write_all(frame.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|error| format!("cannot draw process pane: {error}; check the terminal"))
    }

    fn size() -> (u16, u16) {
        stty(&["size"])
            .and_then(|text| {
                let mut parts = text.split_whitespace().map(|part| part.parse::<u16>().ok());
                Some((parts.next()??, parts.next()??))
            })
            .map_or((24, 40), |(rows, columns)| (columns, rows))
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = Self::draw("\x1b[?1006l\x1b[?1000l\x1b[?25h\x1b[?1049l");
        if let Some(saved) = self.saved.take() {
            stty(&[&saved]);
        }
    }
}

fn watch() -> Result<u8, String> {
    let terminal = Terminal::enter()?;
    let (width, height) = Terminal::size();
    let mut screen = Screen {
        entries: discover(),
        selected: 0,
        mode: Mode::List,
        message: String::new(),
        rows: BTreeMap::new(),
        menu_rows: BTreeMap::new(),
        width,
        height,
    };
    let mut stdin = std::io::stdin();
    let mut buffer = [0_u8; 256];
    let mut last = Instant::now();
    loop {
        let frame = screen.frame();
        Terminal::draw(&frame)?;
        let read = stdin
            .read(&mut buffer)
            .map_err(|e| format!("cannot read process pane input: {e}"))?;
        let mut keep = true;
        for event in parse_events(&buffer[..read]) {
            keep &= screen.handle(event);
        }
        if !keep {
            break;
        }
        if last.elapsed() >= REFRESH && matches!(screen.mode, Mode::List) {
            let (width, height) = Terminal::size();
            screen.width = width;
            screen.height = height;
            screen.refresh();
            last = Instant::now();
        }
    }
    drop(terminal);
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(title: &str, url: Option<&str>) -> Entry {
        Entry {
            id: format!("pid:{title}"),
            kind: "process",
            title: title.to_owned(),
            state: "running".to_owned(),
            pids: vec![1],
            ports: vec![8080],
            url: url.map(str::to_owned),
            rss_kib: 0,
            age_seconds: None,
            container: None,
        }
    }

    #[test]
    fn mouse_and_keys_are_parsed_and_releases_dropped() {
        let events =
            parse_events(b"\x1b[<0;5;3M\x1b[<0;5;3m\x1b[<2;1;7M\x1b[<64;1;1Mq\x1b[A\x1b[B\r\x1b");
        assert_eq!(
            events,
            [
                Event::Click {
                    button: 0,
                    column: 5,
                    row: 3
                },
                Event::Click {
                    button: 2,
                    column: 1,
                    row: 7
                },
                Event::Key('q'),
                Event::Up,
                Event::Down,
                Event::Enter,
                Event::Escape
            ]
        );
    }

    #[test]
    fn a_right_click_opens_the_menu_and_terminate_asks_first() {
        let mut screen = Screen {
            entries: vec![
                entry("docs", Some("http://127.0.0.1:1/")),
                entry("other", None),
            ],
            selected: 0,
            mode: Mode::List,
            message: String::new(),
            rows: BTreeMap::new(),
            menu_rows: BTreeMap::new(),
            width: 38,
            height: 30,
        };
        let frame = screen.frame();
        assert!(frame.contains("CritX processes") && frame.contains("http://127.0.0.1:1/"));
        // Entries start on row 3: two rows each.
        assert_eq!(screen.rows.get(&5), Some(&1));
        assert!(screen.handle(Event::Click {
            button: 2,
            column: 2,
            row: 5
        }));
        assert!(
            matches!(&screen.mode, Mode::Menu { entry: 1, items, .. } if items == &vec![MenuItem::Status, MenuItem::Terminate])
        );
        screen.frame();
        let terminate = screen
            .menu_rows
            .iter()
            .find(|(_, index)| **index == 1)
            .map(|(row, _)| *row)
            .unwrap_or_default();
        assert!(screen.handle(Event::Click {
            button: 0,
            column: 2,
            row: terminate
        }));
        assert!(
            matches!(&screen.mode, Mode::Menu { items, .. } if items == &vec![MenuItem::Confirm, MenuItem::Keep])
        );
        assert!(screen.message.starts_with("Terminate other?"));
        assert!(screen.handle(Event::Key('n')));
        assert!(matches!(screen.mode, Mode::List));
        assert!(!screen.handle(Event::Key('q')));
    }

    #[test]
    fn titles_name_the_tool_its_subcommand_and_what_it_serves() {
        let argv: Vec<String> = [
            "/x/critx-regen",
            "--dev",
            "--offline",
            "--source",
            "/w/critx-workflow/workflow/docs",
            "--http",
            "127.0.0.1:0",
        ]
        .map(String::from)
        .to_vec();
        assert_eq!(process_title(&argv), "critx-regen workflow/docs");
        let argv: Vec<String> = ["/t/critx-workflow", "serve", "--root", "/tmp/site"]
            .map(String::from)
            .to_vec();
        assert_eq!(process_title(&argv), "critx-workflow serve tmp/site");
        assert_eq!(duration(4000), "1 h 6 min");
    }
}
