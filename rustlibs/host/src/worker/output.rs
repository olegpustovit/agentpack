use super::*;
use std::collections::{BTreeMap, VecDeque};

pub(super) const CHUNK: usize = 32 << 10;
pub(super) const REPLAY: usize = 8 << 20;
const PENDING: u64 = 1 << 20;

#[derive(Default)]
pub(super) struct Output {
    bytes: VecDeque<u8>,
    start: u64,
    next_id: u64,
    viewers: BTreeMap<u64, u64>,
    local: Option<u64>,
    pub rows: u16,
    pub columns: u16,
    pub exit: Option<i32>,
    pub restarting: bool,
    pub attached: bool,
}

impl Output {
    pub fn new(rows: u16, columns: u16) -> Self {
        Self {
            rows,
            columns,
            ..Self::default()
        }
    }
    pub fn responder(&self) -> Option<u64> {
        if self.exit.is_some() {
            return None;
        }
        self.local.or_else(|| self.viewers.keys().next().copied())
    }
    pub fn state(&self) -> Value {
        let mut state = json!({
            "interactive":true,
            "shared_input":true,
            "running":self.exit.is_none(),
            "restarting":self.restarting,
            "exit_code":self.exit.unwrap_or(-1),
            "rows":self.rows,
            "columns":self.columns
        });
        if let Some(id) = self.responder() {
            state["responder"] = json!(id);
        }
        state
    }
    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
    fn copy(&self, start: u64, end: u64) -> Vec<u8> {
        self.bytes
            .range((start - self.start) as usize..(end - self.start) as usize)
            .copied()
            .collect()
    }
    pub fn publish(&mut self, data: &[u8]) {
        let excess = (self.bytes.len() + data.len()).saturating_sub(REPLAY);
        self.bytes.drain(..excess.min(self.bytes.len()));
        self.start += excess as u64;
        self.bytes
            .extend(&data[data.len().saturating_sub(REPLAY)..]);
        let end = self.end();
        self.viewers.retain(|_, cursor| end - *cursor <= PENDING);
        self.local = self.local.filter(|id| self.viewers.contains_key(id));
    }
    pub fn attach(&mut self, local: bool, since: u64) -> Option<(u64, u64, Vec<u8>)> {
        if self.viewers.len() >= 16 || local && self.local.is_some() {
            return None;
        }
        let start = if (self.start..=self.end()).contains(&since) {
            since
        } else {
            self.start
        };
        self.next_id += 1;
        if local {
            self.local = Some(self.next_id);
        }
        self.viewers.insert(self.next_id, self.end());
        Some((self.next_id, start, self.copy(start, self.end())))
    }
    pub fn detach(&mut self, id: u64) {
        self.viewers.remove(&id);
        if self.local == Some(id) {
            self.local = None;
        }
    }
    pub fn has_viewers(&self) -> bool {
        !self.viewers.is_empty()
    }
    pub fn active(&self, id: u64) -> bool {
        self.viewers.contains_key(&id)
    }
    pub fn drain(&mut self, id: u64) -> Option<Vec<u8>> {
        let start = *self.viewers.get(&id)?;
        let end = self.end().min(start + PENDING);
        self.viewers.insert(id, end);
        Some(self.copy(start, end))
    }
    pub fn range(&self, url: &str) -> Result<Value, &'static str> {
        let invalid = "invalid terminal output range";
        let number = |name, default| {
            query(url, name)
                .filter(|s| !s.is_empty())
                .map_or(Ok(default), |s| s.parse::<u64>().map_err(|_| invalid))
        };
        let offset = number("offset", 0)?;
        let limit = number("limit", CHUNK as u64)?;
        if !(1..=CHUNK as u64).contains(&limit) {
            return Err(invalid);
        }
        let end = self.end();
        let (start, next, truncated) = if query(url, "tail").is_some_and(|s| !s.is_empty()) {
            let tail = number("tail", 0)?;
            if !(1..=REPLAY as u64).contains(&tail) {
                return Err(invalid);
            }
            let start = end.saturating_sub(tail).max(self.start);
            (start, end, start > self.start)
        } else {
            if offset > end {
                return Err("terminal offset is past available output");
            }
            let start = offset.max(self.start);
            (start, (start + limit).min(end), offset < self.start)
        };
        Ok(json!({
            "offset":start,
            "next_offset":next,
            "output":String::from_utf8_lossy(&self.copy(start,next)),
            "truncated":truncated,
            "state":self.state()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tiny_redraws() {
        let mut output = Output::default();
        let (id, _, _) = output.attach(false, 0).unwrap();
        for _ in 0..10000 {
            output.publish(b"\r.");
        }
        assert_eq!(output.drain(id).unwrap(), b"\r.".repeat(10000));
        assert_eq!(output.responder(), Some(id));
    }
    #[test]
    fn stalled_viewer() {
        let mut output = Output::default();
        let (slow, _, _) = output.attach(true, 0).unwrap();
        let (fast, _, _) = output.attach(false, 0).unwrap();
        for i in 1..=REPLAY / CHUNK + 1 {
            output.publish(&[1; CHUNK]);
            assert_eq!(output.active(slow), i * CHUNK <= PENDING as usize);
            assert_eq!(output.drain(fast).unwrap().len(), CHUNK);
        }
        assert_eq!(output.responder(), Some(fast));
        assert_eq!(output.bytes.len(), REPLAY);
        assert_eq!(output.range("/output?limit=1").unwrap()["offset"], CHUNK);
    }
}
