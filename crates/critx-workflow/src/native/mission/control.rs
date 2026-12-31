//! Only the worker opens the writer. Other CLI processes forward typed commands
//! to its private socket, with the enrolled history attached to every request.
use super::{
    Control, Digest, EngineeringMissionHost, Error, LIMIT, Path, Result, Value, decode, fs, json,
};
use critx_duroxide::engineering::EngineeringActivities;
use std::{os::unix::fs::FileTypeExt, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{UnixListener, UnixStream},
    time::timeout,
};

const IO_LIMIT: Duration = Duration::from_secs(10);
type Reply = std::result::Result<Value, String>;

async fn receive<T: serde::de::DeserializeOwned>(stream: &mut UnixStream) -> Result<T> {
    let mut bytes = Vec::new();
    stream
        .take(LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .await?;
    Ok(decode(&bytes, LIMIT)?)
}
async fn write(stream: &mut UnixStream, body: &impl serde::Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(body)?;
    if bytes.len() > LIMIT {
        return Err(Error::Capacity("mission control message").into());
    }
    stream.write_all(&bytes).await?;
    stream.shutdown().await?;
    Ok(())
}
pub(super) async fn send(socket: &Path, history: &Digest, action: &Control) -> Result<Value> {
    let mut stream = timeout(IO_LIMIT, UnixStream::connect(socket))
        .await?
        .map_err(|_e| Error::Busy)?;
    timeout(IO_LIMIT, write(&mut stream, &(history, action))).await??;
    let wait = match action {
        Control::Wait { seconds, .. } => Duration::from_secs(*seconds),
        _ => Duration::ZERO,
    };
    let reply: Reply = timeout(wait + IO_LIMIT, receive(&mut stream)).await??;
    reply.map_err(Into::into)
}
async fn client(
    mut stream: UnixStream,
    history: Digest,
    host: EngineeringMissionHost,
    private: std::path::PathBuf,
) -> Result<()> {
    let (binding, action): (Digest, Control) = timeout(IO_LIMIT, receive(&mut stream)).await??;
    if binding != history {
        return Err(Error::Conflict.into());
    }
    let reply = action
        .apply(&host, &private)
        .await
        .map_err(|e| e.to_string());
    timeout(IO_LIMIT, write(&mut stream, &reply)).await?
}

struct Socket<'a>(&'a Path);
impl Drop for Socket<'_> {
    fn drop(&mut self) {
        let _removed = fs::remove_file(self.0);
    }
}

pub(super) async fn serve(
    socket: &Path,
    history: Digest,
    host: &EngineeringMissionHost,
    native: Arc<dyn EngineeringActivities>,
    concurrency: u16,
    grace_ms: u64,
    until: Option<&str>,
) -> Result<Value> {
    let handle = match until {
        Some(request) => Some(host.handle(request)?),
        None => None,
    };
    if fs::symlink_metadata(socket).is_ok_and(|m| m.file_type().is_socket()) {
        fs::remove_file(socket)?;
    }
    let listener = UnixListener::bind(socket)?;
    let _socket = Socket(socket);
    let worker = host.worker(native, concurrency).await?;
    let token = worker.shutdown_token();
    let stop = token.listen();
    let done = async {
        if let Some(h) = handle {
            Ok::<_, Error>(Some(host.wait(&h).await?))
        } else {
            std::future::pending().await
        }
    };
    tokio::pin!(stop, done);
    let mut clients = tokio::task::JoinSet::new();
    let status = loop {
        tokio::select! {
            result = &mut stop => { result?; break None; },
            result = &mut done => break result?,
            result = listener.accept(), if clients.len() < 32 => {
                let (stream, _peer) = result?;
                let host = host.clone();
                let history = history.clone();
                let private = socket.parent().ok_or(Error::Storage)?.to_owned();
                clients.spawn(async move {
                    let _delivered = client(stream, history, host, private).await;
                });
            }
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    };
    worker.shutdown(grace_ms).await?;
    Ok(json!({"status":status,"stopped":true}))
}
