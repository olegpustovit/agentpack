use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::time::Duration;

#[test]
fn split_upgrade_writes_while_reader_waits() {
    let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
    let mut peer = TcpStream::connect(server.server_addr().to_ip().unwrap()).unwrap();
    let timeout = Some(Duration::from_secs(2));
    peer.set_read_timeout(timeout).unwrap();
    peer.write_all(b"GET / HTTP/1.1\r\nConnection: Upgrade\r\nUpgrade: test\r\n\r\na")
        .unwrap();
    let request = server.recv().unwrap();
    let socket = request.upgrade_socket().unwrap();
    socket.set_read_timeout(timeout).unwrap();
    socket.set_write_timeout(timeout).unwrap();
    let (mut reader, mut writer) = request
        .upgrade_split("test", tiny_http::Response::empty(101))
        .unwrap();
    let (ready, waiting) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut byte = [0];
        reader.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"a");
        ready.send(()).unwrap();
        reader.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"b");
    });
    waiting.recv_timeout(timeout.unwrap()).unwrap();
    writer.write_all(b"output\n").unwrap();
    writer.flush().unwrap();
    let mut lines = BufReader::new(&peer).lines().map(Result::unwrap);
    assert!(lines.next().unwrap().starts_with("HTTP/1.1 101"));
    lines.find(String::is_empty).unwrap();
    assert_eq!(lines.next().unwrap(), "output");
    peer.write_all(b"b").unwrap();
    reader.join().unwrap();
}
