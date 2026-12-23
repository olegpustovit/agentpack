// One peer stream at a time. A link that dies without closing (sleep, a changed network) reports
// nothing, so a stream that misses its pings is cut and its reader connects again.
use std::io::{self, Read};
use std::sync::mpsc::{sync_channel, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

// Peers and workers ping every 25 s or sooner.
const SILENCE: Duration = Duration::from_secs(45);

/// The connection in use, and whether the link is closed for good.
#[derive(Clone, Default)]
pub(in crate::gateway) struct Link(Arc<Mutex<(Option<ureq::Agent>, bool)>>);

impl Link {
    /// An agent for one connection; none once the link is closed.
    pub(in crate::gateway) fn agent(&self) -> Option<ureq::Agent> {
        let mut state = self.0.lock().unwrap();
        if state.1 {
            return None;
        }
        let agent = ureq::Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_recv_response(Some(Duration::from_secs(10)))
            .build()
            .new_agent();
        state.0 = Some(agent.clone());
        Some(agent)
    }

    pub(in crate::gateway) fn close(&self) {
        let mut state = self.0.lock().unwrap();
        state.1 = true;
        if let Some(agent) = state.0.take() {
            agent.shutdown();
        }
    }
}

/// Reads `stream`, one of `agent`'s, and cuts it when it falls silent.
pub(in crate::gateway) fn watched<R: Read>(agent: ureq::Agent, stream: R) -> impl Read {
    watch(agent, stream, SILENCE)
}

fn watch<R: Read>(agent: ureq::Agent, stream: R, silence: Duration) -> Watched<R> {
    let (heard, listen) = sync_channel(1);
    // Without the thread the stream only loses its watchdog.
    let _ = std::thread::Builder::new()
        .name("peer-stream-watch".into())
        .spawn(move || loop {
            match listen.recv_timeout(silence) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => return agent.shutdown(),
                Err(RecvTimeoutError::Disconnected) => return,
            }
        });
    Watched { stream, heard }
}

struct Watched<R> {
    stream: R,
    heard: SyncSender<()>,
}

impl<R: Read> Read for Watched<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let read = self.stream.read(buf)?;
        let _ = self.heard.try_send(());
        Ok(read)
    }
}

#[cfg(test)]
#[test]
fn a_stream_that_falls_silent_is_cut_and_the_link_connects_again() {
    use std::io::Write;
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    let peer = std::thread::spawn(move || {
        // Both connections stay open and say nothing after their first event.
        (0..2)
            .map(|_| {
                let (mut wire, _) = server.accept().unwrap();
                let _ = wire.read(&mut [0; 1024]).unwrap();
                wire.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2\r\nhi\r\n").unwrap();
                wire
            })
            .collect::<Vec<_>>()
    });
    let link = Link::default();
    for _ in 0..2 {
        let agent = link.agent().unwrap();
        let mut response = agent.get(&url).call().unwrap();
        let mut stream = watch(agent, response.body_mut().as_reader(), Duration::from_millis(50));
        let mut text = [0; 8];
        assert_eq!(stream.read(&mut text).unwrap(), 2);
        assert!(stream.read(&mut text).is_err());
    }
    drop(peer.join().unwrap());
    link.close();
    assert!(link.agent().is_none());
}
