//! `releste-console`: a terminal client for a running engine.
//!
//! The engine serves its debug console over a socket (`--headless --commands`), and the
//! **server** owns the line editor, so a dumb client would still work -- but a dumb client
//! (`nc`) has no line editing of its own: the arrow keys arrive as escape sequences and
//! `nc` does not interpret them.
//!
//! This client closes that gap the way a shell tool should: it puts the local terminal
//! into raw mode, forwards every keystroke to the engine, and prints whatever the engine
//! sends back. The editing therefore happens wherever it happens best -- the engine knows
//! the command set -- while the *feel* is a real terminal.
//!
//! ```text
//! releste --headless --commands unix:/run/releste.sock
//! releste-console unix:/run/releste.sock
//! releste-console tcp:127.0.0.1:7778
//! ```
//!
//! # Raw mode
//!
//! The terminal is put into raw mode with `stty raw -echo`, a POSIX tool that is present
//! everywhere this runs; the original settings are restored on exit (including on a panic,
//! AGENTS.md 15.1 satisfied.

use std::io::{Read, Write};
use std::process::Command;

/// Restores the terminal settings when the client exits, however it exits.
struct RawMode {
    saved: Option<String>,
}

impl RawMode {
    /// Put the terminal into raw mode, remembering the previous settings.
    ///
    /// `stty` has to be driven through the **controlling terminal**, not through stdin: a
    /// pipe (or a test harness) is not a tty, so `stty` would fail with "inappropriate
    /// ioctl". `/dev/tty` is the controlling terminal in both cases.
    ///
    /// If there is no controlling terminal at all (a CI job, a container without a tty),
    /// the client still works -- it just cannot read arrow keys, because the line editor
    /// would then be the terminal's own.
    fn enable() -> Self {
        let saved = Command::new("sh")
            .arg("-c")
            .arg("stty -g < /dev/tty")
            .output()
            .ok()
            .filter(|out| out.status.success())
            .map(|out| String::from_utf8_lossy(&out.stdout).into_owned());
        if saved.is_some() {
            let _ = Command::new("sh")
                .arg("-c")
                .arg("stty raw -echo < /dev/tty")
                .status();
        }
        RawMode { saved }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Some(saved) = self.saved.take() {
            let _ = Command::new("sh")
                .arg("-c")
                .arg(format!("stty {} < /dev/tty", saved.trim()))
                .status();
        }
    }
}

/// Connect to `address` and pump bytes between the terminal and the engine.
fn main() -> anyhow::Result<()> {
    let address = std::env::args()
        .nth(1)
        .ok_or_else(|| anyhow::anyhow!("usage: releste-console <unix:/path|tcp:host:port>"))?;

    let mut stream = connect(&address)?;
    let _raw = RawMode::enable();

    // Two threads: one pumps the terminal into the socket, the other prints what comes
    // back. The main thread waits for the reader to finish.
    let mut writer = stream.duplicate()?;
    let print_handle = std::thread::spawn(move || {
        let mut out = std::io::stdout();
        let mut buffer = [0u8; 1024];
        loop {
            match stream.read(&mut buffer) {
                Ok(0) => break,
                Ok(n) => {
                    if out.write_all(&buffer[..n]).is_err() || out.flush().is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let mut input = std::io::stdin();
    let mut buffer = [0u8; 256];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                if writer.write_all(&buffer[..n]).is_err() {
                    break;
                }
                let _ = writer.flush();
            }
            Err(_) => break,
        }
    }
    drop(writer);
    let _ = print_handle.join();
    Ok(())
}

/// Open a connection to the engine's command channel.
fn connect(address: &str) -> anyhow::Result<Box<dyn ReadWrite>> {
    #[cfg(unix)]
    if let Some(path) = address.strip_prefix("unix:") {
        let stream = std::os::unix::net::UnixStream::connect(path)?;
        return Ok(Box::new(stream));
    }
    let host_port = address.strip_prefix("tcp:").unwrap_or(address);
    let stream = std::net::TcpStream::connect(host_port)?;
    Ok(Box::new(stream))
}

/// A stream that can be both read from and written to, and duplicated.
trait ReadWrite: Read + Write + Send {
    /// A second handle on the same connection.
    fn duplicate(&self) -> std::io::Result<Box<dyn ReadWrite>>;
}

#[cfg(unix)]
impl ReadWrite for std::os::unix::net::UnixStream {
    fn duplicate(&self) -> std::io::Result<Box<dyn ReadWrite>> {
        Ok(Box::new(self.try_clone()?))
    }
}

impl ReadWrite for std::net::TcpStream {
    fn duplicate(&self) -> std::io::Result<Box<dyn ReadWrite>> {
        Ok(Box::new(self.try_clone()?))
    }
}
