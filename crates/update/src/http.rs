//! Downloads through WinHTTP, which is part of Windows and checks certificates.

use std::ffi::c_void;
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_AUTHENTICATION, WINHTTP_DISABLE_COOKIES,
    WINHTTP_FLAG_SECURE, WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE, WinHttpCloseHandle, WinHttpConnect,
    WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
};
use windows::core::{Error, HSTRING, PCWSTR, w};

use crate::UpdateError;

/// For each step, such as connecting or waiting for more data.
const STEP_TIMEOUT_MS: i32 = 20_000;
const LONGEST: Duration = Duration::from_secs(15 * 60);

struct Handle(*mut c_void);

impl Handle {
    /// Call right after the function that returned `raw`.
    fn new(raw: *mut c_void) -> Result<Self, UpdateError> {
        if raw.is_null() {
            return Err(UpdateError::Network(Error::from_thread()));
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
pub fn fetch(url: &str, most: u64, mut progress: impl FnMut(u64)) -> Result<Vec<u8>, UpdateError> {
    let started = Instant::now();
    let address = parse(url).ok_or(UpdateError::Address)?;
    let (host, path) = (HSTRING::from(address.host), HSTRING::from(address.path));
    let flags = if address.is_secure {
        WINHTTP_FLAG_SECURE
    } else {
        WINHTTP_OPEN_REQUEST_FLAGS(0)
    };
    let features = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION;
    let mut status = 0u32;
    let mut size = size_of::<u32>() as u32;

    // SAFETY: the strings and buffers outlive the calls that use them, and the
    // sizes given are theirs. Each handle is checked before use. The handles
    // are dropped in reverse order, as each belongs to the one before it. The
    // session is synchronous, so Windows keeps no pointers between calls.
    let (_session, _connection, request) = unsafe {
        // The name says nothing about the PC or the version.
        let session = Handle::new(WinHttpOpen(
            w!("Slipstream"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        let t = STEP_TIMEOUT_MS;
        WinHttpSetTimeouts(session.0, t, t, t, t).map_err(UpdateError::Network)?;
        let connection = Handle::new(WinHttpConnect(session.0, &host, address.port, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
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
        .and_then(|()| WinHttpSendRequest(request.0, None, None, 0, 0, 0))
        .and_then(|()| WinHttpReceiveResponse(request.0, std::ptr::null_mut()))
        .and_then(|()| {
            WinHttpQueryHeaders(
                request.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some((&raw mut status).cast()),
                &mut size,
                std::ptr::null_mut(),
            )
        })
        .map_err(UpdateError::Network)?;
        (session, connection, request)
    };
    if status == 200 {
        read(&request, most, started, &mut progress)
    } else {
        Err(UpdateError::Status(status))
    }
}

fn read(
    request: &Handle,
    most: u64,
    started: Instant,
    progress: &mut impl FnMut(u64),
) -> Result<Vec<u8>, UpdateError> {
    let mut data = Vec::new();
    let mut part = vec![0u8; 64 << 10];
    loop {
        let mut length = 0;
        // SAFETY: the request is open, and Windows writes at most the size of
        // `part` before the call returns.
        unsafe {
            WinHttpReadData(
                request.0,
                part.as_mut_ptr().cast(),
                part.len() as u32,
                &mut length,
            )
        }
        .map_err(UpdateError::Network)?;
        if length == 0 {
            return Ok(data);
        }
        data.extend_from_slice(&part[..length as usize]);
        if data.len() as u64 > most {
            return Err(UpdateError::TooLarge);
        }
        if started.elapsed() > LONGEST {
            return Err(UpdateError::TooSlow);
        }
        progress(data.len() as u64);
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
        assert!(matches!(
            fetch(&url, 4999, |_| {}),
            Err(UpdateError::TooLarge)
        ));
        let (url, _server) = serve(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into());
        assert!(matches!(
            fetch(&url, 10, |_| {}),
            Err(UpdateError::Status(404))
        ));
        // Windows does not report one that was cut off, so its size and hash
        // have to be checked.
        let (url, _server) = serve(b"HTTP/1.1 200 OK\r\nContent-Length: 100\r\n\r\nhalf".into());
        let half = fetch(&url, 100, |_| {}).unwrap();
        let version = "1.0.0".parse().unwrap();
        let release = crate::Release::describe(version, b"half and half", "");
        assert!(matches!(
            release.verify_program(&half),
            Err(UpdateError::Damaged)
        ));
        for bad in [
            "http://example.com/x",
            "ftp://a/b",
            "https://",
            "https:///x",
            "file",
        ] {
            assert!(
                matches!(fetch(bad, 10, |_| {}), Err(UpdateError::Address)),
                "{bad}"
            );
        }
    }
}
