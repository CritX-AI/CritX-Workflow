//! Read-only loopback previews for generated reviews and documentation. Implements: DD-11.

use std::{
    fs::File,
    io::{self, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crate::{RepositoryRoot, ToolingError};

/// A single-user static preview. No directory listing, writes or remote binding.
#[derive(Debug)]
pub struct PreviewServer {
    root: RepositoryRoot,
    listener: TcpListener,
    entry: PathBuf,
    url: String,
}

impl PreviewServer {
    /// Bind an IPv4 loopback port after checking the selected entry file.
    /// Port zero asks the operating system for an available port.
    pub fn bind(root: RepositoryRoot, entry: &Path, port: u16) -> Result<Self, ToolingError> {
        root.require_file(entry)?;
        let entry_text = entry.to_str().ok_or(ToolingError::InvalidRelativePath {
            path: entry.display().to_string(),
            reason: "preview entry must be UTF-8",
        })?;
        if entry_text.split('/').any(|part| part.starts_with('.')) {
            return Err(ToolingError::InvalidRelativePath {
                path: entry_text.to_owned(),
                reason: "hidden files are outside the preview selection",
            });
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).map_err(server_error)?;
        let address = listener.local_addr().map_err(server_error)?;
        let mut url = format!("http://{address}/");
        for byte in entry_text.bytes() {
            if byte.is_ascii_alphanumeric() || b"/-._~".contains(&byte) {
                url.push(char::from(byte));
            } else {
                use std::fmt::Write as _;
                // Writing into a String cannot fail.
                let _ = write!(url, "%{byte:02X}");
            }
        }
        Ok(Self {
            root,
            listener,
            entry: entry.to_owned(),
            url,
        })
    }

    /// The exact clickable entry URL, including the actual bound port.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Serve until the process is stopped or its listener fails.
    pub fn serve(self) -> Result<(), ToolingError> {
        for connection in self.listener.incoming() {
            let mut stream = match connection {
                Ok(stream) => stream,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(server_error(error)),
            };
            // Socket setup, disconnects and response failures belong to this client,
            // including Windows WSAECONNABORTED. Only listener failures stop serving.
            if stream
                .set_write_timeout(Some(Duration::from_secs(10)))
                .is_ok()
            {
                let _ = self.respond(&mut stream);
            }
        }
        Ok(())
    }

    fn respond(&self, stream: &mut TcpStream) -> io::Result<()> {
        let mut buffer = [0_u8; 8192];
        let mut used = 0;
        let deadline = Instant::now() + Duration::from_secs(2);
        let header_end = loop {
            if used == buffer.len() {
                return message(
                    stream,
                    "431 Request Header Fields Too Large",
                    "Request headers are too large.",
                    false,
                );
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "request header deadline elapsed",
                ));
            }
            stream.set_read_timeout(Some(remaining))?;
            let read = stream.read(&mut buffer[used..])?;
            if read == 0 {
                return Ok(());
            }
            used += read;
            if let Some(end) = buffer[..used]
                .windows(4)
                .position(|bytes| bytes == b"\r\n\r\n")
            {
                break end;
            }
        };
        let Ok(headers) = std::str::from_utf8(&buffer[..header_end]) else {
            return message(stream, "400 Bad Request", "Invalid request headers.", false);
        };
        let mut lines = headers.split("\r\n");
        let mut request = lines.next().unwrap_or_default().split_whitespace();
        let (Some(method), Some(target), Some(version), None) = (
            request.next(),
            request.next(),
            request.next(),
            request.next(),
        ) else {
            return message(stream, "400 Bad Request", "Invalid request line.", false);
        };
        let head = method == "HEAD";
        if method != "GET" && !head {
            return message(
                stream,
                "405 Method Not Allowed",
                "Only GET and HEAD are available.",
                false,
            );
        }
        if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
            return message(stream, "400 Bad Request", "Unsupported HTTP version.", head);
        }
        let (mut host, mut origin, mut site) = (None, None, None);
        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                return message(stream, "400 Bad Request", "Invalid request header.", head);
            };
            if name.is_empty()
                || name
                    .bytes()
                    .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
            {
                return message(stream, "400 Bad Request", "Invalid header name.", head);
            }
            let slot = if name.eq_ignore_ascii_case("host") {
                &mut host
            } else if name.eq_ignore_ascii_case("origin") {
                &mut origin
            } else if name.eq_ignore_ascii_case("sec-fetch-site") {
                &mut site
            } else {
                continue;
            };
            if slot.replace(value.trim()).is_some() {
                return message(stream, "400 Bad Request", "Duplicate request header.", head);
            }
        }
        let port = self.listener.local_addr()?.port();
        if host.is_none() && version == "HTTP/1.1"
            || host.is_some_and(|value| !local_host(value, port))
            || origin.is_some_and(|value| {
                !value.strip_prefix("http://").is_some_and(|authority| {
                    host.is_some_and(|h| h.eq_ignore_ascii_case(authority))
                })
            })
            || site.is_some_and(|value| {
                !["same-origin", "same-site", "none"]
                    .iter()
                    .any(|allowed| value.eq_ignore_ascii_case(allowed))
            })
        {
            return message(
                stream,
                "403 Forbidden",
                "Use the displayed loopback URL.",
                head,
            );
        }
        let Some(mut relative) = request_path(target) else {
            return message(stream, "400 Bad Request", "Invalid preview path.", head);
        };
        if relative.as_os_str().is_empty() {
            relative.clone_from(&self.entry);
        }
        let path = match self.root.require_file(&relative) {
            Ok(path) => path,
            Err(error) if error.is_missing_artifact() => {
                return message(stream, "404 Not Found", "Preview file not found.", head);
            }
            Err(ToolingError::NotRegularFile { .. }) => {
                return message(
                    stream,
                    "404 Not Found",
                    "Directory listing is unavailable.",
                    head,
                );
            }
            Err(
                ToolingError::SymlinkRejected { .. }
                | ToolingError::InvalidRelativePath { .. }
                | ToolingError::PathEscapesRepository { .. },
            ) => {
                return message(
                    stream,
                    "403 Forbidden",
                    "Path is outside the preview selection.",
                    head,
                );
            }
            Err(_) => {
                return message(
                    stream,
                    "500 Internal Server Error",
                    "Preview file could not be read.",
                    head,
                );
            }
        };
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(_) => {
                return message(
                    stream,
                    "500 Internal Server Error",
                    "Preview file could not be opened.",
                    head,
                );
            }
        };
        let length = file.metadata()?.len();
        response_header(stream, "200 OK", content_type(&path), length)?;
        if !head {
            io::copy(&mut file, stream)?;
        }
        Ok(())
    }
}

fn server_error(error: io::Error) -> ToolingError {
    ToolingError::ExternalCommand {
        command: "serve",
        reason: error.to_string(),
    }
}

fn local_host(host: &str, port: u16) -> bool {
    host.rsplit_once(':').is_some_and(|(name, supplied_port)| {
        (matches!(name, "127.0.0.1" | "[::1]") || name.eq_ignore_ascii_case("localhost"))
            && supplied_port == port.to_string()
    })
}

fn request_path(target: &str) -> Option<PathBuf> {
    let path = target
        .split_once('?')
        .map_or(target, |(path, _)| path)
        .strip_prefix('/')?;
    let mut decoded = Vec::with_capacity(path.len());
    let mut bytes = path.bytes();
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            u8::try_from(high * 16 + low).ok()?
        } else {
            byte
        });
    }
    let mut path = String::from_utf8(decoded).ok()?;
    if path.is_empty() {
        return Some(PathBuf::new());
    }
    let components = path.strip_suffix('/').unwrap_or(&path);
    if path.contains(['\\', '\0', ':', '#', '\r', '\n'])
        || components
            .split('/')
            .any(|part| part.starts_with('.') || part.is_empty())
    {
        return None;
    }
    if path.ends_with('/') {
        path.push_str("index.html");
    }
    let relative = PathBuf::from(path);
    crate::validate_relative_path(&relative).ok()?;
    Some(relative)
}

fn content_type(path: &Path) -> &'static str {
    let extension = path
        .extension()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    for (extensions, media_type) in [
        (&["html", "htm"][..], "text/html; charset=utf-8"),
        (&["css"][..], "text/css; charset=utf-8"),
        (&["js", "mjs"][..], "text/javascript; charset=utf-8"),
        (&["json", "map"][..], "application/json"),
        (&["svg"][..], "image/svg+xml"),
        (&["png"][..], "image/png"),
        (&["jpg", "jpeg"][..], "image/jpeg"),
        (&["gif"][..], "image/gif"),
        (&["ico"][..], "image/x-icon"),
        (&["woff"][..], "font/woff"),
        (&["woff2"][..], "font/woff2"),
        (&["wasm"][..], "application/wasm"),
        (&["pdf"][..], "application/pdf"),
        (&["txt", "md"][..], "text/plain; charset=utf-8"),
    ] {
        if extensions
            .iter()
            .any(|candidate| extension.eq_ignore_ascii_case(candidate))
        {
            return media_type;
        }
    }
    "application/octet-stream"
}

fn response_header(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    length: u64,
) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {length}\r\nConnection: close\r\nCache-Control: no-store\r\nCross-Origin-Resource-Policy: same-origin\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: SAMEORIGIN\r\nReferrer-Policy: no-referrer\r\nAllow: GET, HEAD\r\n\r\n"
    )
}

fn message(stream: &mut TcpStream, status: &str, body: &str, head: bool) -> io::Result<()> {
    response_header(
        stream,
        status,
        "text/plain; charset=utf-8",
        body.len() as u64,
    )?;
    if !head {
        stream.write_all(body.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs,
        sync::atomic::{AtomicU64, Ordering},
        thread,
    };

    static NEXT_CASE: AtomicU64 = AtomicU64::new(0);

    struct Case(PathBuf);
    impl Drop for Case {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn server() -> Result<(Case, PreviewServer), Box<dyn std::error::Error>> {
        let path = std::env::temp_dir().canonicalize()?.join(format!(
            "critx-preview-test-{}-{}",
            std::process::id(),
            NEXT_CASE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path)?;
        fs::write(path.join("index.html"), "<h1>Current review</h1>")?;
        let root = RepositoryRoot::open_absolute(&path)?;
        Ok((
            Case(path),
            PreviewServer::bind(root, Path::new("index.html"), 0)?,
        ))
    }

    fn exchange(
        server: PreviewServer,
        method: &str,
        path: &str,
        host: Option<&str>,
    ) -> io::Result<String> {
        let address = server.listener.local_addr()?;
        let host = host.map_or_else(|| address.to_string(), str::to_owned);
        let handler = thread::spawn(move || {
            let (mut stream, _) = server.listener.accept()?;
            server.respond(&mut stream)
        });
        let mut client = TcpStream::connect(address)?;
        write!(client, "{method} {path} HTTP/1.1\r\nHost: {host}\r\n\r\n")?;
        let mut response = String::new();
        client.read_to_string(&mut response)?;
        handler
            .join()
            .map_err(|_| io::Error::other("preview request thread panicked"))??;
        Ok(response)
    }

    #[test]
    fn streams_selected_file_and_reports_actual_loopback_url()
    -> Result<(), Box<dyn std::error::Error>> {
        let (_case, server) = server()?;
        assert_eq!(
            server.url(),
            format!("http://{}/index.html", server.listener.local_addr()?)
        );
        let response = exchange(server, "GET", "/", None)?;
        assert!(response.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(response.ends_with("\r\n\r\n<h1>Current review</h1>"));
        Ok(())
    }

    #[test]
    fn head_preserves_content_length_without_a_body() -> Result<(), Box<dyn std::error::Error>> {
        let (_case, server) = server()?;
        let response = exchange(server, "HEAD", "/index.html", None)?;
        assert!(response.contains("Content-Length: 23\r\n"));
        assert_eq!(
            response.split_once("\r\n\r\n").map(|(_, body)| body),
            Some("")
        );
        Ok(())
    }

    #[test]
    fn checks_browser_provenance_before_serving_files() -> Result<(), Box<dyn std::error::Error>> {
        for (fields, status) in [
            ("Origin: https://evil.example", "403 Forbidden"),
            ("Origin: http://localhost:0", "403 Forbidden"),
            ("Sec-Fetch-Site: CrOsS-Site", "403 Forbidden"),
            ("Origin: null\r\noRigin: null", "400 Bad Request"),
            (
                "Sec-Fetch-Site: none\r\nSEC-FETCH-SITE: none",
                "400 Bad Request",
            ),
            (
                "Origin: http://127.0.0.1:PORT\r\nSec-Fetch-Site: same-origin",
                "200 OK",
            ),
            ("Origin: http://localhost:PORT", "403 Forbidden"),
            ("Origin: http://[::1]:PORT", "403 Forbidden"),
        ] {
            let (_case, server) = server()?;
            let address = server.listener.local_addr()?;
            let host = format!(
                "{address}\r\n{}",
                fields.replace("PORT", &address.port().to_string())
            );
            let response = exchange(server, "GET", "/", Some(&host))?;
            assert!(
                response.starts_with(&format!("HTTP/1.1 {status}\r\n")),
                "{fields}"
            );
            assert!(response.contains("Cross-Origin-Resource-Policy: same-origin\r\n"));
            assert!(response.contains("X-Content-Type-Options: nosniff\r\n"));
        }
        for name in ["localhost", "[::1]"] {
            let (_case, server) = server()?;
            let port = server.listener.local_addr()?.port();
            let host = format!("{name}:{port}\r\nOrigin: http://{name}:{port}");
            assert!(exchange(server, "GET", "/", Some(&host))?.starts_with("HTTP/1.1 200 OK"));
        }
        Ok(())
    }

    #[test]
    fn rejects_writes_and_foreign_hostnames() -> Result<(), Box<dyn std::error::Error>> {
        let (_case, server) = server()?;
        assert!(exchange(server, "POST", "/index.html", None)?.starts_with("HTTP/1.1 405"));
        let (_case, server) = self::server()?;
        assert!(
            exchange(server, "GET", "/index.html", Some("attacker.invalid:80"))?
                .starts_with("HTTP/1.1 403")
        );
        Ok(())
    }

    #[test]
    fn decodes_asset_names_but_rejects_escaping_and_hidden_paths() {
        assert_eq!(
            request_path("/docs/a%20b.html?view=current"),
            Some(PathBuf::from("docs/a b.html"))
        );
        assert_eq!(
            request_path("/docs/"),
            Some(PathBuf::from("docs/index.html"))
        );
        for target in [
            "/../secret",
            "/%2e%2e/secret",
            "/.git/config",
            "/a%5cb",
            "/a%00b",
            "/%ff",
            "//absolute",
            "/C%3a/file",
        ] {
            assert_eq!(request_path(target), None, "{target}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn forbidden_windows_filename_characters_are_client_errors()
    -> Result<(), Box<dyn std::error::Error>> {
        for target in [
            "/bad%3Cname.txt",
            "/bad%3Ename.txt",
            "/bad%22name.txt",
            "/bad%7Cname.txt",
            "/bad%2Aname.txt",
            "/bad%3Fname.txt",
        ] {
            let (_case, server) = server()?;
            assert!(
                exchange(server, "GET", target, None)?.starts_with("HTTP/1.1 400"),
                "{target}"
            );
        }
        Ok(())
    }

    #[test]
    fn uppercase_html_is_served_as_html() -> Result<(), Box<dyn std::error::Error>> {
        let (case, server) = server()?;
        fs::write(case.0.join("PAGE.HTML"), "<h1>Uppercase</h1>")?;
        let response = exchange(server, "GET", "/PAGE.HTML", None)?;
        assert!(response.contains("Content-Type: text/html; charset=utf-8\r\n"));
        assert!(response.ends_with("<h1>Uppercase</h1>"));
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinked_files() -> Result<(), Box<dyn std::error::Error>> {
        let (case, server) = server()?;
        std::os::unix::fs::symlink("index.html", case.0.join("alias.html"))?;
        assert!(exchange(server, "GET", "/alias.html", None)?.starts_with("HTTP/1.1 403"));
        Ok(())
    }
}
