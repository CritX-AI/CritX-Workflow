//! Darwin process discovery via libproc, with the native queries behind a trait.

use std::{collections::BTreeSet, path::Path};

use super::{Entry, SERVERS, primary_url, process_title};

pub(super) trait ProcessQueries {
    fn owned_pids(&self) -> Vec<u32>;
    fn executable(&self, pid: u32) -> Option<String>;
    fn sockets(&self, pid: u32) -> impl Iterator<Item = SocketFdInfo>;
    fn arguments(&self, pid: u32) -> Vec<String>;
    fn usage(&self, pid: u32) -> (u64, Option<u64>);
}

// The 64-bit socket_fdinfo ABI in Darwin's <sys/proc_info.h>. libc exposes
// proc_pidfdinfo but not this record. Read only the fields needed for listeners.
pub(super) struct SocketFdInfo([u8; 792]);

impl SocketFdInfo {
    fn listener(&self) -> Option<(u16, bool)> {
        const SO_ACCEPTCONN: u16 = 0x0002;
        const SOCKINFO_TCP: i32 = 2;
        const INI_IPV4: u8 = 0x01;
        const INI_IPV6: u8 = 0x02;
        let options = u16::from_ne_bytes([self.0[188], self.0[189]]); // psi.soi_options
        let kind = i32::from_ne_bytes(self.0[256..260].try_into().ok()?); // psi.soi_kind
        if options & SO_ACCEPTCONN == 0 || kind != SOCKINFO_TCP {
            return None;
        }
        // insi_lport is a network-order u16 stored in a native C int.
        let port = u16::from_be(
            u16::try_from(i32::from_ne_bytes(self.0[268..272].try_into().ok()?)).ok()?,
        );
        let families = self.0[288]; // psi.soi_proto.pri_tcp.tcpsi_ini.insi_vflag
        (port != 0 && families & (INI_IPV4 | INI_IPV6) != 0)
            .then_some((port, families & INI_IPV4 == 0))
    }
}

pub(super) fn discover(
    api: &impl ProcessQueries,
    claimed: &BTreeSet<u32>,
    self_pid: u32,
) -> Vec<Entry> {
    let mut pids = api.owned_pids();
    pids.sort_unstable();
    pids.into_iter()
        .filter_map(|pid| {
            if pid == 0 || pid == self_pid || claimed.contains(&pid) {
                return None;
            }
            let exe = api.executable(pid)?;
            let name = Path::new(&exe).file_name()?.to_str()?;
            if !SERVERS.contains(&name) {
                return None;
            }
            let mut ports: Vec<_> = api
                .sockets(pid)
                .filter_map(|socket| socket.listener())
                .collect();
            if ports.is_empty() {
                return None;
            }
            ports.sort_unstable();
            ports.dedup();
            let args = api.arguments(pid);
            let (rss_kib, age_seconds) = api.usage(pid);
            Some(Entry {
                id: format!("pid:{pid}"),
                kind: "process",
                title: if args.is_empty() {
                    name.to_owned()
                } else {
                    process_title(&args)
                },
                state: "running".to_owned(),
                ports: ports.iter().map(|(port, _)| *port).collect(),
                url: primary_url(&ports),
                rss_kib,
                age_seconds,
                container: None,
                pids: vec![pid],
            })
        })
        .collect()
}

fn parse_argv(bytes: &[u8]) -> Option<Vec<String>> {
    let (argc, strings) = bytes.split_at_checked(size_of::<i32>())?;
    let argc = usize::try_from(i32::from_ne_bytes(argc.try_into().ok()?)).ok()?;
    // Skip the executable path and its NUL padding; stop after argv, before envp.
    let end = strings.iter().position(|byte| *byte == 0)?;
    let strings = &strings[end + 1..];
    let start = strings.iter().position(|byte| *byte != 0)?;
    strings[start..]
        .split_inclusive(|byte| *byte == 0)
        .take(argc)
        .map(|arg| Some(String::from_utf8_lossy(arg.strip_suffix(&[0])?).into_owned()))
        .collect::<Option<Vec<_>>>()
        .filter(|argv| argv.len() == argc)
}

#[cfg(target_os = "macos")]
pub(super) use native::Native;

#[cfg(target_os = "macos")]
mod native {
    use std::{
        ffi::c_void,
        mem::MaybeUninit,
        ptr,
        time::{SystemTime, UNIX_EPOCH},
    };

    use super::{ProcessQueries, SocketFdInfo, parse_argv};

    pub(in super::super) struct Native;

    // libproc's variable-length queries return byte counts, not record counts.
    fn records<T: Default + Clone>(mut query: impl FnMut(*mut c_void, i32) -> i32) -> Vec<T> {
        let width = size_of::<T>();
        let size = query(ptr::null_mut(), 0).max(0);
        let mut out = vec![T::default(); size as usize / width];
        if !out.is_empty() {
            let written = query(out.as_mut_ptr().cast(), size_of_val(out.as_slice()) as i32);
            out.truncate(written.max(0) as usize / width);
        }
        out
    }

    impl ProcessQueries for Native {
        fn owned_pids(&self) -> Vec<u32> {
            const PROC_UID_ONLY: u32 = 4;
            let uid = rustix::process::geteuid().as_raw();
            #[expect(unsafe_code, reason = "J-PLATFORM: bounded Darwin process query")]
            // SAFETY: records supplies a writable PID buffer or a null size query.
            records(|out, size| unsafe { libc::proc_listpids(PROC_UID_ONLY, uid, out, size) })
        }

        fn executable(&self, pid: u32) -> Option<String> {
            let mut out = [0; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
            #[expect(unsafe_code, reason = "J-PLATFORM: bounded Darwin process query")]
            // SAFETY: out is writable for the length supplied to libproc.
            let size = unsafe {
                libc::proc_pidpath(pid as i32, out.as_mut_ptr().cast(), out.len() as u32)
            };
            (size > 0).then(|| String::from_utf8_lossy(&out[..size as usize]).into_owned())
        }

        fn sockets(&self, pid: u32) -> impl Iterator<Item = SocketFdInfo> {
            const PROC_PIDFDSOCKETINFO: i32 = 3;
            let pid = pid as i32;
            #[expect(unsafe_code, reason = "J-PLATFORM: bounded Darwin process query")]
            // SAFETY: records supplies a writable array of proc_fdinfo (fd, type) pairs or a size query.
            let fds: Vec<[i32; 2]> = records(|out, size| unsafe {
                libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, out, size)
            });
            fds.into_iter()
                .filter(|fd| fd[1] == libc::PROX_FDTYPE_SOCKET)
                .filter_map(move |[fd, _]| {
                    let mut info = SocketFdInfo([0; 792]);
                    #[expect(unsafe_code, reason = "J-PLATFORM: bounded Darwin process query")]
                    // SAFETY: info provides a writable socket_fdinfo-sized buffer.
                    let size = unsafe {
                        libc::proc_pidfdinfo(
                            pid,
                            fd,
                            PROC_PIDFDSOCKETINFO,
                            info.0.as_mut_ptr().cast(),
                            info.0.len() as i32,
                        )
                    };
                    (size as usize == info.0.len()).then_some(info)
                })
        }

        fn arguments(&self, pid: u32) -> Vec<String> {
            let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as i32];
            let mut size = 0;
            #[expect(unsafe_code, reason = "J-PLATFORM: bounded Darwin process query")]
            // SAFETY: mib and size are live; a null output buffer asks only for its size.
            if unsafe {
                libc::sysctl(
                    mib.as_mut_ptr(),
                    3,
                    ptr::null_mut(),
                    &mut size,
                    ptr::null_mut(),
                    0,
                )
            } != 0
                || size == 0
            {
                return Vec::new();
            }
            let mut bytes = vec![0_u8; size];
            #[expect(unsafe_code, reason = "J-PLATFORM: bounded Darwin process query")]
            // SAFETY: bytes is writable for size bytes and sysctl only reads mib.
            if unsafe {
                libc::sysctl(
                    mib.as_mut_ptr(),
                    3,
                    bytes.as_mut_ptr().cast(),
                    &mut size,
                    ptr::null_mut(),
                    0,
                )
            } != 0
            {
                return Vec::new();
            }
            bytes.truncate(size);
            parse_argv(&bytes).unwrap_or_default()
        }

        fn usage(&self, pid: u32) -> (u64, Option<u64>) {
            let mut info = MaybeUninit::<libc::proc_taskallinfo>::uninit();
            let size = size_of::<libc::proc_taskallinfo>() as i32;
            #[expect(unsafe_code, reason = "J-PLATFORM: bounded Darwin process query")]
            // SAFETY: info is writable for size bytes. A full result initializes its integer fields.
            let info = unsafe {
                if libc::proc_pidinfo(
                    pid as i32,
                    libc::PROC_PIDTASKALLINFO,
                    0,
                    info.as_mut_ptr().cast(),
                    size,
                ) != size
                {
                    return (0, None);
                }
                info.assume_init()
            };
            let age = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|now| now.as_secs().saturating_sub(info.pbsd.pbi_start_tvsec));
            (info.ptinfo.pti_resident_size / 1024, age)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead as _, BufReader, Write as _},
        net::TcpListener,
        time::Duration,
    };

    use super::*;

    #[test]
    fn darwin_discovers_only_owned_suite_listeners_with_their_url() -> std::io::Result<()> {
        struct Fake(u16);
        impl ProcessQueries for Fake {
            fn owned_pids(&self) -> Vec<u32> {
                vec![100, 102, 103, 104, 105]
            }
            fn executable(&self, pid: u32) -> Option<String> {
                Some(
                    if pid == 102 {
                        "/other/server"
                    } else {
                        "/bin/critx-workflow"
                    }
                    .to_owned(),
                )
            }
            fn sockets(&self, pid: u32) -> impl Iterator<Item = SocketFdInfo> {
                let mut socket = SocketFdInfo([0; 792]);
                let options = if pid == 103 { 0_u16 } else { 2 };
                socket.0[188..190].copy_from_slice(&options.to_ne_bytes());
                socket.0[256..260].copy_from_slice(&2_i32.to_ne_bytes());
                socket.0[268..272].copy_from_slice(&i32::from(self.0.to_be()).to_ne_bytes());
                socket.0[288] = 1;
                [socket].into_iter()
            }
            fn arguments(&self, _: u32) -> Vec<String> {
                let mut bytes = 2_i32.to_ne_bytes().to_vec();
                bytes.extend(b"/bin/critx-workflow\0\0/bin/critx-workflow\0serve\0ENV=hidden\0");
                parse_argv(&bytes).unwrap_or_default()
            }
            fn usage(&self, _: u32) -> (u64, Option<u64>) {
                (1024, Some(15))
            }
        }
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let responder = std::thread::spawn(move || {
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < until {
                if let Ok((mut stream, _)) = listener.accept() {
                    // Darwin inherits nonblocking mode. Wait for the request within the read timeout.
                    stream.set_nonblocking(false)?;
                    stream.set_read_timeout(Some(Duration::from_millis(400)))?;
                    for line in BufReader::new(&stream).lines() {
                        if line?.is_empty() {
                            break;
                        }
                    }
                    return stream.write_all(b"HTTP/1.0 200 OK\r\n\r\n");
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "no HTTP probe",
            ))
        });
        let entries = discover(&Fake(addr.port()), &BTreeSet::from([104]), 100);
        responder
            .join()
            .map_err(|_| std::io::Error::other("HTTP responder panicked"))??;
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].id, "pid:105");
        assert_eq!(entries[0].kind, "process");
        assert_eq!(entries[0].title, "critx-workflow serve");
        assert_eq!(
            entries[0].url.as_deref(),
            Some(format!("http://{addr}/").as_str())
        );
        Ok(())
    }
}
