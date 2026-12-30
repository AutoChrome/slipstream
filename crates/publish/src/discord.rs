//! Posts to a Discord channel through a webhook.

use std::fs::File;
use std::io::Read;
use std::ops::ControlFlow;
use std::path::Path;

use serde_json::{Value, json};
use slipstream_net::{Request, send};

use crate::{PublishError, refused};

/// Sizes that Discord allows, in MiB: normally, and on servers with enough
/// boosts.
pub const LIMITS_MB: [u32; 3] = [20, 50, 100];
pub const MOST_CHARS: usize = 2_000;
const BOUNDARY: &str = "slipstream-7d1f0c52b8e94a63";

/// Whoever has this address can post to the channel, so it is a secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Webhook(String);

impl Webhook {
    /// Takes an address as Discord gives it, and nothing else.
    pub fn parse(address: &str) -> Option<Self> {
        let address = address.trim();
        let rest = address.strip_prefix("https://")?;
        let (host, path) = rest.split_once('/')?;
        let hosts = [
            "discord.com",
            "discordapp.com",
            "ptb.discord.com",
            "canary.discord.com",
        ];
        let path = path.strip_prefix("api/")?;
        let (id, token) = path.strip_prefix("webhooks/")?.split_once('/')?;
        let is_id = (5..=25).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit());
        let is_token = (20..=200).contains(&token.len())
            && token
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
        (hosts.contains(&host) && is_id && is_token)
            .then(|| Self(format!("https://discord.com/api/webhooks/{id}/{token}")))
    }

    pub fn address(&self) -> &str {
        &self.0
    }
}

/// Posts a file with a message.
pub fn post(
    webhook: &Webhook,
    message: &str,
    file: &Path,
    mut progress: impl FnMut(f32) -> ControlFlow<()>,
) -> Result<(), PublishError> {
    let name = safe_name(file);
    let details = json!({
        "content": message.trim().chars().take(MOST_CHARS).collect::<String>(),
        // So that a message cannot call everyone on the server by accident.
        "allowed_mentions": { "parse": [] },
        "attachments": [{ "id": 0, "filename": name }],
    });
    let before = format!(
        "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n{details}\r\n--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"{name}\"\r\nContent-Type: video/mp4\r\n\r\n"
    );
    let after = format!("\r\n--{BOUNDARY}--\r\n");
    let file = File::open(file)?;
    let size = file.metadata()?.len();
    let length = before.len() as u64 + size + after.len() as u64;
    let mut body = before
        .as_bytes()
        .chain(file.take(size))
        .chain(after.as_bytes());
    let answer = send(
        Request {
            method: "POST",
            url: &format!("{}?wait=true", webhook.0),
            headers: vec![(
                "Content-Type",
                format!("multipart/form-data; boundary={BOUNDARY}"),
            )],
            body: &mut body,
            length,
        },
        |sent| progress(sent as f32 / length as f32),
    )?;
    if (200..300).contains(&answer.status) {
        return Ok(());
    }
    let details: Value = serde_json::from_slice(&answer.body).unwrap_or_default();
    let code = details["code"].as_u64();
    Err(refused(match (answer.status, code) {
        (413, _) | (_, Some(40005)) => {
            "the file is too large for this Discord server. Choose a smaller limit".into()
        }
        (401 | 403 | 404, _) => {
            "Discord does not know this webhook any more. It may have been deleted".into()
        }
        (429, _) => match details["retry_after"].as_f64() {
            Some(wait) => format!(
                "Discord is busy. Try again in {:.0} s",
                wait.ceil().max(1.0)
            ),
            None => "Discord is busy. Try again soon".into(),
        },
        (status, _) => match details["message"].as_str() {
            Some(message) => format!("Discord refused it: {message}"),
            None => format!("Discord answered with error {status}"),
        },
    }))
}

/// Quotes and the like would break the message that carries the file.
fn safe_name(file: &Path) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    name.chars()
        .map(|c| match c {
            '"' | '\\' | '%' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{answer, serve};

    #[test]
    fn only_webhooks_are_accepted() {
        let token = "abcDEF123_-abcDEF123_-abc";
        let good = format!(" https://canary.discord.com/api/webhooks/123456789/{token}\n");
        assert_eq!(
            Webhook::parse(&good).unwrap().address(),
            format!("https://discord.com/api/webhooks/123456789/{token}")
        );
        for bad in [
            format!("http://discord.com/api/webhooks/123456789/{token}"),
            format!("https://discord.com.example.org/api/webhooks/123456789/{token}"),
            format!("https://example.org/api/webhooks/123456789/{token}"),
            format!("https://discord.com/api/webhooks/123456789/{token}/../x"),
            format!("https://discord.com/api/webhooks/123456789/{token}?x=1"),
            format!("https://discord.com/api/webhooks/abc/{token}"),
            "https://discord.com/channels/1/2".into(),
            String::new(),
        ] {
            assert!(Webhook::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn clips_are_posted_and_refusals_explained() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Bö%ss.mp4");
        std::fs::write(&file, vec![9u8; 100_000]).unwrap();
        let (url, server) = serve(vec![
            answer("200 OK", "", "{\"id\":\"1\"}"),
            answer("413 Too Large", "", "{\"code\":40005}"),
            answer("404 Not Found", "", "{\"code\":10015}"),
            answer("429 Slow", "", "{\"retry_after\":2.4}"),
        ]);
        let webhook = Webhook(url + "/hook");
        let mut last = 0.0;
        let go = |last: &mut f32| {
            post(&webhook, " Hi @everyone \"x\" ", &file, |p| {
                *last = p;
                ControlFlow::Continue(())
            })
        };
        go(&mut last).unwrap();
        assert_eq!(last, 1.0);
        for part in ["too large", "deleted", "in 3 s"] {
            let problem = go(&mut last).unwrap_err().to_string();
            assert!(problem.contains(part), "{problem}");
        }
        let request = &server.join().unwrap()[0];
        let text = String::from_utf8_lossy(request);
        assert!(text.starts_with("POST /hook?wait=true HTTP/1.1\r\n"));
        assert!(text.contains("\"allowed_mentions\":{\"parse\":[]}"));
        assert!(text.contains("Hi @everyone \\\"x\\\"\""));
        assert!(text.contains("name=\"files[0]\"; filename=\"Bö_ss.mp4\""));
        assert!(text.ends_with(&format!("--{BOUNDARY}--\r\n")));
        assert_eq!(request.iter().filter(|b| **b == 9).count(), 100_000);
    }

    #[test]
    fn an_upload_can_be_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mp4");
        std::fs::write(&file, vec![9u8; 1_000_000]).unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let webhook = Webhook(format!("http://{}/x", listener.local_addr().unwrap()));
        let result = post(&webhook, "", &file, |_| ControlFlow::Break(()));
        assert!(matches!(result, Err(PublishError::Cancelled)));
    }
}
