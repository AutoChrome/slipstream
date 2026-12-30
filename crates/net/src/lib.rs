//! Downloads and uploads through WinHTTP, which is part of Windows and checks
//! certificates. Only `update`, `publish` and `speech` use this.

use std::ffi::c_void;
use std::io::Read;
use std::ops::ControlFlow;
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_DISABLE_AUTHENTICATION,
    WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_CUSTOM,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpAddRequestHeaders,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts, WinHttpWriteData,
};
use windows::core::{Error, HSTRING, PCWSTR, w};

/// For each step, such as connecting or waiting for more data.
const STEP_TIMEOUT_MS: i32 = 20_000;
/// Sites may take a while to accept a large file.
const ANSWER_TIMEOUT_MS: i32 = 180_000;
const LONGEST: Duration = Duration::from_secs(15 * 60);
/// Uploads are sent, and their progress reported, in pieces of this size.
const PIECE: usize = 64 << 10;
/// Answers to uploads are short messages.
const MOST_ANSWER: u64 = 4 << 20;

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("the internet or the site cannot be reached: {0}")]
    Network(Error),
    #[error("the site answered with error {0}")]
    Status(u32),
    #[error("the address is not allowed")]
    Address,
    #[error("the answer is too large")]
    TooLarge,
    #[error("the connection is too slow")]
    TooSlow,
    #[error("the file could not be read: {0}")]
    File(#[from] std::io::Error),
    #[error("cancelled")]
    Cancelled,
}

struct Handle(*mut c_void);

impl Handle {
    /// Call right after the function that returned `raw`.
    fn new(raw: *mut c_void) -> Result<Self, NetError> {
        if raw.is_null() {
            return Err(NetError::Network(Error::from_thread()));
        }
        Ok(Self(raw))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned by this value and closed only once.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

struct Address<'a> {
    host: &'a str,
    port: u16,
    path: &'a str,
    is_secure: bool,
}

/// Only HTTPS, except to this PC, which is for tests.
fn parse(url: &str) -> Option<Address<'_>> {
    let (rest, is_secure) = match url.strip_prefix("https://") {
        Some(rest) => (rest, true),
        None => (url.strip_prefix("http://")?, false),
    };
    let (authority, path) = rest.split_at(rest.find('/')?);
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, port.parse().ok()?),
        None => (authority, if is_secure { 443 } else { 80 }),
    };
    let is_allowed = is_secure || host == "127.0.0.1";
    (is_allowed && !host.is_empty()).then_some(Address {
        host,
        port,
        path,
        is_secure,
    })
}

/// Downloads a file of up to `most` bytes. `progress` gets the number so far.
/// Windows follows redirects, but never from HTTPS to HTTP.
pub fn fetch(url: &str, most: u64, mut progress: impl FnMut(u64)) -> Result<Vec<u8>, NetError> {
    fetch_while(url, most, |bytes| {
        progress(bytes);
        ControlFlow::Continue(())
    })
}

/// The same, but `progress` may stop the download.
pub fn fetch_while(
    url: &str,
    most: u64,
    mut progress: impl FnMut(u64) -> ControlFlow<()>,
) -> Result<Vec<u8>, NetError> {
    let started = Instant::now();
    let features = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
    let connection = Connection::open("GET", url, features, STEP_TIMEOUT_MS)?;
    connection.start(0)?;
    match connection.answer()? {
        200 => connection.read(most, started, &mut progress),
        status => Err(NetError::Status(status)),
    }
}

/// Something to send to a site.
pub struct Request<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: Vec<(&'a str, String)>,
    pub body: &'a mut dyn Read,
    /// Of the body, in bytes.
    pub length: u64,
}

pub struct Answer {
    pub status: u32,
    pub body: Vec<u8>,
    connection: Connection,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<String> {
        self.connection.header(name)
    }
}

/// Sends a request, and gives the answer whatever its status is. Redirects are
/// not followed, so that nothing goes to a place that was not asked for.
/// `progress` gets the bytes sent so far, and may stop the upload.
pub fn send(
    request: Request<'_>,
    mut progress: impl FnMut(u64) -> ControlFlow<()>,
) -> Result<Answer, NetError> {
    let features =
        WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION | WINHTTP_DISABLE_REDIRECTS;
    let connection = Connection::open(request.method, request.url, features, ANSWER_TIMEOUT_MS)?;
    for (name, value) in &request.headers {
        connection.add_header(name, value)?;
    }
    let length = u32::try_from(request.length).map_err(|_| NetError::TooLarge)?;
    connection.start(length)?;
    let mut left = request.length;
    let mut piece = vec![0; PIECE];
    while left > 0 {
        let part = &mut piece[..left.min(PIECE as u64) as usize];
        request.body.read_exact(part)?;
        connection.write(part)?;
        left -= part.len() as u64;
        if progress(request.length - left).is_break() {
            return Err(NetError::Cancelled);
        }
    }
    let status = connection.answer()?;
    let body = connection.read(MOST_ANSWER, Instant::now(), &mut |_| {
        ControlFlow::Continue(())
    })?;
    Ok(Answer {
        status,
        body,
        connection,
    })
}

/// A request and what it depends on. Fields are dropped in this order, as each
/// belongs to the next.
struct Connection {
    request: Handle,
    _connection: Handle,
    _session: Handle,
}

impl Connection {
    fn open(method: &str, url: &str, features: u32, answer_timeout: i32) -> Result<Self, NetError> {
        let address = parse(url).ok_or(NetError::Address)?;
        let (host, path) = (HSTRING::from(address.host), HSTRING::from(address.path));
        let method = HSTRING::from(method);
        let flags = if address.is_secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        // SAFETY: the strings and buffers outlive the calls that use them, and
        // the sizes given are theirs. Each handle is checked before use. The
        // session is synchronous, so Windows keeps no pointers between calls.
        unsafe {
            // The name says nothing about the PC or the version.
            let session = Handle::new(WinHttpOpen(
                w!("Slipstream"),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
                0,
            ))?;
            let t = STEP_TIMEOUT_MS;
            WinHttpSetTimeouts(session.0, t, t, t, answer_timeout).map_err(NetError::Network)?;
            let connection = Handle::new(WinHttpConnect(session.0, &host, address.port, 0))?;
            let request = Handle::new(WinHttpOpenRequest(
                connection.0,
                &method,
                &path,
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                flags,
            ))?;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_DISABLE_FEATURE,
                Some(&features.to_ne_bytes()),
            )
            .map_err(NetError::Network)?;
            Ok(Self {
                request,
                _connection: connection,
                _session: session,
            })
        }
    }

    fn add_header(&self, name: &str, value: &str) -> Result<(), NetError> {
        // A line break would let a value add headers of its own.
        if value.chars().chain(name.chars()).any(char::is_control) {
            return Err(NetError::Address);
        }
        let line: Vec<u16> = format!("{name}: {value}").encode_utf16().collect();
        // SAFETY: the request is open, and the line is passed with its length.
        unsafe { WinHttpAddRequestHeaders(self.request.0, &line, WINHTTP_ADDREQ_FLAG_ADD) }
            .map_err(NetError::Network)
    }

    /// Connects, and announces a body of the given length.
    fn start(&self, length: u32) -> Result<(), NetError> {
        // SAFETY: the request is open, and no pointers are passed.
        unsafe { WinHttpSendRequest(self.request.0, None, None, 0, length, 0) }
            .map_err(NetError::Network)
    }

    fn write(&self, mut part: &[u8]) -> Result<(), NetError> {
        while !part.is_empty() {
            let mut written = 0;
            // SAFETY: Windows reads at most the given length of `part` before
            // the call returns, and `written` is writable.
            unsafe {
                WinHttpWriteData(
                    self.request.0,
                    Some(part.as_ptr().cast()),
                    part.len() as u32,
                    &mut written,
                )
            }
            .map_err(NetError::Network)?;
            part = &part[(written as usize).clamp(1, part.len())..];
        }
        Ok(())
    }

    /// Waits for the answer, and gives its status.
    fn answer(&self) -> Result<u32, NetError> {
        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: the request is open, and `status` is writable with its size.
        unsafe {
            WinHttpReceiveResponse(self.request.0, std::ptr::null_mut()).and_then(|()| {
                WinHttpQueryHeaders(
                    self.request.0,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    PCWSTR::null(),
                    Some((&raw mut status).cast()),
                    &mut size,
                    std::ptr::null_mut(),
                )
            })
        }
        .map_err(NetError::Network)?;
        Ok(status)
    }

    fn header(&self, name: &str) -> Option<String> {
        let mut text = vec![0u16; 8 << 10];
        let mut size = (text.len() * 2) as u32;
        // SAFETY: the buffer is writable with its size in bytes given, which
        // Windows replaces with the length of the text in bytes.
        unsafe {
            WinHttpQueryHeaders(
                self.request.0,
                WINHTTP_QUERY_CUSTOM,
                &HSTRING::from(name),
                Some(text.as_mut_ptr().cast()),
                &mut size,
                std::ptr::null_mut(),
            )
        }
        .ok()?;
        text.truncate(size as usize / 2);
        String::from_utf16(&text).ok()
    }

    fn read(
        &self,
        most: u64,
        started: Instant,
        progress: &mut impl FnMut(u64) -> ControlFlow<()>,
    ) -> Result<Vec<u8>, NetError> {
        let mut data = Vec::new();
        let mut part = vec![0u8; 64 << 10];
        loop {
            let mut length = 0;
            // SAFETY: the request is open, and Windows writes at most the size
            // of `part` before the call returns.
            unsafe {
                WinHttpReadData(
                    self.request.0,
                    part.as_mut_ptr().cast(),
                    part.len() as u32,
                    &mut length,
                )
            }
            .map_err(NetError::Network)?;
            if length == 0 {
                return Ok(data);
            }
            data.extend_from_slice(&part[..length as usize]);
            if data.len() as u64 > most {
                return Err(NetError::TooLarge);
            }
            if started.elapsed() > LONGEST {
                return Err(NetError::TooSlow);
            }
            if progress(data.len() as u64).is_break() {
                return Err(NetError::Cancelled);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Answers one request, and returns what was asked.
    fn serve(answer: Vec<u8>) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = Vec::new();
            let mut part = [0; 1024];
            while !asked.ends_with(b"\r\n\r\n") {
                let n = stream.read(&mut part).unwrap();
                asked.extend_from_slice(&part[..n]);
            }
            let _ = stream.write_all(&answer);
            String::from_utf8(asked).unwrap()
        });
        (url, server)
    }

    fn ok(body: &[u8]) -> Vec<u8> {
        let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
        [head.as_bytes(), body].concat()
    }

    #[test]
    fn files_arrive_whole_and_nothing_personal_is_sent() {
        let body: Vec<u8> = (0..300_000u32).map(|n| n as u8).collect();
        let (url, server) = serve(ok(&body));
        let mut last = 0;
        let got = fetch(&url, 300_000, |n| last = n).unwrap();
        assert!(got == body && last == 300_000);
        let asked = server.join().unwrap();
        let mut names: Vec<_> = asked
            .lines()
            .skip(1)
            .filter_map(|l| l.split_once(':').map(|(name, _)| name))
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["Connection", "Host", "User-Agent"], "{asked}");
        assert!(asked.contains("User-Agent: Slipstream\r\n"));
    }

    #[test]
    fn bad_answers_are_errors() {
        let (url, _server) = serve(ok(&[0; 5000]));
        assert!(matches!(fetch(&url, 4999, |_| {}), Err(NetError::TooLarge)));
        let (url, _server) = serve(ok(&[0; 5000]));
        let stopped = fetch_while(&url, 9999, |_| ControlFlow::Break(()));
        assert!(matches!(stopped, Err(NetError::Cancelled)));
        let (url, _server) = serve(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into());
        assert!(matches!(
            fetch(&url, 10, |_| {}),
            Err(NetError::Status(404))
        ));
        for bad in [
            "http://example.com/x",
            "ftp://a/b",
            "https://",
            "https:///x",
            "file",
        ] {
            assert!(
                matches!(fetch(bad, 10, |_| {}), Err(NetError::Address)),
                "{bad}"
            );
        }
    }

    #[test]
    fn files_are_sent_whole_with_their_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/up?x=1", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut asked = vec![0; 400_000];
            let mut length = 0;
            while !asked[..length].ends_with(b"the end") {
                length += stream.read(&mut asked[length..]).unwrap();
            }
            stream
                .write_all(b"HTTP/1.1 308 Later\r\nLocation: http://127.0.0.1:1/\r\nX-Id: 7\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            asked.truncate(length);
            asked
        });
        let body = [vec![5u8; 200_000], b"the end".to_vec()].concat();
        let mut last = 0;
        let request = Request {
            method: "PUT",
            url: &url,
            headers: vec![("X-Kind", "test".into())],
            body: &mut body.as_slice(),
            length: body.len() as u64,
        };
        let answer = send(request, |n| {
            last = n;
            ControlFlow::Continue(())
        })
        .unwrap();
        assert_eq!((answer.status, answer.body.as_slice()), (308, &b"ok"[..]));
        assert_eq!(answer.header("X-Id").as_deref(), Some("7"));
        assert_eq!(answer.header("X-Other"), None);
        assert_eq!(last, 200_007);
        let asked = server.join().unwrap();
        let end = asked.len() - body.len();
        assert_eq!(asked[end..], body);
        let head = String::from_utf8(asked[..end].to_vec()).unwrap();
        assert!(head.starts_with("PUT /up?x=1 HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("X-Kind: test\r\n") && head.contains("Content-Length: 200007\r\n"));

        let request = Request {
            method: "PUT",
            url: &url,
            headers: vec![("X-Kind", "a\r\nX-Other: b".into())],
            body: &mut std::io::empty(),
            length: 0,
        };
        let refused = send(request, |_| ControlFlow::Continue(()));
        assert!(matches!(refused, Err(NetError::Address)));
    }
}
