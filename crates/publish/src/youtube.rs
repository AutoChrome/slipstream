//! Uploads to YouTube. Google only lets registered apps do that, so the user
//! registers one of their own and enters its ID.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use slipstream_net::{Answer, NetError, Request, send};

use crate::sign_in::Receiver;
use crate::{PublishError, escape, form, post_form, refused};

pub const MOST_TITLE: usize = 100;
pub const MOST_DESCRIPTION: usize = 4_900;
/// All that is asked for: uploading, but not seeing or changing anything else.
const SCOPE: &str = "https://www.googleapis.com/auth/youtube.upload";
/// Must be a multiple of 256 KiB. A lost connection costs at most this much.
const PIECE: u64 = 16 << 20;
const MOST_RETRIES: u32 = 6;

struct Sites {
    allow: String,
    token: String,
    revoke: String,
    upload: String,
}

impl Default for Sites {
    fn default() -> Self {
        Self {
            allow: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            upload: "https://www.googleapis.com/upload/youtube/v3/videos".into(),
        }
    }
}

/// Access to one account. A secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    client_id: String,
    client_secret: String,
    refresh_token: String,
}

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

/// Whether it looks like the ID of a registered app.
pub fn is_client_id(text: &str) -> bool {
    text.strip_suffix(".apps.googleusercontent.com")
        .is_some_and(|start| {
            !start.is_empty()
                && start
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

/// Asks for access. `open` shows a page in the user's own browser, so their
/// password never comes near Slipstream.
pub fn connect(
    client_id: &str,
    client_secret: &str,
    open: impl FnOnce(&str) -> std::io::Result<()>,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Account, PublishError> {
    connect_at(
        &Sites::default(),
        client_id,
        client_secret,
        open,
        is_cancelled,
    )
}

fn connect_at(
    sites: &Sites,
    client_id: &str,
    client_secret: &str,
    open: impl FnOnce(&str) -> std::io::Result<()>,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Account, PublishError> {
    let receiver = Receiver::new()?;
    // Only who asked can use the answer, even if someone else sees it.
    let (verifier, state) = (random_text()?, random_text()?);
    let challenge = base64(&Sha256::digest(verifier.as_bytes()));
    let question = form(&[
        ("client_id", client_id),
        ("redirect_uri", &receiver.address),
        ("response_type", "code"),
        ("scope", SCOPE),
        ("code_challenge", &challenge),
        ("code_challenge_method", "S256"),
        ("state", &state),
        ("access_type", "offline"),
        ("prompt", "consent"),
    ]);
    open(&format!("{}?{question}", sites.allow))?;
    let address = receiver.address.clone();
    let code = receiver.code(&state, is_cancelled)?;
    let mut fields = vec![
        ("client_id", client_id),
        ("code", &code),
        ("code_verifier", &verifier),
        ("grant_type", "authorization_code"),
        ("redirect_uri", &address),
    ];
    if !client_secret.is_empty() {
        fields.push(("client_secret", client_secret));
    }
    let (status, answer) = post_form(&sites.token, &fields)?;
    match answer["refresh_token"].as_str() {
        Some(token) if status == 200 => Ok(Account {
            client_id: client_id.into(),
            client_secret: client_secret.into(),
            refresh_token: token.into(),
        }),
        _ => Err(token_problem(status, &answer)),
    }
}

/// Gives up access, as far as Google can be reached.
pub fn disconnect(account: &Account) {
    let fields = [("token", account.refresh_token.as_str())];
    let _ = post_form(&Sites::default().revoke, &fields);
}

fn token_problem(status: u32, answer: &Value) -> PublishError {
    match answer["error"].as_str() {
        Some("invalid_grant") => PublishError::SignInAgain,
        Some("invalid_client") => {
            refused("Google does not know this client ID, or the secret is wrong")
        }
        Some(error) => {
            let details = answer["error_description"].as_str().unwrap_or(error);
            refused(format!("Google refused it: {details}"))
        }
        None => refused(format!("Google answered with error {status}")),
    }
}

/// Uploads a video.
pub fn upload(
    account: &Account,
    details: &Details,
    file: &Path,
    progress: impl FnMut(f32) -> ControlFlow<()>,
) -> Result<Uploaded, PublishError> {
    let pause = |n| std::thread::sleep(Duration::from_secs(1u64 << n));
    upload_at(&Sites::default(), account, details, file, progress, pause)
}

fn upload_at(
    sites: &Sites,
    account: &Account,
    details: &Details,
    file: &Path,
    mut progress: impl FnMut(f32) -> ControlFlow<()>,
    pause: impl Fn(u32),
) -> Result<Uploaded, PublishError> {
    let mut file = File::open(file)?;
    let size = file.metadata()?.len();
    let access = access_token(sites, account)?;
    let session = begin(sites, &access, details, size)?;

    let mut at = 0;
    let mut retries = 0;
    let mut is_unsure = false;
    loop {
        let result = if is_unsure {
            // Asks how much has arrived.
            send(
                Request {
                    method: "PUT",
                    url: &session,
                    headers: vec![("Content-Range", format!("bytes */{size}"))],
                    body: &mut std::io::empty(),
                    length: 0,
                },
                |_| ControlFlow::Continue(()),
            )
        } else {
            let length = PIECE.min(size - at);
            file.seek(SeekFrom::Start(at))?;
            send(
                Request {
                    method: "PUT",
                    url: &session,
                    headers: vec![
                        ("Content-Type", "video/mp4".into()),
                        (
                            "Content-Range",
                            format!("bytes {at}-{}/{size}", at + length - 1),
                        ),
                    ],
                    body: &mut file.by_ref().take(length),
                    length,
                },
                |sent| progress((at + sent) as f32 / size as f32),
            )
        };
        match result {
            Ok(answer) if matches!(answer.status, 200 | 201) => {
                return finished(&answer.body, details);
            }
            Ok(answer) if answer.status == 308 => {
                let new = received(&answer);
                if new > at {
                    retries = 0;
                }
                at = new.min(size.saturating_sub(1));
                is_unsure = false;
            }
            Ok(answer) if !matches!(answer.status, 500..=599) => {
                return Err(problem(answer.status, &answer.body));
            }
            Err(e @ (NetError::Cancelled | NetError::File(_))) => return Err(e.into()),
            // Trouble on the way or at YouTube, which may pass.
            Ok(_) | Err(_) if retries < MOST_RETRIES => {
                pause(retries);
                retries += 1;
                is_unsure = true;
                if progress(at as f32 / size as f32).is_break() {
                    return Err(PublishError::Cancelled);
                }
            }
            Ok(answer) => return Err(problem(answer.status, &answer.body)),
            Err(e) => return Err(e.into()),
        }
    }
}

/// Bytes that have arrived, from the answer to a piece.
fn received(answer: &Answer) -> u64 {
    let range = answer.header("Range");
    let last = range.and_then(|r| r.rsplit_once('-')?.1.trim().parse::<u64>().ok());
    last.map_or(0, |last| last + 1)
}

fn access_token(sites: &Sites, account: &Account) -> Result<String, PublishError> {
    let mut fields = vec![
        ("client_id", account.client_id.as_str()),
        ("refresh_token", &account.refresh_token),
        ("grant_type", "refresh_token"),
    ];
    if !account.client_secret.is_empty() {
        fields.push(("client_secret", &account.client_secret));
    }
    let (status, answer) = post_form(&sites.token, &fields)?;
    match answer["access_token"].as_str() {
        Some(token) if status == 200 => Ok(token.into()),
        _ => Err(token_problem(status, &answer)),
    }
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
        "{}?uploadType=resumable&part={}",
        sites.upload,
        escape("snippet,status")
    );
    let answer = send(
        Request {
            method: "POST",
            url: &url,
            headers: vec![
                ("Authorization", format!("Bearer {access}")),
                ("Content-Type", "application/json; charset=UTF-8".into()),
                ("X-Upload-Content-Length", size.to_string()),
                ("X-Upload-Content-Type", "video/mp4".into()),
            ],
            body: &mut body.as_bytes(),
            length: body.len() as u64,
        },
        |_| ControlFlow::Continue(()),
    )?;
    match answer.header("Location") {
        Some(session) if answer.status == 200 => Ok(session),
        _ => Err(problem(answer.status, &answer.body)),
    }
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
        _ if status == 401 => PublishError::SignInAgain,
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

/// 43 characters that cannot be guessed.
fn random_text() -> Result<String, PublishError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| refused("Windows gave no random numbers"))?;
    Ok(base64(&bytes))
}

/// The kind for web addresses, without padding.
fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::new();
    for part in bytes.chunks(3) {
        let n = (0..3).fold(0, |n, i| {
            n << 8 | usize::from(part.get(i).copied().unwrap_or(0))
        });
        for i in 0..=part.len() {
            out.push(LETTERS[n >> (18 - 6 * i) & 63].into());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::{answer, serve};
    use std::cell::Cell;

    fn account() -> Account {
        Account {
            client_id: "id".into(),
            client_secret: "secret".into(),
            refresh_token: "refresh".into(),
        }
    }

    fn sites(url: &str) -> Sites {
        Sites {
            allow: format!("{url}/allow"),
            token: format!("{url}/token"),
            revoke: format!("{url}/revoke"),
            upload: format!("{url}/upload"),
        }
    }

    fn details(audience: Audience) -> Details {
        Details {
            title: " My <best> fight ".into(),
            description: "Line\nTwo".into(),
            audience,
            for_children: false,
        }
    }

    #[test]
    fn challenges_follow_the_standard() {
        // The example from RFC 7636.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        let challenge = base64(&Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        assert_eq!(random_text().unwrap().len(), 43);
        assert!(is_client_id("123-abc.apps.googleusercontent.com"));
        assert!(!is_client_id("123/abc.apps.googleusercontent.com"));
        assert!(!is_client_id("someone@example.org"));
    }

    #[test]
    fn an_account_is_connected() {
        let token = "{\"access_token\":\"a\",\"refresh_token\":\"r\"}";
        let (url, server) = serve(vec![answer("200 OK", "", token)]);
        let browser = |page: &str| {
            let field = |name: &str| {
                let start = page.find(&format!("{name}=")).unwrap() + name.len() + 1;
                let end = page[start..].find('&').map_or(page.len(), |n| start + n);
                crate::unescape(&page[start..end]).unwrap()
            };
            assert!(field("scope").ends_with("/youtube.upload"));
            let (back, state) = (field("redirect_uri"), field("state"));
            std::thread::spawn(move || {
                slipstream_net::fetch(&format!("{back}/?code=C&state={state}"), 9999, |_| {})
            });
            Ok(())
        };
        let account = connect_at(&sites(&url), "id", "", browser, &|| false).unwrap();
        assert_eq!(account.refresh_token, "r");
        let asked = String::from_utf8(server.join().unwrap().remove(0)).unwrap();
        assert!(asked.contains("code=C&code_verifier=") && !asked.contains("client_secret"));
    }

    #[test]
    fn uploads_survive_a_lost_piece() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mp4");
        let size = PIECE + 1000;
        std::fs::write(&file, vec![1; size as usize]).unwrap();
        let (url, server) = serve_with(|url| {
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
            &account(),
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

    /// Like `serve`, for answers that contain the server's own address.
    fn serve_with(
        answers: impl Fn(&str) -> Vec<String>,
    ) -> (String, std::thread::JoinHandle<Vec<Vec<u8>>>) {
        let count = answers("").len();
        let (sender, receiver) = std::sync::mpsc::channel::<String>();
        let (url, server) = crate::tests::serve_later(count, receiver);
        for answer in answers(&url) {
            sender.send(answer).unwrap();
        }
        (url, server)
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
            let result = upload_at(&sites(&url), &account(), &details, &file, on, |_| {});
            server.join().unwrap();
            result.unwrap_err()
        };
        let expired = answer("400 Bad", "", "{\"error\":\"invalid_grant\"}");
        assert!(matches!(go(vec![expired]), PublishError::SignInAgain));
        let quota = "{\"error\":{\"message\":\"m\",\"errors\":[{\"reason\":\"quotaExceeded\"}]}}";
        let answers = vec![
            answer("200 OK", "", "{\"access_token\":\"A\"}"),
            answer("403 No", "", quota),
        ];
        assert!(go(answers).to_string().contains("used up"));
    }
}
