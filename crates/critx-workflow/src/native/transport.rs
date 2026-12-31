//! Bounded authenticated same-account Unix check service, with one request per
//! connection. Endpoints/credentials are installed native inputs, never evidence.
//! No retry/resubmit is performed after a missing or uncertain acknowledgement.
use super::*;
use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

pub const PROTOCOL: &str = "critx-check-rpc/1";
const MAX_CONNECTIONS: usize = 8;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Service {
    pub provider: ProviderIdentity,
    pub registry: ArtifactBinding,
    pub profiles: Vec<String>,
    protocol: String,
    transport: String,
    controls: Vec<ControlAction>,
    timeout_ms: u64,
    maximum_request_bytes: u64,
    maximum_response_bytes: u64,
}
impl Service {
    pub(super) fn read(bytes: &[u8]) -> Result<Self> {
        let s: Self = decode(bytes, 64 << 10)?;
        if s.protocol != PROTOCOL
            || s.transport != "unix-private"
            || !(1..=600_000).contains(&s.timeout_ms)
            || [s.maximum_request_bytes, s.maximum_response_bytes]
                .iter()
                .any(|n| !(1..=MAX_CLOSURE as u64).contains(n))
        {
            return Err(Error::Invalid);
        }
        Ok(s)
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Wait,
    SubmitOnly,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Frame {
    protocol: String,
    credential: String,
    service: ArtifactBinding,
    request: Request,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    Submit {
        plan: CapturedArtifact,
        artifacts: Vec<CapturedArtifact>,
        delivery: Mode,
    },
    Status {
        attempt: String,
    },
    Result {
        attempt: String,
    },
    Control {
        intent: NativeJobIntent,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    attempt: String,
    request: String,
    operation_id: String,
    plan: ArtifactBinding,
    provider: ProviderIdentity,
    ledger: String,
    execution: ExecutionState,
    reconciliation: ReconciliationState,
    state_sha256: Digest,
}
impl From<JobObservation> for Observation {
    fn from(o: JobObservation) -> Self {
        Self {
            attempt: o.attempt,
            request: o.request,
            operation_id: o.operation_id,
            plan: o.plan,
            provider: o.provider,
            ledger: o.ledger,
            execution: o.execution,
            reconciliation: o.reconciliation,
            state_sha256: o.state_sha256,
        }
    }
}
impl From<Observation> for JobObservation {
    fn from(o: Observation) -> Self {
        Self {
            attempt: o.attempt,
            request: o.request,
            operation_id: o.operation_id,
            plan: o.plan,
            provider: o.provider,
            ledger: o.ledger,
            execution: o.execution,
            reconciliation: o.reconciliation,
            state_sha256: o.state_sha256,
        }
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Terminal {
    receipt: ArtifactBinding,
    artifacts: Vec<CapturedArtifact>,
}
impl Terminal {
    fn from_native(t: TerminalResult) -> Result<Self> {
        Ok(Self {
            receipt: t.receipt,
            artifacts: capture(&t.artifacts)?,
        })
    }
    fn into_native(self) -> Result<TerminalResult> {
        Ok(TerminalResult {
            receipt: self.receipt,
            artifacts: self
                .artifacts
                .iter()
                .map(CapturedArtifact::open)
                .collect::<Result<_>>()?,
        })
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Response {
    Submission {
        admission: AdmissionDisposition,
        observation: Observation,
        terminal: Option<Terminal>,
    },
    Status {
        observation: Observation,
    },
    Result {
        observation: Observation,
        terminal: Option<Terminal>,
    },
    Control {
        observation: Observation,
        receipt: ControlReceipt,
    },
    Error {
        code: String,
    },
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    protocol: String,
    service: ArtifactBinding,
    response: Response,
}
fn capture(artifacts: &[OwnedArtifact]) -> Result<Vec<CapturedArtifact>> {
    artifacts
        .iter()
        .map(|a| {
            CapturedArtifact::capture(a.binding.id.clone(), a.binding.format.clone(), &a.bytes)
        })
        .collect()
}
fn token(path: &Path, uid: u32) -> Result<String> {
    let bytes = custody::private_file(path, uid, 64)?;
    if bytes.len() != 64 || !bytes.iter().all(u8::is_ascii_hexdigit) {
        return Err(Error::Custody);
    }
    String::from_utf8(bytes).map_err(|_| Error::Custody)
}
fn equal(a: &str, b: &str) -> bool {
    if a.len() != 64 || b.len() != 64 {
        return false;
    }
    a.bytes().zip(b.bytes()).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
}
fn socket_path(path: &Path, uid: u32) -> Result<()> {
    let parent = path.parent().ok_or(Error::Custody)?;
    Custody::open(parent, false)?;
    let m = std::fs::symlink_metadata(path).map_err(|_| Error::Custody)?;
    if !m.file_type().is_socket() || m.uid() != uid || m.mode() & 0o777 != 0o600 {
        return Err(Error::Custody);
    }
    Ok(())
}
fn write_frame(
    stream: &mut UnixStream,
    bytes: &[u8],
    maximum: u64,
    deadline: Instant,
) -> Result<()> {
    if bytes.len() as u64 > maximum || bytes.len() > u32::MAX as usize {
        return Err(Error::Bound);
    }
    for mut part in [&(bytes.len() as u32).to_be_bytes()[..], bytes] {
        while !part.is_empty() {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(Error::Bound)?;
            stream
                .set_write_timeout(Some(remaining))
                .map_err(|_| Error::Storage)?;
            let count = stream.write(part).map_err(|_| Error::Unresolved)?;
            if count == 0 {
                return Err(Error::Unresolved);
            }
            part = &part[count..];
        }
    }
    Ok(())
}
fn read_frame(stream: &mut UnixStream, maximum: u64, deadline: Instant) -> Result<Vec<u8>> {
    // Reapply remaining total deadline on each bounded read (not a per-byte lease).
    fn exact(stream: &mut UnixStream, mut bytes: &mut [u8], deadline: Instant) -> Result<()> {
        while !bytes.is_empty() {
            let remaining = deadline
                .checked_duration_since(Instant::now())
                .ok_or(Error::Bound)?;
            stream
                .set_read_timeout(Some(remaining))
                .map_err(|_| Error::Storage)?;
            let n = stream.read(bytes).map_err(|_| Error::Unresolved)?;
            if n == 0 {
                return Err(Error::Unresolved);
            }
            bytes = &mut bytes[n..];
        }
        Ok(())
    }
    let mut prefix = [0u8; 4];
    exact(stream, &mut prefix, deadline)?;
    let length = u32::from_be_bytes(prefix) as usize;
    if length == 0 || length as u64 > maximum {
        return Err(Error::Bound);
    }
    let mut bytes = vec![0; length];
    exact(stream, &mut bytes, deadline)?;
    Ok(bytes)
}
fn call(provider: &NativeProvider, request: Request) -> Result<Response> {
    let remote = provider
        .installation
        .remote
        .as_ref()
        .ok_or(Error::Invalid)?;
    let service = Service::read(
        &provider
            .artifacts
            .iter()
            .find(|a| a.binding == remote.service)
            .ok_or(Error::Invalid)?
            .bytes,
    )?;
    let credential = token(&remote.credential_file, provider.custody.uid)?;
    socket_path(&remote.socket, provider.custody.uid)?;
    let frame = Frame {
        protocol: PROTOCOL.into(),
        credential,
        service: remote.service.clone(),
        request,
    };
    let bytes = critx_wire::canonical_json_bytes(&frame).map_err(|_| Error::Invalid)?;
    if bytes.len() as u64 > service.maximum_request_bytes {
        return Err(Error::Bound);
    }
    let deadline = Instant::now() + Duration::from_millis(service.timeout_ms);
    // Nonblocking connect is bounded using the maintained Tokio Unix transport;
    // framing remains a fixed four-byte length, no handwritten HTTP parser.
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| Error::Storage)?;
    let stream = runtime
        .block_on(async {
            tokio::time::timeout(
                Duration::from_millis(service.timeout_ms),
                tokio::net::UnixStream::connect(&remote.socket),
            )
            .await
        })
        .map_err(|_| Error::Unresolved)?
        .map_err(|_| Error::Unresolved)?;
    let mut stream = stream.into_std().map_err(|_| Error::Storage)?;
    stream.set_nonblocking(false).map_err(|_| Error::Storage)?;
    write_frame(&mut stream, &bytes, service.maximum_request_bytes, deadline)?;
    let bytes = read_frame(&mut stream, service.maximum_response_bytes, deadline)?;
    let reply: Reply = decode(&bytes, service.maximum_response_bytes as usize)?;
    if reply.protocol != PROTOCOL || reply.service != remote.service {
        return Err(Error::Conflict);
    }
    match reply.response {
        Response::Error { code } => Err(match code.as_str() {
            "denied" => Error::Denied,
            "conflict" => Error::Conflict,
            "bound" => Error::Bound,
            "invalid" => Error::Invalid,
            "storage" => Error::Storage,
            _ => Error::Unresolved,
        }),
        response => Ok(response),
    }
}
pub(super) fn submit(
    provider: &mut NativeProvider,
    request: SubmitRequest<'_>,
) -> Result<Submission> {
    if request.authority_binding != "local-operator" {
        return Err(Error::Denied);
    }
    let (reference, bytes) = request
        .prepared
        .plan
        .admission()
        .journal_objects()
        .next()
        .ok_or(Error::Invalid)?;
    let plan = CapturedArtifact::capture(reference.id, reference.format, bytes)?;
    match call(
        provider,
        Request::Submit {
            plan,
            artifacts: capture(&request.prepared.artifacts)?,
            delivery: match request.delivery {
                Delivery::Wait => Mode::Wait,
                Delivery::SubmitOnly => Mode::SubmitOnly,
            },
        },
    )? {
        Response::Submission {
            admission,
            observation,
            terminal,
        } => Ok(Submission {
            admission,
            observation: observation.into(),
            terminal: terminal.map(Terminal::into_native).transpose()?,
        }),
        _ => Err(Error::Invalid),
    }
}
pub(super) fn job(provider: &mut NativeProvider, request: JobRequest<'_>) -> Result<JobOutcome> {
    let message = if let Some(control) = request.control {
        if control.authority_binding != "local-operator" {
            return Err(Error::Denied);
        }
        Request::Control {
            intent: NativeJobIntent {
                attempt: request.id.into(),
                request: control.request_id.into(),
                action: control.action,
                expected_state_sha256: control.expected_state_sha256,
            },
        }
    } else if !request.result {
        Request::Status {
            attempt: request.id.into(),
        }
    } else {
        Request::Result {
            attempt: request.id.into(),
        }
    };
    match call(provider, message)? {
        Response::Status { observation } => Ok(JobOutcome::Status(observation.into())),
        Response::Result {
            observation,
            terminal,
        } => Ok(JobOutcome::Result {
            observation: observation.into(),
            terminal: terminal.map(Terminal::into_native).transpose()?,
        }),
        Response::Control {
            observation,
            receipt,
        } => Ok(JobOutcome::Control {
            observation: observation.into(),
            receipt,
        }),
        _ => Err(Error::Invalid),
    }
}
/// Explicit listener setup. It never removes/replaces an existing socket. Use a
/// fresh private socket path per launch, retained root/provider for all jobs.
/// Socket authentication admits transport only; every operation separately checks
/// current native Read/action capabilities and original plan/provider/ledger.
pub fn serve(
    root: &Path,
    socket: &Path,
    credential_file: &Path,
    service_binding: &ArtifactBinding,
    roots: Option<&Path>,
) -> Result<()> {
    let provider = NativeProvider::load(root)?;
    if provider.installation.remote.is_some() {
        return Err(Error::Invalid);
    }
    let held = provider
        .artifacts
        .iter()
        .find(|a| a.binding == *service_binding)
        .ok_or(Error::Invalid)?;
    let service = Service::read(&held.bytes)?;
    if service.protocol != PROTOCOL
        || service.transport != "unix-private"
        || service.provider != provider.runtime.provider
        || service.registry != *provider.registry.binding()
        || !service.profiles.contains(&provider.runtime.profile)
    {
        return Err(Error::Invalid);
    }
    let credential = Arc::new(token(credential_file, provider.custody.uid)?);
    Custody::open(socket.parent().ok_or(Error::Custody)?, false)?;
    let listener = UnixListener::bind(socket).map_err(|_| Error::Conflict)?;
    std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600))
        .map_err(|_| Error::Custody)?;
    let active = Arc::new(AtomicUsize::new(0));
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else {
            continue;
        };
        if active.fetch_add(1, Ordering::AcqRel) >= MAX_CONNECTIONS {
            active.fetch_sub(1, Ordering::AcqRel);
            continue;
        }
        let active = active.clone();
        let root = root.to_path_buf();
        let roots = roots.map(Path::to_path_buf);
        let credential = credential.clone();
        let binding = service_binding.clone();
        let service = service.clone();
        std::thread::spawn(move || {
            struct Slot(Arc<AtomicUsize>);
            impl Drop for Slot {
                fn drop(&mut self) {
                    self.0.fetch_sub(1, Ordering::AcqRel);
                }
            }
            let _slot = Slot(active);
            let deadline = Instant::now() + Duration::from_millis(service.timeout_ms);
            let answer = (|| -> Result<Response> {
                let bytes = read_frame(&mut stream, service.maximum_request_bytes, deadline)?;
                let frame: Frame = decode(&bytes, service.maximum_request_bytes as usize)?;
                if frame.protocol != PROTOCOL
                    || frame.service != binding
                    || !equal(&credential, &frame.credential)
                {
                    return Err(Error::Denied);
                }
                let mut host = NativeProvider::load(&root)?;
                match frame.request {
                    Request::Submit {
                        plan,
                        artifacts,
                        delivery,
                    } => {
                        let held = plan.open()?;
                        let artifacts = artifacts
                            .iter()
                            .map(CapturedArtifact::open)
                            .collect::<Result<Vec<_>>>()?;
                        let compiled = host.compile(held.bytes, &artifacts, now()?)?;
                        let delivery = match delivery {
                            Mode::Wait => Delivery::Wait,
                            Mode::SubmitOnly => Delivery::SubmitOnly,
                        };
                        // Service descriptor must be pinned, not merely an RPC header.
                        if !compiled.admission().inputs().iter().any(|r| {
                            r.id == binding.id
                                && r.digest == binding.digest
                                && r.bytes == binding.bytes
                        }) {
                            return Err(Error::Conflict);
                        }
                        if let Some(roots) = roots {
                            host.roots = decode(
                                &custody::private_file(&roots, host.custody.uid, 1024 * 1024)?,
                                1024 * 1024,
                            )?;
                        }
                        let prepared = PreparedPlan {
                            plan: compiled,
                            artifacts,
                        };
                        let submission = host.admit_local(&prepared, delivery)?;
                        Ok(Response::Submission {
                            admission: submission.admission,
                            observation: submission.observation.into(),
                            terminal: submission.terminal.map(Terminal::from_native).transpose()?,
                        })
                    }
                    Request::Status { attempt } => Ok(Response::Status {
                        observation: host.observation(&attempt)?.into(),
                    }),
                    Request::Result { attempt } => {
                        let observation = host.observation(&attempt)?.into();
                        let terminal = host
                            .terminal(&attempt)?
                            .map(Terminal::from_native)
                            .transpose()?;
                        Ok(Response::Result {
                            observation,
                            terminal,
                        })
                    }
                    Request::Control { intent } => {
                        if !service.controls.contains(&intent.action) {
                            return Err(Error::Denied);
                        }
                        let receipt = host.apply_intent(&intent)?;
                        Ok(Response::Control {
                            observation: host.observation(&intent.attempt)?.into(),
                            receipt,
                        })
                    }
                }
            })();
            let response = answer.unwrap_or_else(|e| Response::Error {
                code: match e {
                    Error::Denied | Error::Custody => "denied",
                    Error::Conflict => "conflict",
                    Error::Invalid => "invalid",
                    Error::Storage => "storage",
                    #[cfg(feature = "durable-release")]
                    Error::Restore(_) | Error::WorkerBusy => "storage",
                    Error::Bound => "bound",
                    Error::Unresolved => "unresolved",
                }
                .into(),
            });
            let reply = Reply {
                protocol: PROTOCOL.into(),
                service: binding,
                response,
            };
            if let Ok(bytes) = critx_wire::canonical_json_bytes(&reply) {
                let _ = write_frame(
                    &mut stream,
                    &bytes,
                    service.maximum_response_bytes,
                    deadline,
                );
            }
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_frame_is_not_an_acknowledged_submission() {
        let (mut sender, mut receiver) = UnixStream::pair().expect("socket pair");
        sender.write_all(&12u32.to_be_bytes()).expect("prefix");
        sender.write_all(b"partial").expect("partial");
        drop(sender);
        assert!(matches!(
            read_frame(&mut receiver, 1024, Instant::now() + Duration::from_secs(1)),
            Err(Error::Unresolved)
        ));
    }
    #[test]
    fn oversized_prefix_rejects_before_payload_read() {
        let (mut sender, mut receiver) = UnixStream::pair().expect("socket pair");
        sender.write_all(&u32::MAX.to_be_bytes()).expect("prefix");
        assert!(matches!(
            read_frame(&mut receiver, 1024, Instant::now() + Duration::from_secs(1)),
            Err(Error::Bound)
        ));
    }
    #[test]
    fn credential_mismatch_and_wrong_length_are_denied() {
        assert!(!equal(&"a".repeat(64), &"b".repeat(64)));
        assert!(!equal("", ""));
        assert!(equal(&"a".repeat(64), &"a".repeat(64)));
    }
}
