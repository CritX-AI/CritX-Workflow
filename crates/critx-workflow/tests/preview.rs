#![cfg(feature = "cli")]

use std::{
    fs,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{SocketAddr, TcpStream},
    process::{Child, Command, Stdio},
    time::Duration,
};

struct Preview(Child);

impl Drop for Preview {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Verifies: AC-11-1.
#[test]
fn checks_provenance_before_serving_files() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    fs::write(dir.path().join("index.html"), "preview contents")?;
    let mut server = Preview(
        Command::new(env!("CARGO_BIN_EXE_critx-workflow"))
            .env_remove("CRITX_OVERLAY_DIR")
            .current_dir(dir.path())
            .args(["serve", "--port", "0"])
            .stdout(Stdio::piped())
            .spawn()?,
    );
    let mut url = String::new();
    BufReader::new(server.0.stdout.take().ok_or("preview stdout")?).read_line(&mut url)?;
    let address: SocketAddr = url
        .trim()
        .strip_prefix("http://")
        .and_then(|s| s.strip_suffix("/index.html"))
        .ok_or("preview URL")?
        .parse()?;
    assert!(address.ip().is_loopback());
    let origin = format!("Origin: http://{address}");
    for (path, fields, status) in [
        ("/", format!("{origin}\r\nORIGIN: http://{address}"), 400),
        ("/", format!("Host: {address}"), 400),
        (
            "/",
            "Sec-Fetch-Site: none\r\nsec-fetch-site: none".into(),
            400,
        ),
        ("/", "Origin: https://foreign.example".into(), 403),
        (
            "/",
            format!("Origin: http://localhost:{}", address.port()),
            403,
        ),
        ("/", origin.clone(), 200),
        ("/missing", "Sec-Fetch-Site: cross-site".into(), 403),
        ("/", format!("{origin}\r\nSec-Fetch-Site: same-origin"), 200),
    ] {
        let timeout = Duration::from_secs(5);
        let mut socket = TcpStream::connect_timeout(&address, timeout)?;
        socket.set_read_timeout(Some(timeout))?;
        socket.set_write_timeout(Some(timeout))?;
        write!(
            socket,
            "GET {path} HTTP/1.1\r\nHost: {address}\r\n{fields}\r\n\r\n"
        )?;
        let mut response = String::new();
        socket.take(8192).read_to_string(&mut response)?;
        assert!(
            response.starts_with(&format!("HTTP/1.1 {status} ")),
            "{response}"
        );
        assert!(response.contains("Cross-Origin-Resource-Policy: same-origin\r\n"));
        assert!(response.contains("X-Content-Type-Options: nosniff\r\n"));
        assert_eq!(response.contains("preview contents"), status == 200);
    }
    Ok(())
}
