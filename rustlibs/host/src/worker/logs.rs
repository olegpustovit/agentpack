use super::*;

const LIMIT: usize = 256 << 10;
#[derive(Default)]
struct Tail {
    bytes: String,
    offset: usize,
    ended: bool,
    readers: usize,
}
#[derive(Default)]
pub(super) struct Logs {
    tail: Mutex<Tail>,
    changed: Condvar,
}
impl Tail {
    fn snapshot(&self, limit: usize) -> Value {
        let cut = self
            .bytes
            .ceil_char_boundary(self.bytes.len().saturating_sub(limit));
        json!({"text":&self.bytes[cut..],"truncated":self.offset+cut>0})
    }
}
impl Logs {
    pub fn append(&self, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut tail = self.tail.lock().unwrap();
        tail.bytes.push_str(text);
        let cut = tail
            .bytes
            .ceil_char_boundary(tail.bytes.len().saturating_sub(LIMIT));
        tail.bytes.drain(..cut);
        tail.offset += cut;
        self.changed.notify_all();
    }
    pub fn save(&self, dir: &Path) -> Result<()> {
        let body = self.tail.lock().unwrap().snapshot(LIMIT);
        publish_private(&dir.join("tail.json"), body.to_string().as_bytes())?;
        Ok(())
    }
    pub fn finish(&self) {
        let mut t = self.tail.lock().unwrap();
        t.ended = true;
        self.changed.notify_all();
        drop(
            self.changed
                .wait_timeout_while(t, Duration::from_secs(1), |t| t.readers != 0)
                .unwrap(),
        );
    }
    pub fn serve(self: &Arc<Self>, req: Request) {
        if query(req.url(), "follow").as_deref() != Some("1") {
            let limit = query(req.url(), "max_bytes")
                .and_then(|v| v.parse().ok())
                .filter(|v| *v > 0)
                .unwrap_or(CHUNK);
            let body = self.tail.lock().unwrap().snapshot(limit);
            reply(req, body);
            return;
        }
        self.tail.lock().unwrap().readers += 1;
        let logs = self.clone();
        thread::spawn(move || {
            let _ = logs.stream(req);
            logs.tail.lock().unwrap().readers -= 1;
            logs.changed.notify_all();
        });
    }
    fn stream(&self, req: Request) -> io::Result<()> {
        let mut writer = req.into_writer();
        writer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n")?;
        writer.flush()?;
        let mut cursor = None;
        loop {
            let tail = self.tail.lock().unwrap();
            let end = tail.offset + tail.bytes.len();
            if cursor == Some(end) && !tail.ended {
                drop(self.changed.wait(tail).unwrap());
                continue;
            }
            let start = tail.bytes.ceil_char_boundary(
                cursor
                    .unwrap_or_else(|| end.saturating_sub(CHUNK))
                    .saturating_sub(tail.offset),
            );
            let data = tail.bytes[start..].to_string();
            let ended = tail.ended;
            drop(tail);
            if !data.is_empty() {
                writeln!(writer, "event: line")?;
                for line in data.split('\n') {
                    writeln!(writer, "data: {line}")?;
                }
                writeln!(writer)?;
                writer.flush()?;
            }
            if ended {
                return Ok(());
            }
            cursor = Some(end);
        }
    }
}
#[derive(Default)]
struct Printed(String);
impl vte::Perform for Printed {
    fn print(&mut self, c: char) {
        if !c.is_control() {
            self.0.push(c);
        }
    }
    fn execute(&mut self, c: u8) {
        if c == b'\n' {
            self.0.push('\n');
        }
    }
}
#[derive(Default)]
pub(super) struct Filter {
    parser: vte::Parser,
    printed: Printed,
    secrets: Vec<String>,
}
impl Filter {
    pub fn add(&mut self, value: &str) {
        let mut p = Printed::default();
        vte::Parser::new().advance(&mut p, value.as_bytes());
        if !p.0.is_empty() {
            self.secrets.push(p.0);
        }
    }
    pub fn push(&mut self, data: &[u8]) -> String {
        self.parser.advance(&mut self.printed, data);
        let mut text = self.printed.0.as_str();
        if self.secrets.is_empty() {
            return std::mem::take(&mut self.printed.0);
        }
        let mut clean = String::new();
        while !text.is_empty() {
            // A secret may straddle both PTY reads and terminal formatting sequences.
            if !data.is_empty()
                && self
                    .secrets
                    .iter()
                    .any(|s| s.len() > text.len() && s.starts_with(text))
            {
                break;
            }
            if let Some(size) = self
                .secrets
                .iter()
                .filter(|s| text.starts_with(s.as_str()))
                .map(String::len)
                .max()
            {
                clean.push_str("[redacted]");
                text = &text[size..];
            } else {
                let ch = text.chars().next().unwrap();
                clean.push(ch);
                text = &text[ch.len_utf8()..];
            }
        }
        self.printed.0.drain(..self.printed.0.len() - text.len());
        clean
    }
}
#[test]
fn split_secret() {
    let mut f = Filter::default();
    f.add("private");
    assert_eq!(f.push(b"out: pri\x1b[3"), "out: ");
    assert_eq!(f.push(b"1mvate\r\n"), "[redacted]\n");
}
