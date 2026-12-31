#![forbid(unsafe_code)]
//! Disposable local qualification fixture. Build locally; never installed implicitly.
//! `check` evaluates a supplied definition; `probe` observes the actual OCI host.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_state::runtime::ArtifactBinding;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use critx_wire::Digest;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
use std::{
    fs,
    io::Write,
    os::unix::fs::FileTypeExt,
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis())
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn read(path: &str) -> String {
    fs::read_to_string(path).unwrap_or_default().trim().into()
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn quota(path: &str) -> std::io::Result<u64> {
    let mut file = fs::File::create(path)?;
    let block = [0u8; 65536];
    let mut bytes = 0;
    loop {
        match file.write(&block) {
            Ok(0) => break,
            Ok(n) => bytes += n as u64,
            Err(e) if e.raw_os_error() == Some(28) => break,
            Err(e) => return Err(e),
        }
        if bytes > 16 * 1024 * 1024 {
            return Err(std::io::Error::other("quota not enforced"));
        }
    }
    drop(file);
    fs::remove_file(path)?;
    Ok(bytes)
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let mode = args.get(1).map(String::as_str).unwrap_or("");
    match mode {
        "sleep" => {
            std::thread::sleep(Duration::from_secs(60));
        }
        "memory" => {
            let mut blocks = Vec::new();
            for _ in 0..128 {
                let mut b = vec![0u8; 1024 * 1024];
                for v in &mut b {
                    *v = std::hint::black_box(91);
                }
                blocks.push(b);
            }
            std::hint::black_box(blocks);
        }
        "descendants" => {
            let _child = Command::new("/critx/tool").arg("sleep").spawn()?;
            std::thread::sleep(Duration::from_secs(60));
        }
        "logs" => {
            let block = [b'x'; 4096];
            for _ in 0..1024 {
                std::io::stdout().write_all(&block)?;
            }
        }
        "probe" => {
            let before = read("/sys/fs/cgroup/cpu.stat");
            let started = Instant::now();
            let mut n = 1u64;
            while started.elapsed() < Duration::from_secs(2) {
                n = std::hint::black_box(n.wrapping_mul(6364136223846793005).wrapping_add(1));
            }
            let after = read("/sys/fs/cgroup/cpu.stat");
            std::hint::black_box(n);
            let mut children = Vec::new();
            let mut process_limit = false;
            for _ in 0..64 {
                match Command::new("/critx/tool")
                    .arg("sleep")
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                {
                    Ok(c) => children.push(c),
                    Err(e) if e.raw_os_error() == Some(11) => {
                        process_limit = true;
                        break;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            let child_count = children.len();
            for child in &mut children {
                let _ = child.kill();
                let _ = child.wait();
            }
            let denied = |p: &str| {
                fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(p)
                    .is_err()
            };
            let mut devices = Vec::new();
            let mut sockets = Vec::new();
            for entry in fs::read_dir("/dev")? {
                let entry = entry?;
                let kind = entry.file_type()?;
                if kind.is_char_device() || kind.is_block_device() {
                    devices.push(entry.file_name().to_string_lossy().into_owned());
                }
                if kind.is_socket() {
                    sockets.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
            let output_quota = quota("/output/quota")?;
            let scratch_quota = quota("/scratch/quota")?;
            let value = serde_json::json!({"format":"critx-native-oci-probe/1","cpu_max":read("/sys/fs/cgroup/cpu.max"),"cpu_burst":read("/sys/fs/cgroup/cpu.max.burst"),"cpu_before":before,"cpu_after":after,"memory_max":read("/sys/fs/cgroup/memory.max"),"swap_max":read("/sys/fs/cgroup/memory.swap.max"),"pids_max":read("/sys/fs/cgroup/pids.max"),"pids_events":read("/sys/fs/cgroup/pids.events"),"process_limit_observed":process_limit,"spawned_children":child_count,"root_readonly":denied("/critx-root-probe"),"input_readonly":denied("/input/critx-probe"),"tool_readonly":fs::OpenOptions::new().write(true).open("/critx/tool").is_err(),"network_routes":read("/proc/net/route"),"devices":devices,"sockets":sockets,"output_enospc_bytes":output_quota,"scratch_enospc_bytes":scratch_quota,"environment":std::env::vars().collect::<std::collections::BTreeMap<_,_>>(),"uid_status":read("/proc/self/status"),"mountinfo":read("/proc/self/mountinfo"),"kernel":read("/proc/sys/kernel/osrelease")});
            fs::write("/output/probe.json", serde_json::to_vec(&value)?)?;
        }
        "check" => {
            let reference: ArtifactBinding =
                serde_json::from_str(args.get(2).ok_or("definition binding argument missing")?)?;
            reference.validate()?;
            let delay = args
                .get(3)
                .ok_or("delay argument missing")?
                .parse::<u64>()?;
            let failure = args.get(4).map(String::as_str) == Some("fail");
            let started = now();
            let mut descendant = if delay >= 5000 {
                Some(Command::new("/critx/tool").arg("sleep").spawn()?)
            } else {
                None
            };
            if args.get(4).map(String::as_str) == Some("owned") {
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("/scratch/owned-effect")?
                    .write_all(b"one bounded private non-idempotent append\n")?;
            }
            fs::write(
                "/scratch/running",
                descendant.as_ref().map_or(0, |c| c.id()).to_string(),
            )?;
            std::thread::sleep(Duration::from_millis(delay));

            let mut outputs = Vec::new();
            if args.get(4).map(String::as_str) == Some("large") {
                let mut payload = fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open("/output/payload.bin")?;
                let block = [b'x'; 4096];
                for _ in 0..512 {
                    payload.write_all(&block)?;
                }
                drop(payload);
                outputs.push(ArtifactBinding {
                    id: "native-payload".into(),
                    format: "native-output/1".into(),
                    digest: Digest::from_reader(fs::File::open("/output/payload.bin")?)?,
                    bytes: 2 * 1024 * 1024,
                });
            }
            let result = serde_json::json!({"check":reference.id,"complete":true,"members":{"case":!failure},"outputs":outputs});
            if let Some(child) = descendant.as_mut() {
                let _ = child.kill();
                let _ = child.wait();
            }
            if args.get(4).map(String::as_str) == Some("logs") {
                let block = [b'x'; 4096];
                for _ in 0..1024 {
                    std::io::stdout().write_all(&block)?;
                }
            }
            if args.get(4).map(String::as_str) == Some("extra") {
                fs::write("/output/undeclared", b"undeclared output")?;
            }
            if args.get(4).map(String::as_str) == Some("malformed") {
                fs::write("/output/result.json", b"{invalid")?;
                return Ok(());
            }
            fs::write(
                "/output/result.json",
                critx_wire::canonical_json_bytes(&result)?,
            )?;
            println!(
                "{}",
                serde_json::json!({"format":"critx-native-interval/1","check":reference.id,"start_ms":started,"end_ms":now()})
            );
        }
        _ => return Err("expected probe|memory|descendants|sleep|logs|check".into()),
    }
    Ok(())
}
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn main() {
    if let Err(e) = run() {
        eprintln!("native OCI fixture: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn main() {
    eprintln!("native_oci_tool requires the Linux x86_64 OCI qualification environment");
    std::process::exit(2);
}
