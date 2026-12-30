//! Receives the answer when the user has allowed access in their browser. The
//! browser hands it to this PC only, through an address that no other one can
//! reach.

use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use crate::{PublishError, refused, unescape};

const PATIENCE: Duration = Duration::from_secs(5 * 60);
const MOST: usize = 16 << 10;

pub(crate) struct Receiver {
    listener: TcpListener,
    pub address: String,
}

impl Receiver {
    pub fn new() -> Result<Self, PublishError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let address = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
        Ok(Self { listener, address })
    }

    /// Waits for the code that belongs to `state`.
    pub fn code(
        self,
        state: &str,
        is_cancelled: &dyn Fn() -> bool,
    ) -> Result<String, PublishError> {
        let started = Instant::now();
        while started.elapsed() < PATIENCE {
            if is_cancelled() {
                return Err(PublishError::Cancelled);
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    // Anything else that knocks is sent away.
                    if let Ok(Some(answer)) = receive(stream, state) {
                        return answer;
                    }
                }
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(refused("nothing came back from the browser in time"))
    }
}

fn receive(
    mut stream: TcpStream,
    state: &str,
) -> std::io::Result<Option<Result<String, PublishError>>> {
    stream.set_nonblocking(false)?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    let mut asked = vec![];
    let mut part = [0; 2048];
    while !asked.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = stream.read(&mut part)?;
        if n == 0 || asked.len() > MOST {
            return Ok(None);
        }
        asked.extend_from_slice(&part[..n]);
    }
    let asked = String::from_utf8_lossy(&asked);
    let answer = code_in(&asked, state);
    let (status, text) = match &answer {
        Some(Ok(_)) => (
            "200 OK",
            "Slipstream is connected. You can close this page.",
        ),
        Some(Err(_)) => (
            "200 OK",
            "Slipstream was not connected. You can close this page.",
        ),
        None => ("404 Not Found", "There is nothing here."),
    };
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Slipstream</title><body style=\"font:20px sans-serif;margin:3em\">{text}"
    );
    let length = page.len();
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n"
    );
    stream.write_all((head + &page).as_bytes())?;
    Ok(answer)
}

/// Reads the first line of a request. `None` if it is not the awaited one.
fn code_in(request: &str, state: &str) -> Option<Result<String, PublishError>> {
    let path = request.strip_prefix("GET ")?.split(' ').next()?;
    let (_, query) = path.split_once('?')?;
    let field = |name: &str| {
        let mut fields = query.split('&').filter_map(|f| f.split_once('='));
        unescape(fields.find(|(k, _)| *k == name)?.1)
    };
    // Proves that it answers our own question, not one from another page.
    if field("state")? != state {
        return None;
    }
    Some(match (field("code"), field("error").as_deref()) {
        (Some(code), None) => Ok(code),
        (_, Some("access_denied")) => Err(refused("access was not allowed")),
        (_, error) => Err(refused(format!(
            "Google answered with \"{}\"",
            error.unwrap_or("nothing")
        ))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_answer_to_our_question_counts() {
        let ask = |path: &str| code_in(&format!("GET {path} HTTP/1.1\r\n\r\n"), "S1");
        assert_eq!(ask("/?state=S1&code=4%2Fab").unwrap().unwrap(), "4/ab");
        assert!(ask("/?state=S2&code=x").is_none());
        assert!(ask("/?code=x").is_none());
        assert!(ask("/favicon.ico").is_none());
        let denied = ask("/?error=access_denied&state=S1").unwrap();
        assert!(denied.unwrap_err().to_string().contains("not allowed"));
    }

    #[test]
    fn a_browser_can_deliver_it() {
        let receiver = Receiver::new().unwrap();
        let host = receiver.address.strip_prefix("http://").unwrap().to_owned();
        let browser = std::thread::spawn(move || {
            let visit = |path: &str| {
                let mut stream = TcpStream::connect(&host).unwrap();
                write!(stream, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
                let mut page = String::new();
                stream.read_to_string(&mut page).unwrap();
                page
            };
            assert!(visit("/other").starts_with("HTTP/1.1 404"));
            assert!(visit("/?code=c&state=s").contains("is connected"));
        });
        assert_eq!(receiver.code("s", &|| false).unwrap(), "c");
        browser.join().unwrap();
        let cancelled = Receiver::new().unwrap().code("s", &|| true);
        assert!(matches!(cancelled, Err(PublishError::Cancelled)));
    }
}
