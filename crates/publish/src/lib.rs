//! Sends videos to other sites, and only when the user asks for it.
//!
//! Discord takes files through a webhook, which is an address that posts to one
//! channel. YouTube and Google Drive take them from an app that the user has
//! registered with Google. TikTok only accepts apps it has approved, so for that
//! site, and for Google without an app, there is just the address of a page.
#![forbid(unsafe_code)]

pub mod discord;
pub mod drive;
pub mod google;
mod sign_in;
pub mod youtube;

use std::ops::ControlFlow;

use slipstream_net::{NetError, Request, send};

pub const YOUTUBE_UPLOAD_PAGE: &str = "https://www.youtube.com/upload";
pub const DRIVE_PAGE: &str = "https://drive.google.com/drive/my-drive";
pub const TIKTOK_UPLOAD_PAGE: &str = "https://www.tiktok.com/upload";

#[derive(Debug, thiserror::Error)]
pub enum PublishError {
    #[error("cancelled")]
    Cancelled,
    #[error("{0}")]
    Net(NetError),
    #[error("the file could not be read: {0}")]
    File(#[from] std::io::Error),
    #[error("{0}")]
    Refused(String),
    /// Access was withdrawn or has run out.
    #[error("{} wants you to connect your account again", .0.name())]
    SignInAgain(google::Service),
}

impl From<NetError> for PublishError {
    fn from(e: NetError) -> Self {
        match e {
            NetError::Cancelled => Self::Cancelled,
            NetError::File(e) => Self::File(e),
            e => Self::Net(e),
        }
    }
}

fn refused(why: impl Into<String>) -> PublishError {
    PublishError::Refused(why.into())
}

fn post_form(url: &str, fields: &[(&str, &str)]) -> Result<(u32, serde_json::Value), PublishError> {
    let body = form(fields);
    let answer = send(
        Request {
            method: "POST",
            url,
            headers: vec![(
                "Content-Type",
                "application/x-www-form-urlencoded".to_owned(),
            )],
            body: &mut body.as_bytes(),
            length: body.len() as u64,
        },
        |_| ControlFlow::Continue(()),
    )?;
    Ok((
        answer.status,
        serde_json::from_slice(&answer.body).unwrap_or_default(),
    ))
}

fn form(fields: &[(&str, &str)]) -> String {
    let fields = fields.iter().map(|(k, v)| format!("{k}={}", escape(v)));
    fields.collect::<Vec<_>>().join("&")
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte.into());
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn unescape(text: &str) -> Option<String> {
    let mut bytes = text.bytes();
    let mut out = vec![];
    while let Some(byte) = bytes.next() {
        out.push(match byte {
            b'%' => {
                let digit = |b: Option<u8>| (b? as char).to_digit(16);
                (digit(bytes.next())? * 16 + digit(bytes.next())?) as u8
            }
            b'+' => b' ',
            b => b,
        });
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Answers requests in order, and gives them back.
    pub fn serve(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<Vec<u8>>>) {
        let (sender, receiver) = std::sync::mpsc::channel();
        let count = answers.len();
        answers.into_iter().for_each(|a| sender.send(a).unwrap());
        serve_later(count, receiver)
    }

    pub fn serve_later(
        count: usize,
        answers: std::sync::mpsc::Receiver<String>,
    ) -> (String, std::thread::JoinHandle<Vec<Vec<u8>>>) {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let mut requests = vec![];
            for _ in 0..count {
                let (mut stream, _) = listener.accept().unwrap();
                let mut asked = vec![];
                let mut part = vec![0; 64 << 10];
                loop {
                    let n = stream.read(&mut part).unwrap();
                    asked.extend_from_slice(&part[..n]);
                    let Some(end) = asked.windows(4).position(|w| w == b"\r\n\r\n") else {
                        continue;
                    };
                    let head = String::from_utf8_lossy(&asked[..end]).into_owned();
                    let length = head
                        .lines()
                        .find_map(|l| l.strip_prefix("Content-Length: ")?.parse::<usize>().ok());
                    if asked.len() >= end + 4 + length.unwrap_or(0) {
                        break;
                    }
                }
                let answer = answers.recv().unwrap();
                stream.write_all(answer.as_bytes()).unwrap();
                requests.push(asked);
            }
            requests
        });
        (url, server)
    }

    pub fn answer(status: &str, headers: &str, body: &str) -> String {
        let length = body.len();
        format!(
            "HTTP/1.1 {status}\r\n{headers}Connection: close\r\nContent-Length: {length}\r\n\r\n{body}"
        )
    }

    #[test]
    fn text_survives_escaping() {
        let text = "a b&c=d/ü%+~";
        assert_eq!(escape(text), "a%20b%26c%3Dd%2F%C3%BC%25%2B~");
        assert_eq!(unescape(&escape(text)).as_deref(), Some(text));
        assert_eq!(unescape("a+b").as_deref(), Some("a b"));
        assert_eq!(unescape("%4"), None);
    }
}
