//! Atomically place a stage in a private job before its first instruction.
use super::{
    Exit, Invocation, environment, reject_windows_batch, windows_command_line, windows_wide,
};
use critx_protocol::Termination;
use std::{
    ffi::{OsStr, OsString},
    fs::{File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::{MetadataExt, OpenOptionsExt},
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    thread,
    time::{Duration, Instant},
};
use windows_sys::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{FILE_NON_DIRECTORY_FILE, FILE_SYNCHRONOUS_IO_NONALERT, NtOpenFile},
    },
    Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{
            IO::*,
            JobObjects::*,
            Pipes::PeekNamedPipe,
            SystemInformation::{
                GetSystemDirectoryW, GetSystemWow64DirectoryW, GlobalMemoryStatusEx, MEMORYSTATUSEX,
            },
            SystemServices::JOB_OBJECT_MSG_JOB_MEMORY_LIMIT,
            Threading::*,
        },
    },
};

mod setup;
use setup::HelperSetup;

fn checked(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub(super) fn available_memory() -> io::Result<u64> {
    let mut host = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: measure physical and commit headroom for job admission"
    )]
    // SAFETY: initialized output buffer of the declared size.
    unsafe {
        checked(GlobalMemoryStatusEx(&mut host))?;
    }
    Ok(host.ullAvailPhys.min(host.ullAvailPageFile))
}

fn enclosing_limits(memory: u64, containment: &mut String) {
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: report queryable enclosing job limits"
    )]
    // SAFETY: null selects the runner's immediate job, if any; output matches the class and size.
    if unsafe {
        QueryInformationJobObject(
            null_mut(),
            JobObjectExtendedLimitInformation,
            (&raw mut limits).cast(),
            size_of_val(&limits) as u32,
            null_mut(),
        )
    } == 0
    {
        return;
    }
    for (kind, flag, limit) in [
        ("job", JOB_OBJECT_LIMIT_JOB_MEMORY, limits.JobMemoryLimit),
        (
            "process",
            JOB_OBJECT_LIMIT_PROCESS_MEMORY,
            limits.ProcessMemoryLimit,
        ),
    ] {
        if limits.BasicLimitInformation.LimitFlags & flag != 0 && (limit as u64) < memory {
            containment.push_str(&format!("; enclosing {kind} memory.max={limit}"));
        }
    }
}

fn job(memory: u64) -> io::Result<(OwnedHandle, OwnedHandle)> {
    if memory == 0 || memory > available_memory()? {
        return Err(io::Error::other(
            "insufficient available Windows memory; close other workloads or use a host with more available memory",
        ));
    }
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: acquire a private kernel job handle"
    )]
    // SAFETY: null name/security create an unnamed non-inheritable job owned by us on success.
    let handle = unsafe {
        let raw = CreateJobObjectW(null(), null());
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        OwnedHandle::from_raw_handle(raw)
    };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags =
        JOB_OBJECT_LIMIT_JOB_MEMORY | JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    limits.JobMemoryLimit = usize::try_from(memory).map_err(io::Error::other)?;
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: set aggregate commit and kill-on-close job limits"
    )]
    // SAFETY: live job and matching initialized fixed-size information record; the kernel copies it.
    unsafe {
        checked(SetInformationJobObject(
            handle.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ))?;
        let raw = CreateIoCompletionPort(INVALID_HANDLE_VALUE, null_mut(), 0, 1);
        if raw.is_null() {
            return Err(io::Error::last_os_error());
        }
        // The new port is owned once, and associated before the job has any members.
        let port = OwnedHandle::from_raw_handle(raw);
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT {
            CompletionKey: null_mut(),
            CompletionPort: port.as_raw_handle(),
        };
        checked(SetInformationJobObject(
            handle.as_raw_handle(),
            JobObjectAssociateCompletionPortInformation,
            (&raw const association).cast(),
            size_of_val(&association) as u32,
        ))?;
        Ok((handle, port))
    }
}

fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    windows_wide(s.encode_wide())
}

fn inheritable(h: &impl AsRawHandle) -> io::Result<OwnedHandle> {
    let mut copy = null_mut();
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: duplicate only the standard streams for inheritance"
    )]
    // SAFETY: h is borrowed throughout, the pseudo-handle denotes this process, success transfers one new handle.
    unsafe {
        let me = GetCurrentProcess();
        checked(DuplicateHandle(
            me,
            h.as_raw_handle(),
            me,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ))?;
        Ok(OwnedHandle::from_raw_handle(copy))
    }
}

// Return the ordinary drive spelling only when it resolves back to the same canonical directory.
// UNC, device paths and names that require verbatim semantics keep their original spelling.
fn child_directory(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::path::{Component, Prefix};
    let mut parts = path.components();
    if let Some(Component::Prefix(p)) = parts.next()
        && let Prefix::VerbatimDisk(letter) = p.kind()
    {
        let drive = [letter, b':'];
        let plain = Path::new(std::str::from_utf8(&drive).expect("ASCII drive letter"))
            .join(parts.as_path());
        if plain
            .canonicalize()
            .is_ok_and(|canonical| canonical == path)
        {
            return plain.into();
        }
    }
    path.into()
}

fn spawn(
    i: &Invocation<'_>,
    job: &OwnedHandle,
    stdin: File,
    stdout: io::PipeWriter,
    stderr: io::PipeWriter,
) -> io::Result<OwnedHandle> {
    if !i.exe.is_absolute() {
        return Err(io::Error::other("absolute executable required"));
    }
    reject_windows_batch(i.exe)?;
    let exe = wide(i.exe.as_os_str())?;
    let cwd = wide(child_directory(i.cwd).as_os_str())?;
    let mut cmd = wide(&windows_command_line(
        i.exe.as_os_str(),
        i.argv,
        i.python_launcher,
    ))?;
    let mut env = Vec::new();
    let endpoint = tempfile::Builder::new()
        .prefix("pdb-")
        .rand_bytes(24)
        .tempdir_in(i.scratch)?;
    let mut vars = environment(&child_directory(i.scratch), i.package_replay)?;
    vars.insert(
        "_MSPDBSRV_ENDPOINT_".into(),
        endpoint.path().file_name().unwrap().into(),
    );
    for (k, v) in vars {
        // All keys are uppercase ASCII, in Windows sort order.
        let mut row = OsString::from(k);
        row.push("=");
        row.push(v);
        env.extend(wide(&row)?);
    }
    env.push(0);
    let streams = [
        inheritable(&stdin)?,
        inheritable(&stdout)?,
        inheritable(&stderr)?,
    ];
    let handles = streams.each_ref().map(AsRawHandle::as_raw_handle);
    let jobs = [job.as_raw_handle()];
    let mut bytes = 0;
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: query startup attribute storage size"
    )]
    // SAFETY: sizing call takes a null list; the backing allocation is pointer-aligned and at least bytes long.
    unsafe {
        InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
    }
    if bytes == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut storage = vec![0usize; bytes.div_ceil(size_of::<usize>())];
    let list = storage.as_mut_ptr().cast();
    let mut pi = PROCESS_INFORMATION::default();
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: atomically create the process with job and handle lists"
    )]
    // SAFETY: storage, attribute values, handles, strings and startup/output records all remain live
    // through CreateProcessW; cb and the pointer cover the whole extended record. The initialized
    // list is deleted before backing storage or attributes drop.
    unsafe {
        checked(InitializeProcThreadAttributeList(list, 2, 0, &mut bytes))?;
        let _cleanup = std::mem::DropGuard::new(list, |p| DeleteProcThreadAttributeList(p));
        for (attr, values) in [
            (PROC_THREAD_ATTRIBUTE_JOB_LIST, jobs.as_slice()),
            (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, handles.as_slice()),
        ] {
            checked(UpdateProcThreadAttribute(
                list,
                0,
                attr as usize,
                values.as_ptr().cast(),
                size_of_val(values),
                null_mut(),
                null_mut(),
            ))?;
        }
        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: handles[0],
                hStdOutput: handles[1],
                hStdError: handles[2],
                ..Default::default()
            },
            lpAttributeList: list,
        };
        checked(CreateProcessW(
            exe.as_ptr(),
            cmd.as_mut_ptr(),
            null(),
            null(),
            1,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
            env.as_ptr().cast(),
            cwd.as_ptr(),
            (&raw const startup).cast::<STARTUPINFOW>(),
            &mut pi,
        ))?;
        // Success transfers ownership of both handles. No other process inherits the job handle.
        drop(OwnedHandle::from_raw_handle(pi.hThread));
        Ok(OwnedHandle::from_raw_handle(pi.hProcess))
    }
}

enum Members {
    Running,
    Settling,
    Empty(i32),
}

fn members(child: &OwnedHandle, job: &OwnedHandle) -> io::Result<Members> {
    let mut counts = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: observe the process and all remaining job members"
    )]
    // SAFETY: borrowed process/job handles, initialized outputs matched to their information classes.
    unsafe {
        match WaitForSingleObject(child.as_raw_handle(), 0) {
            WAIT_TIMEOUT => return Ok(Members::Running),
            WAIT_OBJECT_0 => (),
            _ => return Err(io::Error::last_os_error()),
        }
        checked(QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicAccountingInformation,
            (&raw mut counts).cast(),
            size_of_val(&counts) as u32,
            null_mut(),
        ))?;
        if counts.ActiveProcesses != 0 {
            return Ok(Members::Settling);
        }
        let mut code = 0;
        checked(GetExitCodeProcess(child.as_raw_handle(), &mut code))?;
        Ok(Members::Empty(code.cast_signed()))
    }
}

// One bounded batch per turn: a busy job cannot starve the deadline or either stream.
fn notifications(port: &OwnedHandle) -> io::Result<(bool, bool)> {
    let mut batch = [OVERLAPPED_ENTRY::default(); 32];
    let mut count = 0;
    #[expect(unsafe_code, reason = "J-PLATFORM: read job limit notifications")]
    // SAFETY: private live port, initialized output array and count, no wait; no packet pointer is dereferenced.
    let result = unsafe {
        checked(GetQueuedCompletionStatusEx(
            port.as_raw_handle(),
            batch.as_mut_ptr(),
            batch.len() as u32,
            &mut count,
            0,
            0,
        ))
    };
    if result
        .as_ref()
        .is_err_and(|e| e.raw_os_error() == Some(WAIT_TIMEOUT as i32))
    {
        return Ok((false, false));
    }
    result?;
    let events = &batch[..count as usize];
    Ok((
        events
            .iter()
            .any(|e| e.dwNumberOfBytesTransferred == JOB_OBJECT_MSG_JOB_MEMORY_LIMIT),
        events.len() == batch.len(),
    ))
}

enum Capture {
    Closed,
    Idle,
    Read,
    Exceeded,
}

fn capture(pipe: &mut io::PipeReader, file: &mut File, left: &mut u64) -> io::Result<Capture> {
    let mut available = 0;
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: bound pipe reads without waiting for a writer"
    )]
    // SAFETY: live read handle, valid output count, no peek buffer. This is the only reader.
    let peek = unsafe {
        checked(PeekNamedPipe(
            pipe.as_raw_handle(),
            null_mut(),
            0,
            null_mut(),
            &mut available,
            null_mut(),
        ))
    };
    if peek
        .as_ref()
        .is_err_and(|e| e.kind() == io::ErrorKind::BrokenPipe)
    {
        return Ok(Capture::Closed);
    }
    peek?;
    if available == 0 {
        return Ok(Capture::Idle);
    }
    let mut buf = [0; 8192];
    let ready = buf.len().min(available as usize);
    let n = pipe.read(&mut buf[..ready])?;
    let keep = (*left).min(n as u64) as usize;
    file.write_all(&buf[..keep])?;
    *left -= keep as u64;
    Ok(if keep < n {
        Capture::Exceeded
    } else {
        Capture::Read
    })
}

fn checked_linker(link: &Path, target: &str) -> io::Result<PathBuf> {
    if !link.is_absolute() || !link.is_file() {
        return Err(io::Error::other(format!(
            "not an installed linker file: {}",
            link.display()
        )));
    }
    fn installation<'a>(path: &'a Path, target: &str) -> io::Result<&'a Path> {
        super::linker_instance(path, target).ok_or_else(|| {
            io::Error::other(format!("not a {target} MSVC linker: {}", path.display()))
        })
    }
    let canonicalize = |path: &Path| {
        path.canonicalize()
            .map_err(|e| io::Error::other(format!("resolve {}: {e}", path.display())))
    };
    let instance = canonicalize(installation(link, target)?)?;
    let canonical = canonicalize(link)?;
    // A junction under VC must not turn a different installation into the selected one.
    let actual = installation(&canonical, target)?;
    if !same_directory(actual, &instance) {
        return Err(io::Error::other(format!(
            "resolved installation {} differs from {}",
            actual.display(),
            instance.display()
        )));
    }
    canonical
        .parent()
        .map(Path::to_owned)
        .ok_or_else(|| io::Error::other("linker has no directory"))
}

fn system_directory(wow64: bool) -> io::Result<PathBuf> {
    // A 32768-WCHAR capacity can wrap a 16-bit byte count in the WOW64 query.
    let mut path = vec![0u16; MAX_PATH as usize];
    loop {
        #[expect(
            unsafe_code,
            reason = "J-PLATFORM: resolve the system directory independently of the stage environment"
        )]
        // SAFETY: the writable buffer holds the specified number of UTF-16 code units.
        let len = unsafe {
            if wow64 {
                GetSystemWow64DirectoryW(path.as_mut_ptr(), path.len() as u32)
            } else {
                GetSystemDirectoryW(path.as_mut_ptr(), path.len() as u32)
            }
        } as usize;
        if len == 0 {
            let err = io::Error::last_os_error();
            if wow64 && err.raw_os_error() == Some(ERROR_CALL_NOT_IMPLEMENTED as i32) {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "no WOW64 system directory",
                ));
            }
            return Err(err);
        }
        if len >= path.len() {
            let capacity = len.max(path.len() + 1);
            if capacity > usize::from(u16::MAX) / 2 {
                return Err(io::Error::other("system directory exceeds buffer"));
            }
            path.resize(capacity, 0);
            continue;
        }
        path.truncate(len);
        let units = path.strip_suffix(&[0]).unwrap_or(&path);
        if units.is_empty() || units.contains(&0) {
            return Err(io::Error::other(
                "system directory query returned no valid path",
            ));
        }
        return Ok(PathBuf::from(OsString::from_wide(units)));
    }
}

// If canonical spellings differ, let the filesystem decide. This also respects
// case-sensitive Windows directories and non-ASCII installation names.
fn same_directory(left: &Path, right: &Path) -> bool {
    fn identity(path: &Path) -> io::Result<(u64, [u8; 16])> {
        let dir = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)?;
        let mut id = FILE_ID_INFO::default();
        #[expect(
            unsafe_code,
            reason = "J-PLATFORM: compare resolved directory identities"
        )]
        // SAFETY: live directory handle and initialized output of the requested class and size.
        unsafe {
            checked(GetFileInformationByHandleEx(
                dir.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of_val(&id) as u32,
            ))?;
        }
        Ok((id.VolumeSerialNumber, id.FileId.Identifier))
    }
    left == right || identity(left).is_ok_and(|id| identity(right).is_ok_and(|other| other == id))
}

fn member_ids(job: &OwnedHandle) -> io::Result<Vec<usize>> {
    #[repr(C)]
    struct ProcessList {
        assigned: u32,
        listed: u32,
        ids: [usize; 64],
    }
    let mut list = ProcessList {
        assigned: 0,
        listed: 0,
        ids: [0; 64],
    };
    #[expect(unsafe_code, reason = "J-PLATFORM: enumerate the complete private job")]
    // SAFETY: live job and writable PID list with the native layout and specified capacity.
    unsafe {
        checked(QueryInformationJobObject(
            job.as_raw_handle(),
            JobObjectBasicProcessIdList,
            (&raw mut list).cast(),
            size_of_val(&list) as u32,
            null_mut(),
        ))
        .map_err(|e| {
            io::Error::other(format!(
                "query job member list (assigned={}, listed={}): {e}",
                list.assigned, list.listed
            ))
        })?;
    }
    list.ids
        .get(..list.listed as usize)
        .filter(|ids| !ids.is_empty() && list.assigned == list.listed)
        .map(<[_]>::to_vec)
        .ok_or_else(|| {
            io::Error::other(format!(
                "empty or incomplete member list (assigned={}, listed={})",
                list.assigned, list.listed
            ))
        })
}

fn member_image(job: &OwnedHandle, pid: usize) -> io::Result<(OwnedHandle, PathBuf)> {
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: query the image of an identified job member"
    )]
    // SAFETY: own the opened handle throughout; initialized outputs, sized UTF-16 buffer.
    unsafe {
        let raw = OpenProcess(
            PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE | PROCESS_SYNCHRONIZE,
            0,
            u32::try_from(pid).map_err(io::Error::other)?,
        );
        if raw.is_null() {
            return Err(io::Error::other(format!(
                "OpenProcess: {}",
                io::Error::last_os_error()
            )));
        }
        let handle = OwnedHandle::from_raw_handle(raw);
        let mut member = 0;
        checked(IsProcessInJob(raw, job.as_raw_handle(), &mut member))
            .map_err(|e| io::Error::other(format!("IsProcessInJob: {e}")))?;
        if member == 0 {
            return Err(io::Error::other("no longer in job"));
        }
        let mut image = vec![0u16; 32768];
        let mut len = image.len() as u32;
        checked(QueryFullProcessImageNameW(
            raw,
            0,
            image.as_mut_ptr(),
            &mut len,
        ))
        .map_err(|e| io::Error::other(format!("QueryFullProcessImageNameW: {e}")))?;
        let units = image
            .get(..len as usize)
            .ok_or_else(|| io::Error::other("invalid image length"))?;
        Ok((handle, PathBuf::from(OsString::from_wide(units))))
    }
}

fn terminate_helper(handle: &OwnedHandle) -> io::Result<()> {
    let raw = handle.as_raw_handle();
    #[expect(unsafe_code, reason = "J-PLATFORM: end only an examined job member")]
    // SAFETY: the handle retained from inspection still identifies this process.
    unsafe {
        // Ending a console client may already have ended its console host.
        if let Err(e) = checked(TerminateProcess(raw, 0))
            && WaitForSingleObject(raw, 0) != WAIT_OBJECT_0
        {
            return Err(e);
        }
    }
    Ok(())
}

struct Member {
    process: io::Result<(OwnedHandle, PathBuf)>,
    decision: Result<&'static str, &'static str>,
}

impl Member {
    fn inspect(
        job: &OwnedHandle,
        pid: usize,
        installation: Option<&Path>,
        programs: &[&Path],
        systems: &[&Path],
    ) -> Self {
        let process = member_image(job, pid);
        let decision = process
            .as_ref()
            .map_err(|_io| "cannot inspect a remaining member")
            .and_then(|(_, reported)| {
                let resolved = reported
                    .canonicalize()
                    .map_err(|_io| "cannot resolve a member image")?;
                super::helper_location(
                    reported,
                    &resolved,
                    installation,
                    programs,
                    systems,
                    same_directory,
                    |dir| super::sibling_linker(dir, same_directory),
                )
            });
        Self { process, decision }
    }
}

fn end_linker_helpers(
    job: &OwnedHandle,
    setup: &HelperSetup,
    eligibility: impl Fn() -> Result<(), &'static str>,
) -> Result<usize, &'static str> {
    let linker = &setup.linker;
    let installation = linker.as_deref().ok().and_then(super::msvc_instance);
    let programs: Vec<_> = setup
        .programs
        .iter()
        .filter_map(|p| p.as_deref().ok())
        .collect();
    let systems = [false, true].map(|wow64| {
        let raw = system_directory(wow64);
        let resolved = raw.as_ref().ok().map(|p| p.canonicalize());
        (raw, resolved)
    });
    let directories: Vec<_> = systems
        .iter()
        .filter_map(|(_, dir)| dir.as_ref()?.as_deref().ok())
        .collect();
    let ids = member_ids(job).map_err(|_io| "cannot list remaining job members")?;
    let members: Vec<_> = ids
        .iter()
        .map(|&pid| Member::inspect(job, pid, installation, &programs, &directories))
        .collect();
    eligibility()?;
    for decision in super::companion_decisions(members.iter().map(|m| m.decision)) {
        decision?;
    }
    for member in &members {
        let (handle, _) = member
            .process
            .as_ref()
            .map_err(|_io| "cannot inspect a remaining member")?;
        terminate_helper(handle).map_err(|_io| "cannot terminate a qualified helper")?;
    }
    Ok(members.len())
}

fn supervise(
    child: &OwnedHandle,
    job: &OwnedHandle,
    port: &OwnedHandle,
    streams: &mut [(io::PipeReader, File); 2],
    mut left: u64,
    timeout: Duration,
    containment: &mut String,
    setup: &HelperSetup,
) -> io::Result<Termination> {
    let start = Instant::now();
    let mut settling = None;
    let mut reached = false;
    let mut ended_helpers = false;
    loop {
        let state = members(child, job)?;
        let (limit, queued) = notifications(port)?;
        if limit && !reached {
            containment.push_str("; job memory limit reached");
            reached = true;
        }
        let mut closed = 0;
        let mut busy = queued;
        for (pipe, file) in &mut *streams {
            match capture(pipe, file, &mut left)? {
                Capture::Exceeded => {
                    containment.push_str("; output limit reached");
                    return Ok(Termination::Incomplete);
                }
                Capture::Closed => closed += 1,
                Capture::Idle => (),
                Capture::Read => busy = true,
            }
        }
        let now = Instant::now();
        let remaining = timeout.saturating_sub(now.duration_since(start));
        if let Members::Empty(code) = state
            && !queued
            && closed == streams.len()
            && !remaining.is_zero()
        {
            return Ok(if reached {
                Termination::Incomplete
            } else {
                Termination::Code(code)
            });
        }
        let remaining = if matches!(state, Members::Running) {
            remaining
        } else {
            remaining.min(
                Duration::from_secs(2)
                    .saturating_sub(now.duration_since(*settling.get_or_insert(now))),
            )
        };
        if remaining.is_zero() {
            if matches!(state, Members::Settling) {
                let eligibility = || {
                    if start.elapsed() >= timeout {
                        Err("stage deadline reached")
                    } else if reached {
                        Err("job memory limit reached")
                    } else if ended_helpers {
                        Err("helpers already ended")
                    } else {
                        Ok(())
                    }
                };
                match end_linker_helpers(job, setup, eligibility) {
                    Ok(count) => {
                        containment.push_str(&format!("; ended linker helpers: {count}"));
                        ended_helpers = true;
                        settling = Some(now);
                        continue; // Still require an empty job, closed outputs, no limit event and time left.
                    }
                    Err(reason) => {
                        containment.push_str("; members remained after root exit; helper check: ");
                        containment.push_str(reason);
                        return Ok(Termination::Incomplete);
                    }
                }
            }
            containment.push_str(match state {
                Members::Empty(_) if closed != streams.len() => "; output did not close",
                _ => "; deadline reached",
            });
            return Ok(Termination::Incomplete);
        }
        if !busy {
            thread::sleep(remaining.min(Duration::from_millis(10)));
        }
    }
}

/// Start the stage atomically in its job. Only failures before CreateProcessW succeeds return Err.
/// To run a batch file, launch its command interpreter explicitly.
pub fn launch(i: Invocation<'_>) -> io::Result<Exit> {
    launch_with_capture(i, io::pipe()?, io::pipe()?, &HelperSetup::discover())
}

fn launch_with_capture(
    mut i: Invocation<'_>,
    (out, stdout): (io::PipeReader, io::PipeWriter),
    (err, stderr): (io::PipeReader, io::PipeWriter),
    setup: &HelperSetup,
) -> io::Result<Exit> {
    let (job, port) = job(i.memory_bytes)?;
    let stdin = match i.stdin.take() {
        Some(file) => file,
        None => File::open(r"\\.\NUL")?,
    };
    let mut streams = [
        (out, File::create_new(i.stdout)?),
        (err, File::create_new(i.stderr)?),
    ];
    let mut containment = format!("job object memory.max={} and deadline", i.memory_bytes);
    enclosing_limits(i.memory_bytes, &mut containment);
    let child = spawn(&i, &job, stdin, stdout, stderr)?;
    let termination = supervise(
        &child,
        &job,
        &port,
        &mut streams,
        i.max_output,
        i.timeout,
        &mut containment,
        setup,
    )
    .unwrap_or_else(|_| {
        containment.push_str("; observation failed");
        Termination::Incomplete
    });
    if termination == Termination::Incomplete {
        #[expect(
            unsafe_code,
            reason = "J-PLATFORM: explicitly end all outstanding job members"
        )]
        // SAFETY: live owned job; kill-on-close remains the backstop if the runner itself dies.
        if unsafe { TerminateJobObject(job.as_raw_handle(), 1) } == 0 {
            containment.push_str("; termination not confirmed");
        }
    }
    Ok(Exit {
        termination,
        containment,
    })
}

#[cfg(test)]
mod helper_tests;

#[test]
fn external_writer_does_not_hold_launch_open() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let out = io::pipe().unwrap();
    // Model the writer still held outside the job, without sending a handle into another process.
    let _external_writer = out.1.try_clone().unwrap();
    let start = Instant::now();
    let result = launch_with_capture(
        Invocation {
            exe: &std::env::current_exe().unwrap(),
            python_launcher: false,
            argv: &["--list".into()],
            cwd: dir,
            scratch: dir,
            package_replay: false,
            stdin: None,
            stdout: &dir.join("out"),
            stderr: &dir.join("err"),
            timeout: Duration::from_secs(10),
            max_output: 1 << 20,
            memory_bytes: 128 << 20,
        },
        out,
        io::pipe().unwrap(),
        &HelperSetup::fixture(Err(io::Error::other("no linker in fixture")), None),
    )
    .unwrap();
    assert_eq!(result.termination, Termination::Incomplete);
    assert!(
        result.containment.contains("output did not close"),
        "{result:?}"
    );
    assert!(start.elapsed() < Duration::from_secs(15));
}

/// The NT open resolves the whole validated key relative to a live directory handle without reparsing.
pub(crate) fn open_payload(root: &Path, key: &critx_wire::Key) -> io::Result<File> {
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(root)?;
    let meta = dir.metadata()?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(crate::files::REPARSE));
    }
    if !meta.is_dir() {
        return Err(io::Error::other("expected regular directory"));
    }
    let mut path: Vec<_> = key.as_str().replace('/', "\\").encode_utf16().collect();
    let len = u16::try_from(size_of_val(path.as_slice())).map_err(io::Error::other)?;
    let name = UNICODE_STRING {
        Length: len,
        MaximumLength: len,
        Buffer: path.as_mut_ptr(),
    };
    let attrs = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir.as_raw_handle(),
        ObjectName: &name,
        Attributes: OBJ_DONT_REPARSE | OBJ_CASE_INSENSITIVE,
        ..Default::default()
    };
    let mut handle = null_mut();
    #[expect(
        unsafe_code,
        reason = "J-PLATFORM: no-reparse file open relative to a directory handle"
    )]
    // SAFETY: counted UTF-16 name, root handle and output storage live throughout the synchronous call.
    unsafe {
        let status = NtOpenFile(
            &mut handle,
            FILE_GENERIC_READ,
            &attrs,
            &mut IO_STATUS_BLOCK::default(),
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            FILE_NON_DIRECTORY_FILE | FILE_SYNCHRONOUS_IO_NONALERT,
        );
        if status == STATUS_REPARSE_POINT_ENCOUNTERED {
            return Err(io::Error::other(crate::files::REPARSE));
        }
        if status < 0 {
            return Err(io::Error::from_raw_os_error(
                RtlNtStatusToDosError(status).cast_signed(),
            ));
        }
        let file = File::from_raw_handle(handle);
        if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(io::Error::other(crate::files::REPARSE));
        }
        // The normalized handle name, not the case-insensitive lookup spelling. Include the
        // separator before the key so a partial first component cannot match.
        let mut name = vec![0u16; 512];
        loop {
            let n = GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                name.as_mut_ptr(),
                name.len() as u32,
                FILE_NAME_NORMALIZED | VOLUME_NAME_NONE,
            ) as usize;
            if n == 0 {
                return Err(io::Error::last_os_error());
            }
            if n < name.len() {
                let exact = name[..n]
                    .strip_suffix(path.as_slice())
                    .is_some_and(|root| root.last() == Some(&u16::from(b'\\')));
                return if exact {
                    Ok(file)
                } else {
                    Err(io::Error::other(
                        "payload key spelling differs from opened name",
                    ))
                };
            }
            if n > 32_768 || n == name.len() {
                return Err(io::Error::other("cannot resolve opened payload name"));
            }
            name.resize(n, 0);
        }
    }
}
