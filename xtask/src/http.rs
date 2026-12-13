//! A small HTTP/1.1 server for the web harness, written with the standard library: it serves the
//! page and the module to the browser on the loopback address, and takes the lines of the report
//! that the page posts back.
//!
//! It runs on the task's one thread. [`Server::poll`] accepts the connections that are waiting and
//! reads what has arrived on each without blocking, so the caller can watch the browser and the
//! time limit between polls. Each response closes its connection, so a request is complete when
//! its headers and the body that `Content-Length` gives have arrived.

use std::io::{self, ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};

/// The most bytes one request may hold, headers and body together. The page posts one line of the
/// report at a time, far less than this.
pub(crate) const MAX_REQUEST: usize = 1 << 20;

/// A request the server read in full.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Request {
    /// The method, such as `GET`.
    pub(crate) method: String,
    /// The path, such as `/`.
    pub(crate) path: String,
    /// The body, empty when the request has none.
    pub(crate) body: Vec<u8>,
}

/// What the bytes received on a connection so far hold.
#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    /// The start of a request, or nothing yet.
    Incomplete,
    /// A whole request.
    Complete(Request),
    /// Bytes that aren't a request this server reads.
    Bad,
}

/// A connection whose request hasn't arrived in full yet.
#[derive(Debug)]
struct Pending {
    stream: TcpStream,
    bytes: Vec<u8>,
}

/// The server: a listener on the loopback address, and the connections it is reading from.
#[derive(Debug)]
pub(crate) struct Server {
    listener: TcpListener,
    pending: Vec<Pending>,
}

impl Server {
    /// Listens on a port the system picks, on the loopback address, so only this machine reaches
    /// the server.
    ///
    /// # Errors
    ///
    /// Returns the system's error when it gives no port.
    pub(crate) fn bind() -> io::Result<Server> {
        TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).and_then(|listener| {
            listener.set_nonblocking(true).map(|()| Server {
                listener,
                pending: Vec::new(),
            })
        })
    }

    /// Returns the URL of the server's root, such as `http://127.0.0.1:41234/`.
    ///
    /// # Errors
    ///
    /// Returns the system's error when it can't say which port the server listens on.
    pub(crate) fn url(&self) -> io::Result<String> {
        self.listener
            .local_addr()
            .map(|address| format!("http://{address}/"))
    }

    /// Accepts the connections that are waiting, reads what has arrived on each, and returns the
    /// requests that are now complete, each with the connection to answer it on. A connection
    /// that closes or fails before its request is complete is dropped, and one whose bytes aren't
    /// a request, or pass [`MAX_REQUEST`], gets `400 Bad Request`.
    pub(crate) fn poll(&mut self) -> Vec<(Request, TcpStream)> {
        while let Ok((stream, _)) = self.listener.accept() {
            // An accepted connection may inherit the listener's mode or not, by system. A read on
            // one left blocking would only wait until the browser sends, which it does at once.
            let _ = stream.set_nonblocking(true);
            self.pending.push(Pending {
                stream,
                bytes: Vec::new(),
            });
        }
        let mut complete = Vec::new();
        let mut still = Vec::new();
        for mut pending in self.pending.drain(..) {
            let mut buffer = [0; 8192];
            match pending.stream.read(&mut buffer) {
                Ok(read) if read > 0 => pending.bytes.extend_from_slice(&buffer[..read]),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {}
                // The connection closed, or failed, before its request was complete.
                _ => continue,
            }
            match parse(&pending.bytes) {
                Parsed::Incomplete => still.push(pending),
                Parsed::Complete(request) => complete.push((request, pending.stream)),
                Parsed::Bad => {
                    // The client sent what no page of the harness sends; it may be gone already.
                    let _ = respond(&mut pending.stream, "400 Bad Request", "text/plain", b"");
                }
            }
        }
        self.pending = still;
        complete
    }
}

/// Writes a response with `status`, such as `200 OK`, and `body`, of the media type
/// `content_type`, to `stream`, and closes the connection after it.
///
/// # Errors
///
/// Returns the system's error when the response can't be written, as when the client has gone.
pub(crate) fn respond(
    stream: &mut TcpStream,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> io::Result<()> {
    let mut response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n\
         Cache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    response.extend_from_slice(body);
    stream
        .set_nonblocking(false)
        .and_then(|()| stream.write_all(&response))
}

/// Reads `bytes`, what a connection has received so far, as a request.
fn parse(bytes: &[u8]) -> Parsed {
    if bytes.len() > MAX_REQUEST {
        return Parsed::Bad;
    }
    let Some(end) = bytes.windows(4).position(|window| window == b"\r\n\r\n") else {
        return Parsed::Incomplete;
    };
    let Ok(head) = str::from_utf8(&bytes[..end]) else {
        return Parsed::Bad;
    };
    let mut lines = head.split("\r\n");
    let mut start = lines.next().unwrap_or_default().split(' ');
    let (Some(method), Some(path), Some(version), None) =
        (start.next(), start.next(), start.next(), start.next())
    else {
        return Parsed::Bad;
    };
    if !version.starts_with("HTTP/1.") {
        return Parsed::Bad;
    }
    let mut length = 0;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else {
            return Parsed::Bad;
        };
        if name.eq_ignore_ascii_case("content-length") {
            let Ok(value) = value.trim().parse::<usize>() else {
                return Parsed::Bad;
            };
            length = value;
        }
    }
    let body = &bytes[end + 4..];
    if body.len() < length {
        return Parsed::Incomplete;
    }
    Parsed::Complete(Request {
        method: method.to_owned(),
        path: path.to_owned(),
        body: body[..length].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;
    use std::thread;
    use std::time::Duration;

    use super::{MAX_REQUEST, Parsed, Request, Server, parse, respond};

    fn request(method: &str, path: &str, body: &[u8]) -> Parsed {
        Parsed::Complete(Request {
            method: method.to_owned(),
            path: path.to_owned(),
            body: body.to_vec(),
        })
    }

    /// Polls `server` every 5 ms, 2,000 times at most, until `done` holds for what a poll gave,
    /// and returns that, or the last poll's requests.
    fn poll_until(
        server: &mut Server,
        done: impl Fn(&Server, &[(Request, TcpStream)]) -> bool,
    ) -> Vec<(Request, TcpStream)> {
        let mut last = Vec::new();
        // `any` stops at the first poll that `done` accepts, and the requests stay in `last`.
        (0..2_000).any(|_| {
            thread::sleep(Duration::from_millis(5));
            last = server.poll();
            done(server, &last)
        });
        last
    }

    /// Polls `server` until it gives a request, for at most 10 s.
    fn next(server: &mut Server) -> Vec<(Request, TcpStream)> {
        poll_until(server, |_, complete| !complete.is_empty())
    }

    fn connect(server: &Server) -> TcpStream {
        TcpStream::connect(server.listener.local_addr().unwrap()).unwrap()
    }

    #[test]
    fn reads_a_request_without_a_body() {
        assert_eq!(
            parse(b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"),
            request("GET", "/", b"")
        );
    }

    #[test]
    fn reads_a_body_of_the_length_given() {
        assert_eq!(
            parse(b"POST /report HTTP/1.1\r\ncontent-LENGTH: 4\r\n\r\npass"),
            request("POST", "/report", b"pass")
        );
        assert_eq!(
            parse(b"POST /report HTTP/1.1\r\nContent-Length: 4\r\n\r\npa"),
            Parsed::Incomplete
        );
    }

    #[test]
    fn waits_for_the_end_of_the_headers() {
        assert_eq!(parse(b""), Parsed::Incomplete);
        assert_eq!(parse(b"GET / HTTP/1.1\r\nHost: x\r\n"), Parsed::Incomplete);
    }

    #[test]
    fn rejects_what_is_not_a_request() {
        for bytes in [
            &b"GET /\r\n\r\n"[..],
            b"GET / HTTP/1.1 more\r\n\r\n",
            b"GET / SPDY/3\r\n\r\n",
            b"GET / HTTP/1.1\r\nno colon\r\n\r\n",
            b"POST / HTTP/1.1\r\nContent-Length: many\r\n\r\n",
            b"GET /\xff HTTP/1.1\r\n\r\n",
        ] {
            assert_eq!(parse(bytes), Parsed::Bad, "{}", bytes.escape_ascii());
        }
        assert_eq!(parse(&vec![b'a'; MAX_REQUEST + 1]), Parsed::Bad);
    }

    #[test]
    fn serves_requests_and_answers_them() {
        let mut server = Server::bind().unwrap();
        assert!(server.url().unwrap().starts_with("http://127.0.0.1:"));
        let mut client = connect(&server);
        client
            .write_all(b"POST /report HTTP/1.1\r\nContent-Length: 2\r\n\r\n")
            .unwrap();
        assert!(server.poll().is_empty());
        client.write_all(b"ok").unwrap();
        let mut complete = next(&mut server);
        assert_eq!(complete.len(), 1);
        let (request, mut stream) = complete.remove(0);
        assert_eq!(
            request,
            Request {
                method: "POST".to_owned(),
                path: "/report".to_owned(),
                body: b"ok".to_vec(),
            }
        );
        respond(&mut stream, "200 OK", "text/plain", b"hello").unwrap();
        drop(stream);
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert_eq!(
            response,
            "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: 5\r\n\
             Cache-Control: no-store\r\nConnection: close\r\n\r\nhello"
        );
    }

    #[test]
    fn answers_bad_requests_and_drops_closed_connections() {
        let mut server = Server::bind().unwrap();
        let mut bad = connect(&server);
        bad.write_all(b"nonsense\r\n\r\n").unwrap();
        let closed = connect(&server);
        drop(closed);
        let mut good = connect(&server);
        good.write_all(b"GET / HTTP/1.1\r\n\r\n").unwrap();
        let complete = next(&mut server);
        assert_eq!(complete.len(), 1);
        assert_eq!(complete[0].0.path, "/");
        let mut response = String::new();
        bad.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 400 Bad Request\r\n"));
        poll_until(&mut server, |server, _| server.pending.is_empty());
        assert!(
            server.pending.is_empty(),
            "the closed connection is dropped"
        );
    }

    #[test]
    fn keeps_a_connection_that_has_sent_nothing_yet() {
        let mut server = Server::bind().unwrap();
        let client = connect(&server);
        let complete = poll_until(&mut server, |server, _| !server.pending.is_empty());
        assert!(complete.is_empty());
        assert_eq!(
            server.pending.len(),
            1,
            "the connection waits for its request"
        );
        assert!(server.poll().is_empty());
        assert_eq!(
            server.pending.len(),
            1,
            "a read with nothing to read keeps it"
        );
        drop(client);
    }
}
