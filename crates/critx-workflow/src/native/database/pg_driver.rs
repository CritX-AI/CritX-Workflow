// SPDX-License-Identifier: SUL-1.0
//! Owned PostgreSQL transport. Backend message lengths are admitted before the
//! driver's codec sees a header, and cancellation shuts down the original socket
//! rather than opening a cancellation connection or detaching blocked work.
use super::*;
use std::{
    io,
    net::Shutdown,
    os::unix::net::UnixStream,
    path::Path,
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
pub use tokio_postgres::{Config, IsolationLevel, NoTls, Row, Statement, types};
use tokio_postgres::{Error, ToStatement};
struct Transport {
    socket: tokio::net::UnixStream,
    header: [u8; 5],
    received: usize,
    sent: usize,
    remaining: usize,
    maximum: usize,
    exceeded: Arc<AtomicBool>,
}
impl AsyncRead for Transport {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        let this = &mut *self;
        if this.received < 5 {
            let mut header = ReadBuf::new(&mut this.header[this.received..]);
            match Pin::new(&mut this.socket).poll_read(cx, &mut header) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => {
                    let n = header.filled().len();
                    if n == 0 {
                        if this.received == 0 {
                            return Poll::Ready(Ok(()));
                        }
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "short PostgreSQL frame header",
                        )));
                    }
                    this.received += n;
                }
            }
            if this.received < 5 {
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            let length = u32::from_be_bytes([
                this.header[1],
                this.header[2],
                this.header[3],
                this.header[4],
            ]) as usize;
            if length < 4 || length.checked_add(1).is_none_or(|n| n > this.maximum) {
                this.exceeded.store(true, Ordering::Release);
                return Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "native PostgreSQL frame bound",
                )));
            }
            this.remaining = length - 4;
        }
        if this.sent < 5 {
            let n = out.remaining().min(5 - this.sent);
            out.put_slice(&this.header[this.sent..this.sent + n]);
            this.sent += n;
            if this.sent == 5 && this.remaining == 0 {
                this.received = 0;
                this.sent = 0;
            }
            return Poll::Ready(Ok(()));
        }
        let allowed = out.remaining().min(this.remaining);
        let n = {
            let bytes = out.initialize_unfilled_to(allowed);
            let mut part = ReadBuf::new(bytes);
            match Pin::new(&mut this.socket).poll_read(cx, &mut part) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Ready(Ok(())) => part.filled().len(),
            }
        };
        if n == 0 {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "short PostgreSQL frame body",
            )));
        }
        out.advance(n);
        this.remaining -= n;
        if this.remaining == 0 {
            this.received = 0;
            this.sent = 0;
        }
        Poll::Ready(Ok(()))
    }
}
impl AsyncWrite for Transport {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.socket).poll_write(cx, bytes)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.socket).poll_shutdown(cx)
    }
}
#[derive(Clone)]
pub struct CloseHandle {
    socket: Arc<UnixStream>,
}
impl std::fmt::Debug for CloseHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CloseHandle").finish_non_exhaustive()
    }
}
impl CloseHandle {
    pub fn cancel_query(&self, _: NoTls) -> io::Result<()> {
        self.socket.shutdown(Shutdown::Both)
    }
}
/// Nonserializable original socket/runtime custody, required for enrollment.
/// Configuration must supply explicit user/database and the already-authorized
/// Unix socket path; neither environment nor network/name discovery is used.
pub struct Client {
    runtime: tokio::runtime::Runtime,
    inner: tokio_postgres::Client,
    close: CloseHandle,
    exceeded: Arc<AtomicBool>,
    task: tokio::task::JoinHandle<std::result::Result<(), Error>>,
    limits: Limits,
    identity: String,
}
impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client").finish_non_exhaustive()
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.close.socket.shutdown(Shutdown::Both);
        self.task.abort();
    }
}
impl Client {
    pub fn connect(config: &Config, socket: &Path, limits: Limits) -> Result<Self> {
        limits.validate()?;
        if config.get_user().is_none() || config.get_dbname().is_none() || !socket.is_absolute() {
            return Err(invalid(
                "trust_required",
                "explicit native socket/user/database required",
            ));
        }
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(db_error)?;
        let duration = std::time::Duration::from_millis(limits.lock_wait_ms);
        let stream = runtime
            .block_on(async {
                tokio::time::timeout(duration, tokio::net::UnixStream::connect(socket)).await
            })
            .map_err(|_| {
                regen_core::Error::new(
                    regen_core::contracts::Disposition::Timeout,
                    "timeout",
                    "PostgreSQL native socket deadline",
                )
            })?
            .map_err(db_error)?;
        let stream = stream.into_std().map_err(db_error)?;
        let close = CloseHandle {
            socket: Arc::new(stream.try_clone().map_err(db_error)?),
        };
        let exceeded = Arc::new(AtomicBool::new(false));
        let maximum = usize::try_from(limits.encoded_row_bytes).map_err(|_| limit())?;
        let transport = {
            let _guard = runtime.enter();
            Transport {
                socket: tokio::net::UnixStream::from_std(stream).map_err(db_error)?,
                header: [0; 5],
                received: 0,
                sent: 0,
                remaining: 0,
                maximum,
                exceeded: exceeded.clone(),
            }
        };
        let connected = runtime.block_on(async {
            tokio::time::timeout(duration, config.connect_raw(transport, NoTls)).await
        });
        let (inner, connection) = match connected {
            Ok(Ok(v)) => v,
            Ok(Err(_)) if exceeded.load(Ordering::Acquire) => return Err(limit()),
            Ok(Err(e)) => return Err(db_error(e)),
            Err(_) => {
                return Err(regen_core::Error::new(
                    regen_core::contracts::Disposition::Timeout,
                    "timeout",
                    "PostgreSQL authentication deadline",
                ));
            }
        };
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        let metadata = std::fs::symlink_metadata(socket).map_err(db_error)?;
        if !metadata.file_type().is_socket() {
            return Err(invalid(
                "unsafe_target",
                "original native Unix socket required",
            ));
        }
        let task = runtime.spawn(connection);
        let mut client = Self {
            runtime,
            inner,
            close,
            exceeded,
            task,
            limits,
            identity: String::new(),
        };
        let row = client.query_one(
            "SELECT oid::text FROM pg_database WHERE datname=current_database()",
            &[],
        )?;
        let oid: String = row.get(0);
        let native = format!(
            "{}:{}:{}:{}:{}",
            metadata.dev(),
            metadata.ino(),
            config.get_user().unwrap_or(""),
            config.get_dbname().unwrap_or(""),
            oid
        );
        client.identity = regen_core::sha256(native.as_bytes());
        Ok(client)
    }
    pub fn cancel_token(&self) -> CloseHandle {
        self.close.clone()
    }
    pub fn limit_exceeded(&self) -> bool {
        self.exceeded.load(Ordering::Acquire)
    }
    pub(crate) fn identity(&self) -> &str {
        &self.identity
    }
    pub fn query_one<T: ToStatement + ?Sized>(
        &mut self,
        q: &T,
        p: &[&(dyn types::ToSql + Sync)],
    ) -> Result<Row> {
        drive(
            &self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.query_one(q, p),
        )
    }
    pub fn build_transaction(&mut self) -> Builder<'_> {
        Builder {
            client: self,
            isolation: IsolationLevel::ReadCommitted,
            readonly: false,
        }
    }
}
pub struct Builder<'a> {
    client: &'a mut Client,
    isolation: IsolationLevel,
    readonly: bool,
}
impl std::fmt::Debug for Builder<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Builder")
            .field("isolation", &self.isolation)
            .field("readonly", &self.readonly)
            .finish_non_exhaustive()
    }
}
impl<'a> Builder<'a> {
    pub fn isolation_level(mut self, v: IsolationLevel) -> Self {
        self.isolation = v;
        self
    }
    pub fn read_only(mut self, v: bool) -> Self {
        self.readonly = v;
        self
    }
    pub fn start(self) -> Result<Transaction<'a>> {
        let Self {
            client,
            isolation,
            readonly,
        } = self;
        let tx = drive(
            &client.runtime,
            &client.close,
            &client.exceeded,
            client.limits,
            client
                .inner
                .build_transaction()
                .isolation_level(isolation)
                .read_only(readonly)
                .start(),
        )?;
        Ok(Transaction {
            runtime: &client.runtime,
            inner: tx,
            close: client.close.clone(),
            exceeded: client.exceeded.clone(),
            limits: client.limits,
        })
    }
}
pub struct Transaction<'a> {
    runtime: &'a tokio::runtime::Runtime,
    inner: tokio_postgres::Transaction<'a>,
    close: CloseHandle,
    exceeded: Arc<AtomicBool>,
    limits: Limits,
}
impl std::fmt::Debug for Transaction<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transaction").finish_non_exhaustive()
    }
}
impl Transaction<'_> {
    pub fn query<T: ToStatement + ?Sized>(
        &mut self,
        q: &T,
        p: &[&(dyn types::ToSql + Sync)],
    ) -> Result<Vec<Row>> {
        drive(
            self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.query(q, p),
        )
    }
    pub fn query_one<T: ToStatement + ?Sized>(
        &mut self,
        q: &T,
        p: &[&(dyn types::ToSql + Sync)],
    ) -> Result<Row> {
        drive(
            self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.query_one(q, p),
        )
    }
    pub fn query_opt<T: ToStatement + ?Sized>(
        &mut self,
        q: &T,
        p: &[&(dyn types::ToSql + Sync)],
    ) -> Result<Option<Row>> {
        drive(
            self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.query_opt(q, p),
        )
    }
    pub fn batch_execute(&mut self, q: &str) -> Result<()> {
        drive(
            self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.batch_execute(q),
        )
    }
    pub fn prepare(&mut self, q: &str) -> Result<Statement> {
        drive(
            self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.prepare(q),
        )
    }
    pub fn execute<T: ToStatement + ?Sized>(
        &mut self,
        q: &T,
        p: &[&(dyn types::ToSql + Sync)],
    ) -> Result<u64> {
        drive(
            self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.execute(q, p),
        )
    }
    pub fn commit(self) -> Result<()> {
        drive(
            self.runtime,
            &self.close,
            &self.exceeded,
            self.limits,
            self.inner.commit(),
        )
    }
}
fn drive<T>(
    runtime: &tokio::runtime::Runtime,
    close: &CloseHandle,
    exceeded: &AtomicBool,
    limits: Limits,
    future: impl Future<Output = std::result::Result<T, Error>>,
) -> Result<T> {
    let result = runtime.block_on(async {
        tokio::time::timeout(
            std::time::Duration::from_millis(limits.statement_ms),
            future,
        )
        .await
    });
    match result {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(_)) if exceeded.load(Ordering::Acquire) => Err(limit()),
        Ok(Err(error)) => Err(db_error(error)),
        Err(_) => {
            let _ = close.socket.shutdown(Shutdown::Both);
            Err(regen_core::Error::new(
                regen_core::contracts::Disposition::Timeout,
                "timeout",
                "owned PostgreSQL statement transport deadline",
            ))
        }
    }
}
