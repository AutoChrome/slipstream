//! Uploads to YouTube.

use std::fs::File;
use std::ops::ControlFlow;
use std::path::Path;

use serde_json::{Value, json};

use crate::google::{Account, Service, Sites, access_token, begin_upload, send_file, wait_longer};
use crate::{PublishError, escape, refused};

pub const MOST_TITLE: usize = 100;
pub const MOST_DESCRIPTION: usize = 4_900;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Audience {
    #[default]
    Private,
    Unlisted,
    Public,
}

impl Audience {
    pub const ALL: [Self; 3] = [Self::Private, Self::Unlisted, Self::Public];

    fn word(self) -> &'static str {
        match self {
            Self::Private => "private",
            Self::Unlisted => "unlisted",
            Self::Public => "public",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    pub title: String,
    pub description: String,
    pub audience: Audience,
    /// The law in some countries wants this to be stated.
    pub for_children: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Uploaded {
    pub link: String,
    /// YouTube made it private although something else was asked for.
    pub was_made_private: bool,
}

/// Uploads a video.
pub fn upload(
    account: &Account,
    details: &Details,
    file: &Path,
    progress: impl FnMut(f32) -> ControlFlow<()>,
) -> Result<Uploaded, PublishError> {
    let sites = Sites::default();
    upload_at(&sites, account, details, file, progress, wait_longer)
}

fn upload_at(
    sites: &Sites,
    account: &Account,
    details: &Details,
    file: &Path,
    progress: impl FnMut(f32) -> ControlFlow<()>,
    pause: impl Fn(u32),
) -> Result<Uploaded, PublishError> {
    let mut file = File::open(file)?;
    let size = file.metadata()?.len();
    let access = access_token(sites, account)?;
    let session = begin(sites, &access, details, size)?;
    let answer = send_file(&session, &mut file, size, progress, pause, problem)?;
    finished(&answer, details)
}

/// Announces the video, and gets an address to send it to.
fn begin(
    sites: &Sites,
    access: &str,
    details: &Details,
    size: u64,
) -> Result<String, PublishError> {
    let clean = |text: &str, most: usize| -> String {
        // YouTube refuses angle brackets.
        let text = text.trim().replace(['<', '>'], "");
        let mut end = text.len().min(most);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text[..end].into()
    };
    let body = json!({
        "snippet": {
            "title": clean(&details.title, MOST_TITLE),
            "description": clean(&details.description, MOST_DESCRIPTION),
            // Gaming.
            "categoryId": "20",
        },
        "status": {
            "privacyStatus": details.audience.word(),
            "selfDeclaredMadeForKids": details.for_children,
        },
    })
    .to_string();
    let url = format!(
        "{}/upload/youtube/v3/videos?uploadType=resumable&part={}",
        sites.api,
        escape("snippet,status")
    );
    begin_upload(&url, access, &body, size, problem)
}

fn finished(body: &[u8], details: &Details) -> Result<Uploaded, PublishError> {
    let answer: Value = serde_json::from_slice(body).unwrap_or_default();
    let id = answer["id"].as_str().unwrap_or_default();
    let is_id = !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b));
    if !is_id {
        return Err(refused("YouTube did not say where the video is"));
    }
    let is_private = answer["status"]["privacyStatus"].as_str() == Some("private");
    Ok(Uploaded {
        link: format!("https://youtu.be/{id}"),
        was_made_private: is_private && details.audience != Audience::Private,
    })
}

fn problem(status: u32, body: &[u8]) -> PublishError {
    let answer: Value = serde_json::from_slice(body).unwrap_or_default();
    let error = &answer["error"];
    match error["errors"][0]["reason"].as_str() {
        _ if status == 401 => PublishError::SignInAgain(Service::YouTube),
        Some("quotaExceeded" | "rateLimitExceeded") => {
            refused("your Google project has used up its uploads for today")
        }
        Some("uploadLimitExceeded") => {
            refused("YouTube allows no more uploads to this channel today")
        }
        Some("youtubeSignupRequired") => refused("this Google account has no YouTube channel yet"),
        Some("accessNotConfigured") => {
            refused("the YouTube Data API is not turned on in your Google project")
        }
        _ => match error["message"].as_str() {
            Some(message) => refused(format!("YouTube refused it: {message}")),
            None => refused(format!("YouTube answered with error {status}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google;
    use crate::google::PIECE;
    use crate::google::tests::{account, sites};
    use crate::tests::{answer, serve};
    use std::cell::Cell;

    fn details(audience: Audience) -> Details {
        Details {
            title: " My <best> fight ".into(),
            description: "Line\nTwo".into(),
            audience,
            for_children: false,
        }
    }

    #[test]
    fn uploads_survive_a_lost_piece() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mp4");
        let size = PIECE + 1000;
        std::fs::write(&file, vec![1; size as usize]).unwrap();
        let (url, server) = google::tests::serve_with(|url| {
            vec![
                answer("200 OK", "", "{\"access_token\":\"A\"}"),
                answer("200 OK", &format!("Location: {url}/session\r\n"), ""),
                answer("503 Busy", "", ""),
                answer("308 Go on", "Range: bytes=0-262143\r\n", ""),
                answer(
                    "308 Go on",
                    &format!("Range: bytes=0-{}\r\n", 262_143 + PIECE),
                    "",
                ),
                answer(
                    "201 Made",
                    "",
                    "{\"id\":\"ab_-1\",\"status\":{\"privacyStatus\":\"private\"}}",
                ),
            ]
        });
        let pauses = Cell::new(0);
        let mut last = 0.0;
        let result = upload_at(
            &sites(&url),
            &account(Service::YouTube),
            &details(Audience::Public),
            &file,
            |p| {
                last = p;
                ControlFlow::Continue(())
            },
            |_| pauses.set(pauses.get() + 1),
        );
        let requests = server.join().unwrap();
        let head = |n: usize| {
            let request: &[u8] = &requests[n];
            let end = request.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
            String::from_utf8(request[..end].to_vec()).unwrap()
        };
        assert!(head(1).contains("Authorization: Bearer A"));
        let body = String::from_utf8_lossy(&requests[1]).into_owned();
        assert!(body.contains("\"title\":\"My best fight\"") && body.contains("\"public\""));
        assert!(head(2).contains(&format!("Content-Range: bytes 0-{}/{size}", PIECE - 1)));
        assert!(head(3).contains(&format!("Content-Range: bytes */{size}")));
        assert!(head(4).contains("Content-Range: bytes 262144-"));
        // Such as the last byte again, if everything seems to have arrived.
        assert!(head(5).contains(&format!("-{}/{size}", size - 1)));
        assert_eq!((pauses.get(), last), (1, 1.0));
        let uploaded = result.unwrap();
        assert_eq!(uploaded.link, "https://youtu.be/ab_-1");
        assert!(uploaded.was_made_private);
    }

    #[test]
    fn problems_are_explained() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mp4");
        std::fs::write(&file, "x").unwrap();
        let go = |answers| {
            let (url, server) = serve(answers);
            let on = |_| ControlFlow::Continue(());
            let details = details(Audience::Private);
            let result = upload_at(
                &sites(&url),
                &account(Service::YouTube),
                &details,
                &file,
                on,
                |_| {},
            );
            server.join().unwrap();
            result.unwrap_err()
        };
        let expired = answer("400 Bad", "", "{\"error\":\"invalid_grant\"}");
        assert!(matches!(go(vec![expired]), PublishError::SignInAgain(_)));
        let quota = "{\"error\":{\"message\":\"m\",\"errors\":[{\"reason\":\"quotaExceeded\"}]}}";
        let answers = vec![
            answer("200 OK", "", "{\"access_token\":\"A\"}"),
            answer("403 No", "", quota),
        ];
        assert!(go(answers).to_string().contains("used up"));
    }
}
