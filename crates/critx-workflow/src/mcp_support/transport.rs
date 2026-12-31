//! Check raw, bounded frames before rmcp decodes JSON-RPC parameters.

use rmcp::{RoleServer, transport::async_rw::AsyncRwTransport};
use std::{
    io,
    pin::Pin,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncBufRead, AsyncRead, AsyncWrite, BufReader, ReadBuf, Stdin, Stdout},
    sync::watch,
};

// rmcp reports read failures as closure and can finish a response task after
// a send failure. Keep the underlying I/O outcome separate from protocol EOF.
pub(super) struct Checked<T>(T, watch::Sender<bool>);

impl<T> Checked<T> {
    fn observe<U>(&self, result: Poll<io::Result<U>>) -> Poll<io::Result<U>> {
        if matches!(result, Poll::Ready(Err(_))) {
            self.1.send_replace(true);
        }
        result
    }
}

/// Keep partial input across polls. Forward only complete unique-key frames.
/// An invalid envelope without an ID asks rmcp to emit its standard -32600
/// response without choosing any of the ambiguous members, including IDs.
pub(super) struct Frames {
    input: BufReader<Checked<Stdin>>,
    line: Vec<u8>,
    ready: usize,
    oversized: bool,
}

impl AsyncRead for Frames {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        while this.ready == 0 {
            let input = std::task::ready!(Pin::new(&mut this.input).poll_fill_buf(cx))?;
            if input.is_empty() {
                return Poll::Ready(Ok(()));
            }
            let part = input
                .split_inclusive(|b| *b == b'\n')
                .next()
                .unwrap_or_default();
            let complete = part.ends_with(b"\n");
            let n = part.len();
            this.oversized |= this.line.len().saturating_add(n) > MAX_MESSAGE_BYTES;
            if !this.oversized {
                this.line.extend_from_slice(part);
            }
            Pin::new(&mut this.input).consume(n);
            if complete {
                if this.oversized
                    || (!this.line.trim_ascii().is_empty()
                        && critx_wire::parse_bounded_json(
                            &this.line,
                            critx_wire::JsonLimits {
                                max_bytes: MAX_MESSAGE_BYTES,
                                max_string_bytes: MAX_MESSAGE_BYTES,
                                ..Default::default()
                            },
                        )
                        .is_err())
                {
                    this.line.clear();
                    this.line.extend_from_slice(b"{}\n");
                }
                this.oversized = false;
                this.ready = this.line.len();
            }
        }
        let start = this.line.len().saturating_sub(this.ready);
        let chunk = this.line.get(start..).unwrap_or_default();
        let n = chunk.len().min(buf.remaining());
        buf.put_slice(chunk.get(..n).unwrap_or_default());
        this.ready = this.ready.saturating_sub(n);
        if this.ready == 0 {
            this.line.clear();
        }
        Poll::Ready(Ok(()))
    }
}

impl AsyncRead for Checked<Stdin> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.0).poll_read(cx, buf);
        self.observe(result)
    }
}

impl AsyncWrite for Checked<Stdout> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let result = Pin::new(&mut self.0).poll_write(cx, buf);
        self.observe(result)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.0).poll_flush(cx);
        self.observe(result)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let result = Pin::new(&mut self.0).poll_shutdown(cx);
        self.observe(result)
    }
}

/// Allow the full JSON-RPC frame, including escaping, through the unique-key
/// check. The operation reports its tighter limits against the request ID.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Newline-delimited JSON-RPC over standard input/output, without a network
/// listener. Diagnostics must use stderr so stdout stays exclusively MCP.
type Stdio = AsyncRwTransport<RoleServer, Frames, Checked<Stdout>>;
pub(super) fn stdio() -> (Stdio, watch::Receiver<bool>) {
    let (failed, status) = watch::channel(false);
    let transport = AsyncRwTransport::new_server(
        Frames {
            input: BufReader::new(Checked(tokio::io::stdin(), failed.clone())),
            line: Vec::new(),
            ready: 0,
            oversized: false,
        },
        Checked(tokio::io::stdout(), failed),
    )
    .with_max_line_length(MAX_MESSAGE_BYTES);
    (transport, status)
}
