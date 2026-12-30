//! What YouTube and Google Drive have in common: signing in, and uploading in
//! pieces. Google only lets registered apps do that, so the user registers one
//! of their own and enters its ID.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::ControlFlow;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use slipstream_net::{Answer, NetError, Request, send};

use crate::sign_in::Receiver;
use crate::{PublishError, form, post_form, refused};

/// Must be a multiple of 256 KiB. A lost connection costs at most this much.
pub(crate) const PIECE: u64 = 16 << 20;
const MOST_RETRIES: u32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Service {
    /// Also of accounts stored before there was a choice.
    #[default]
    YouTube,
    Drive,
}

impl Service {
    pub fn name(self) -> &'static str {
        match self {
            Self::YouTube => "YouTube",
            Self::Drive => "Google Drive",
        }
    }

    /// The least that will do. YouTube: uploading, but not seeing or changing
    /// anything else. Drive: only files that this app has made.
    fn scope(self) -> &'static str {
        match self {
            Self::YouTube => "https://www.googleapis.com/auth/youtube.upload",
            Self::Drive => "https://www.googleapis.com/auth/drive.file",
        }
    }
}

pub(crate) struct Sites {
    allow: String,
    token: String,
    revoke: String,
    pub api: String,
}

impl Default for Sites {
    fn default() -> Self {
        Self {
            allow: "https://accounts.google.com/o/oauth2/v2/auth".into(),
            token: "https://oauth2.googleapis.com/token".into(),
            revoke: "https://oauth2.googleapis.com/revoke".into(),
            api: "https://www.googleapis.com".into(),
        }
    }
}

/// Access to one account. A secret.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    client_id: String,
    client_secret: String,
    refresh_token: String,
    #[serde(default)]
    service: Service,
}

impl Account {
    /// The app's ID and secret, to connect another service with.
    pub fn app(&self) -> (&str, &str) {
        (&self.client_id, &self.client_secret)
    }

    /// Whether both belong to one Google project, whose number their IDs begin
    /// with.
    pub fn shares_project(&self, other: &Self) -> bool {
        let project = |a: &Self| a.client_id.split('-').next().map(str::to_owned);
        project(self) == project(other)
    }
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
    service: Service,
    client_id: &str,
    client_secret: &str,
    open: impl FnOnce(&str) -> std::io::Result<()>,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<Account, PublishError> {
    connect_at(
        &Sites::default(),
        service,
        client_id,
        client_secret,
        open,
        is_cancelled,
    )
}

fn connect_at(
    sites: &Sites,
    service: Service,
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
        ("scope", service.scope()),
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
            service,
        }),
        _ => Err(token_problem(service, status, &answer)),
    }
}

/// Gives up access, as far as Google can be reached. This ends the access of all
/// accounts for which [`Account::shares_project`] is true.
pub fn disconnect(account: &Account) {
    let fields = [("token", account.refresh_token.as_str())];
    let _ = post_form(&Sites::default().revoke, &fields);
}

fn token_problem(service: Service, status: u32, answer: &Value) -> PublishError {
    match answer["error"].as_str() {
        Some("invalid_grant") => PublishError::SignInAgain(service),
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

/// Announces a video, and gets an address to send it to.
pub(crate) fn begin_upload(
    url: &str,
    access: &str,
    body: &str,
    size: u64,
    problem: fn(u32, &[u8]) -> PublishError,
) -> Result<String, PublishError> {
    let answer = send(
        Request {
            method: "POST",
            url,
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

/// The pause before trying again for the nth time.
pub(crate) fn wait_longer(n: u32) {
    std::thread::sleep(Duration::from_secs(1 << n));
}

/// Sends a file to the address from [`begin_upload`]. Returns the last answer.
pub(crate) fn send_file(
    session: &str,
    file: &mut File,
    size: u64,
    mut progress: impl FnMut(f32) -> ControlFlow<()>,
    pause: impl Fn(u32),
    problem: fn(u32, &[u8]) -> PublishError,
) -> Result<Vec<u8>, PublishError> {
    let mut at = 0;
    let mut retries = 0;
    let mut is_unsure = false;
    loop {
        let result = if is_unsure {
            // Asks how much has arrived.
            send(
                Request {
                    method: "PUT",
                    url: session,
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
                    url: session,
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
                return Ok(answer.body);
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

pub(crate) fn access_token(sites: &Sites, account: &Account) -> Result<String, PublishError> {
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
        _ => Err(token_problem(account.service, status, &answer)),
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
pub(crate) mod tests {
    use super::*;
    use crate::tests::{answer, serve};

    pub fn account(service: Service) -> Account {
        Account {
            client_id: "id".into(),
            client_secret: "secret".into(),
            refresh_token: "refresh".into(),
            service,
        }
    }

    pub fn sites(url: &str) -> Sites {
        Sites {
            allow: format!("{url}/allow"),
            token: format!("{url}/token"),
            revoke: format!("{url}/revoke"),
            api: url.into(),
        }
    }

    #[test]
    fn accounts_know_their_service_and_project() {
        // As stored by 0.3.0.
        let old = "{\"client_id\":\"12-a.x\",\"client_secret\":\"\",\"refresh_token\":\"r\"}";
        let old: Account = serde_json::from_str(old).unwrap();
        assert_eq!(old.service, Service::YouTube);
        let with = |id: &str| Account {
            client_id: id.into(),
            ..account(Service::Drive)
        };
        assert!(old.shares_project(&with("12-b.x")));
        assert!(!old.shares_project(&with("123-a.x")));
        assert!(Service::Drive.scope().ends_with("/drive.file"));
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
        let account =
            connect_at(&sites(&url), Service::YouTube, "id", "", browser, &|| false).unwrap();
        assert_eq!(account.refresh_token, "r");
        let asked = String::from_utf8(server.join().unwrap().remove(0)).unwrap();
        assert!(asked.contains("code=C&code_verifier=") && !asked.contains("client_secret"));
    }

    /// Like `serve`, for answers that contain the server's own address.
    pub fn serve_with(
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
}
