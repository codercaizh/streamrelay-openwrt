use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::{Duration, Instant},
};
fn main() {
    let server = TcpListener::bind("127.0.0.1:36080").unwrap();
    for mut c in server.incoming().flatten() {
        thread::spawn(move || {
            let mut req = [0; 4096];
            if c.read(&mut req).is_err() {
                return;
            }
            if c.write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n")
                .is_err()
            {
                return;
            }
            if req.starts_with(b"GET /playlist") {
                let _ = c.write_all(b"#EXTM3U\n/live-test\n");
                return;
            }
            let mut next = Instant::now();
            let data = [0x47; 10760];
            while c.write_all(&data).is_ok() {
                next += Duration::from_nanos(10760 * 8000 / 38);
                thread::sleep(next.saturating_duration_since(Instant::now()));
            }
        });
    }
}
