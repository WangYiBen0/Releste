//! Remote command channel: drive a running process from a plain terminal.
//!
//! The point is to make a **headless** run operable from a shell with the same
//! fish-grade line editor the in-game console has, without shipping a client binary.
//! The server owns the editor: the client forwards raw TTY bytes and the server
//! answers with ANSI redraws, so `nc`, `socat`, `telnet` or a fish pipeline all give
//! the full experience.
//!
//! ```text
//! releste --headless --commands unix:/run/releste.sock
//! nc -U /run/releste.sock         # arrows, Tab, Ctrl+R, Ctrl+W all work
//! releste --headless --commands tcp:7778
//! nc 127.0.0.1 7778
//! ```
//!
//! # Protocol
//!
//! Deliberately dumb, so any client works: the server sends UTF-8 with ANSI escapes,
//! the client sends raw keystrokes. A line runs when the client sends CR or LF. No
//! length prefix, no framing, no handshake.
//!
//! # Threads
//!
//! Accepting must not stall the simulation, and a slow client must not block the tick
//! loop. Each connection gets a reader thread (which pushes decoded events into the
//! queue the simulation drains) and a writer thread (which consumes redraw strings),
//! so a stalled terminal only ever blocks its own writer.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::console::Console;

/// One decoded keystroke, ready to be applied to a [`Console`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// Printable text to insert at the cursor.
    Text(String),
    /// Enter: run the line.
    Submit,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Arrow keys.
    Left,
    Right,
    Up,
    Down,
    /// Home / End.
    Home,
    End,
    /// Tab.
    Complete,
    /// Ctrl+R (reverse search).
    Search,
    /// Ctrl+W / Ctrl+U / Ctrl+K / Ctrl+A / Ctrl+E / Ctrl+C / Ctrl+L.
    KillWord,
    KillStart,
    KillEnd,
    LineStart,
    LineEnd,
    Interrupt,
    Clear,
    /// Connection closed.
    Eof,
}

/// Decode a byte stream into [`Event`]s.
///
/// Escape sequences are the only stateful part: ESC [ A is one key even when it arrives
/// split across reads, so the decoder keeps a small pending buffer.
#[derive(Debug, Default, Clone)]
pub struct Decoder {
    pending: Vec<u8>,
}

impl Decoder {
    /// Feed raw bytes, returning every event they completed.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Event> {
        self.pending.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(event) = self.next_event() {
            out.push(event);
        }
        out
    }

    /// Consume one event from the buffer, if it is complete.
    fn next_event(&mut self) -> Option<Event> {
        let first = *self.pending.first()?;
        if first == 0x1b {
            return self.next_escape();
        }
        let control = match first {
            b'\r' | b'\n' => Some(Event::Submit),
            b'\t' => Some(Event::Complete),
            0x7f | 0x08 => Some(Event::Backspace),
            0x10 => Some(Event::Up),   // Ctrl+P, readline's previous-history
            0x0e => Some(Event::Down), // Ctrl+N, readline's next-history
            0x12 => Some(Event::Search),
            0x17 => Some(Event::KillWord),
            0x15 => Some(Event::KillStart),
            0x0b => Some(Event::KillEnd),
            0x01 => Some(Event::LineStart),
            0x05 => Some(Event::LineEnd),
            0x03 => Some(Event::Interrupt),
            0x0c => Some(Event::Clear),
            _ => None,
        };
        if let Some(event) = control {
            self.pending.remove(0);
            return Some(event);
        }
        if first < 0x20 {
            self.pending.remove(0);
            return self.next_event();
        }
        let mut end = 0;
        while end < self.pending.len() && self.pending[end] >= 0x20 {
            end += 1;
        }
        while end > 0 && std::str::from_utf8(&self.pending[..end]).is_err() {
            end -= 1;
        }
        if end == 0 {
            // An invalid leading byte. Drop **one** byte and resynchronise: clearing the
            // whole buffer would silently swallow whatever legitimately followed it (a
            // terminal can send a stray byte, and losing the next 16 bytes of typing is
            // both invisible and maddening). Only give up if the buffer is somehow still
            // undecodable after that, which means it is not a text stream at all.
            self.pending.remove(0);
            return self.next_event();
        }
        let text = String::from_utf8_lossy(&self.pending[..end]).into_owned();
        self.pending.drain(..end);
        Some(Event::Text(text))
    }

    /// Decode a CSI key sequence (ESC [ ...).
    fn next_escape(&mut self) -> Option<Event> {
        if self.pending.len() < 2 {
            return None;
        }
        if self.pending[1] != b'[' {
            self.pending.remove(0);
            return Some(Event::Interrupt);
        }
        // A CSI sequence is short: parameters, a few intermediate bytes, one final byte.
        // Cap the scan so a malformed stream (ESC [ followed by megabytes of digits,
        // which is exactly what a corrupted terminal can emit) cannot leave the decoder
        // permanently hungry: without the cap the connection would never produce another
        // event and the pending buffer would grow without bound.
        const MAX_CSI: usize = 16;
        let mut end = 2;
        while end < self.pending.len()
            && end < 2 + MAX_CSI
            && !(0x40..=0x7e).contains(&self.pending[end])
        {
            end += 1;
        }
        if end >= 2 + MAX_CSI {
            // Malformed: treat as cancel and drop the ESC so the rest can be decoded.
            self.pending.remove(0);
            return Some(Event::Interrupt);
        }
        if end >= self.pending.len() {
            return None;
        }
        let params = &self.pending[2..end];
        let final_byte = self.pending[end];
        let event = match (final_byte, params) {
            (b'A', _) => Event::Up,
            (b'B', _) => Event::Down,
            (b'C', _) => Event::Right,
            (b'D', _) => Event::Left,
            (b'H', _) => Event::Home,
            (b'F', _) => Event::End,
            (b'~', b"3") => Event::Delete,
            (b'~', b"1") | (b'~', b"7") => Event::Home,
            (b'~', b"4") | (b'~', b"8") => Event::End,
            _ => Event::Interrupt,
        };
        self.pending.drain(..=end);
        Some(event)
    }
}

/// Apply one event to a console, returning whether the caller should submit the line.
pub fn apply(console: &mut Console, event: &Event) -> bool {
    match event {
        Event::Text(text) => console.insert(text),
        Event::Submit => return true,
        Event::Backspace => console.backspace(),
        Event::Delete => console.delete(),
        Event::Left => console.left(),
        Event::Right => console.right(),
        Event::Up => console.previous(),
        Event::Down => console.next(),
        Event::Home => console.home(),
        Event::End => console.end(),
        Event::Complete => {
            console.complete();
        }
        Event::Search => console.start_search(),
        Event::KillWord => console.delete_word_back(),
        Event::KillStart => console.kill_to_start(),
        Event::KillEnd => console.kill_to_end(),
        Event::LineStart => console.home(),
        Event::LineEnd => console.end(),
        Event::Clear => console.clear(),
        Event::Interrupt | Event::Eof => {}
    }
    false
}

/// ANSI redraw of the console line.
///
/// CR + ESC[K clears the line, then the prompt and buffer are written with the cursor
/// walked back to the edit position.
pub fn redraw(console: &Console) -> String {
    let mut out = String::new();
    out.push_str("\r\x1b[K");
    if let Some(query) = console.search_query() {
        out.push_str(&format!("(reverse-search:{query}) "));
    } else {
        out.push_str("> ");
    }
    out.push_str(console.input());
    let width = console.cursor();
    let total = console.input().chars().count();
    if console.search_query().is_none() && total > width {
        out.push_str(&format!("\x1b[{}D", total - width));
    }
    out
}

/// A connected client: the queue its writer thread drains.
pub struct Client {
    /// Where redraws are pushed.
    pub out: flume::Sender<String>,
}

/// A running command server.
pub struct CommandServer {
    /// Where clients connect, formatted for display.
    pub address: String,
    /// Pending client events, drained by the simulation loop.
    pub events: flume::Receiver<Event>,
    /// Live clients, for echoing a redraw.
    clients: Arc<Mutex<Vec<Client>>>,
    stop: Arc<AtomicBool>,
}

impl CommandServer {
    /// Drain everything queued so far (never blocks).
    pub fn try_events(&self) -> Vec<Event> {
        self.events.try_iter().collect()
    }

    /// Push one redraw to every connected client, dropping dead ones.
    pub fn broadcast(&self, text: &str) {
        let mut clients = self.clients.lock().expect("clients");
        clients.retain(|client| client.out.send(text.to_string()).is_ok());
    }

    /// Ask every listener thread to stop.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Bind and serve. `spec` is `unix:<path>` or `tcp:<port>` (port 0 picks a free one).
pub fn serve(spec: &str) -> std::io::Result<CommandServer> {
    let (sender, events) = flume::unbounded();
    let clients: Arc<Mutex<Vec<Client>>> = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    #[cfg(unix)]
    {
        if let Some(path) = spec.strip_prefix("unix:") {
            use std::os::unix::net::UnixListener;
            let path = path.to_string();
            let _ = std::fs::remove_file(&path);
            let listener = UnixListener::bind(&path)?;
            let address = format!("unix:{path}");
            let stop_thread = Arc::clone(&stop);
            let clients_thread = Arc::clone(&clients);
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop_thread.load(Ordering::Relaxed) {
                        return;
                    }
                    let Ok(stream) = stream else { continue };
                    let sender = sender.clone();
                    let clients = Arc::clone(&clients_thread);
                    std::thread::spawn(move || serve_connection(stream, sender, clients));
                }
            });
            return Ok(CommandServer {
                address,
                events,
                clients,
                stop,
            });
        }
    }
    let port: u16 = spec
        .strip_prefix("tcp:")
        .unwrap_or(spec)
        .parse()
        .map_err(|_| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "expected unix:<path> or tcp:<port>",
            )
        })?;
    let listener = std::net::TcpListener::bind(("127.0.0.1", port))?;
    let bound = listener.local_addr()?.port();
    let address = format!("tcp:127.0.0.1:{bound}");
    let stop_thread = Arc::clone(&stop);
    let clients_thread = Arc::clone(&clients);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            if stop_thread.load(Ordering::Relaxed) {
                return;
            }
            let Ok(stream) = stream else { continue };
            let sender = sender.clone();
            let clients = Arc::clone(&clients_thread);
            std::thread::spawn(move || serve_connection(stream, sender, clients));
        }
    });
    Ok(CommandServer {
        address,
        events,
        clients,
        stop,
    })
}

/// Serve one connection: a reader half and a writer half.
fn serve_connection<S>(stream: S, sender: flume::Sender<Event>, clients: Arc<Mutex<Vec<Client>>>)
where
    S: Read + Write + TryClone,
{
    let Ok(writer) = stream.try_clone_io() else {
        return;
    };
    let (out, redraws) = flume::unbounded::<String>();
    clients.lock().expect("clients").push(Client { out });
    std::thread::spawn(move || {
        let mut writer = writer;
        while let Ok(text) = redraws.recv() {
            if writer.write_all(text.as_bytes()).is_err() || writer.flush().is_err() {
                return;
            }
        }
    });
    let mut stream = stream;
    let mut decoder = Decoder::default();
    let mut buffer = [0u8; 256];
    loop {
        match stream.read(&mut buffer) {
            Ok(0) => {
                let _ = sender.send(Event::Eof);
                return;
            }
            Ok(n) => {
                for event in decoder.feed(&buffer[..n]) {
                    if sender.send(event).is_err() {
                        return;
                    }
                }
            }
            Err(_) => {
                let _ = sender.send(Event::Eof);
                return;
            }
        }
    }
}

/// Clone the I/O halves of a stream.
pub trait TryClone {
    /// The cloned stream (a second handle on the same connection).
    type Clone: Write + Send + 'static;
    /// Clone the handle, or `None` when the platform cannot split it.
    fn try_clone_io(&self) -> std::io::Result<Self::Clone>;
}

impl TryClone for std::net::TcpStream {
    type Clone = std::net::TcpStream;

    fn try_clone_io(&self) -> std::io::Result<Self::Clone> {
        self.try_clone()
    }
}

#[cfg(unix)]
impl TryClone for std::os::unix::net::UnixStream {
    type Clone = std::os::unix::net::UnixStream;

    fn try_clone_io(&self) -> std::io::Result<Self::Clone> {
        self.try_clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(bytes: &[u8]) -> Vec<Event> {
        Decoder::default().feed(bytes)
    }

    #[test]
    fn printable_runs_arrive_as_one_event() {
        assert_eq!(
            decode(b"overlay on"),
            vec![Event::Text("overlay on".into())]
        );
    }

    #[test]
    fn arrows_and_editing_keys_decode() {
        assert_eq!(
            decode(b"\x1b[A\x1b[B\x1b[C\x1b[D"),
            vec![Event::Up, Event::Down, Event::Right, Event::Left]
        );
        assert_eq!(decode(b"\x1b[3~"), vec![Event::Delete]);
        assert_eq!(decode(b"\x1b[H"), vec![Event::Home]);
        assert_eq!(decode(b"\x1b[F"), vec![Event::End]);
    }

    #[test]
    fn split_escape_sequence_waits_for_the_rest() {
        let mut d = Decoder::default();
        assert!(d.feed(b"\x1b").is_empty());
        assert!(d.feed(b"[").is_empty());
        assert_eq!(d.feed(b"A"), vec![Event::Up]);
    }

    #[test]
    fn control_keys_map_to_editing_actions() {
        assert_eq!(decode(b"\x7f"), vec![Event::Backspace]);
        assert_eq!(decode(b"\t"), vec![Event::Complete]);
        assert_eq!(decode(b"\x12"), vec![Event::Search]);
        assert_eq!(decode(b"\x17"), vec![Event::KillWord]);
        assert_eq!(decode(b"\x15"), vec![Event::KillStart]);
        assert_eq!(decode(b"\x0b"), vec![Event::KillEnd]);
        assert_eq!(decode(b"\x01"), vec![Event::LineStart]);
        assert_eq!(decode(b"\x05"), vec![Event::LineEnd]);
        assert_eq!(decode(b"\r"), vec![Event::Submit]);
        assert_eq!(decode(b"\n"), vec![Event::Submit]);
    }

    /// A stray invalid byte must not swallow the text after it.
    ///
    /// The decoder used to clear the whole pending buffer once it grew past four bytes,
    /// so one bad byte could silently eat up to 16 bytes of typing.
    #[test]
    fn an_invalid_byte_only_drops_itself() {
        let mut d = Decoder::default();
        assert!(d.feed(&[0xFF]).is_empty());
        assert_eq!(d.feed(b"hello"), vec![Event::Text("hello".into())]);
    }

    /// A malformed CSI sequence must not wedge the decoder.
    ///
    /// `ESC [` followed by an unbounded run of parameter bytes used to scan forever: the
    /// connection then produced no events at all and the pending buffer grew without limit.
    #[test]
    fn a_malformed_csi_does_not_wedge_the_decoder() {
        let mut d = Decoder::default();
        let mut junk = vec![0x1b, b'['];
        junk.extend(std::iter::repeat(b'1').take(4096));
        let events = d.feed(&junk);
        assert!(
            events.iter().any(|e| *e == Event::Interrupt),
            "a runaway CSI must be reported, got {events:?}"
        );
        // And the stream still works afterwards.
        assert_eq!(d.feed(b"ok"), vec![Event::Text("ok".into())]);
    }

    #[test]
    fn unknown_control_bytes_are_dropped_not_inserted() {
        assert!(decode(b"\x00\x1f").is_empty());
    }

    #[test]
    fn redraw_puts_the_cursor_at_the_edit_position() {
        let mut c = Console::new();
        c.insert("overlay");
        c.home();
        let text = redraw(&c);
        assert!(text.contains("> overlay"));
        assert!(
            text.contains("\x1b[7D"),
            "cursor must walk back 7 chars: {text:?}"
        );
    }

    #[test]
    fn apply_submits_only_on_enter() {
        let mut c = Console::new();
        assert!(!apply(&mut c, &Event::Text("help".into())));
        assert!(apply(&mut c, &Event::Submit));
        assert_eq!(c.input(), "help");
    }
}
