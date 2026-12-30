//! Uploads to Google Drive, into a folder of its own.

use std::fs::File;
use std::ops::ControlFlow;
use std::path::Path;

use serde_json::{Value, json};
use slipstream_net::{Request, send};

use crate::google::{Account, Service, Sites, access_token, begin_upload, send_file, wait_longer};
use crate::{PublishError, escape, refused};

pub const MOST_NAME: usize = 120;
const FOLDER: &str = "Slipstream";
const FOLDER_KIND: &str = "application/vnd.google-apps.folder";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Details {
    /// Without an extension.
    pub name: String,
    /// Lets everybody who has the link watch it.
    pub is_shared: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Uploaded {
    pub link: String,
    /// Why others cannot open it, although that was asked for.
    pub not_shared: Option<String>,
}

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
    let folder = folder(sites, &access)?;
    let body = json!({
        "name": format!("{}.mp4", details.name.trim()),
        "mimeType": "video/mp4",
        "parents": [folder],
    });
    // Companies can make new files visible to all their staff.
    let url = format!(
        "{}/upload/drive/v3/files?uploadType=resumable&ignoreDefaultVisibility=true",
        sites.api
    );
    let session = begin_upload(&url, &access, &body.to_string(), size, problem)?;
    let answer = send_file(&session, &mut file, size, progress, pause, problem)?;
    let id = id(&serde_json::from_slice(&answer).unwrap_or_default())
        .ok_or_else(|| refused("Google Drive did not say where the clip is"))?;
    // The clip is there by now, so this must not look like a failed upload.
    let shared = match details.is_shared {
        true => share(sites, account, &id),
        false => Ok(()),
    };
    Ok(Uploaded {
        link: format!("https://drive.google.com/file/d/{id}/view"),
        not_shared: shared.err().map(|e| e.to_string()),
    })
}

fn share(sites: &Sites, account: &Account, id: &str) -> Result<(), PublishError> {
    // The first one may have run out during a long upload.
    let access = access_token(sites, account)?;
    let url = format!("{}/drive/v3/files/{id}/permissions", sites.api);
    let body = json!({ "type": "anyone", "role": "reader" });
    ask(&access, "POST", &url, Some(&body)).map(drop)
}

/// The folder for clips, which is made if there is none. Only those that this
/// app has made can be seen.
fn folder(sites: &Sites, access: &str) -> Result<String, PublishError> {
    let files = format!("{}/drive/v3/files", sites.api);
    let wanted = format!("name = '{FOLDER}' and mimeType = '{FOLDER_KIND}' and trashed = false");
    let url = format!("{files}?pageSize=1&q={}", escape(&wanted));
    let found = ask(access, "GET", &url, None)?;
    if let Some(id) = id(&found["files"][0]) {
        return Ok(id);
    }
    let body = json!({ "name": FOLDER, "mimeType": FOLDER_KIND });
    let made = ask(access, "POST", &files, Some(&body))?;
    id(&made).ok_or_else(|| refused("Google Drive did not make a folder"))
}

fn id(file: &Value) -> Option<String> {
    let id = file["id"].as_str()?;
    let is_plain = |b: u8| b.is_ascii_alphanumeric() || b"-_".contains(&b);
    (!id.is_empty() && id.bytes().all(is_plain)).then(|| id.into())
}

fn ask(
    access: &str,
    method: &'static str,
    url: &str,
    body: Option<&Value>,
) -> Result<Value, PublishError> {
    let mut headers = vec![("Authorization", format!("Bearer {access}"))];
    let body = body.map(Value::to_string).unwrap_or_default();
    if !body.is_empty() {
        headers.push(("Content-Type", "application/json; charset=UTF-8".into()));
    }
    let answer = send(
        Request {
            method,
            url,
            headers,
            body: &mut body.as_bytes(),
            length: body.len() as u64,
        },
        |_| ControlFlow::Continue(()),
    )?;
    match answer.status {
        200..=299 => Ok(serde_json::from_slice(&answer.body).unwrap_or_default()),
        status => Err(problem(status, &answer.body)),
    }
}

fn problem(status: u32, body: &[u8]) -> PublishError {
    let answer: Value = serde_json::from_slice(body).unwrap_or_default();
    let error = &answer["error"];
    match error["errors"][0]["reason"].as_str() {
        _ if status == 401 => PublishError::SignInAgain(Service::Drive),
        Some("storageQuotaExceeded") => refused("your Google Drive is full"),
        Some("rateLimitExceeded" | "userRateLimitExceeded") => {
            refused("Google Drive is getting too many requests. Try again in a few minutes")
        }
        Some("accessNotConfigured") => {
            refused("the Google Drive API is not turned on in your Google project")
        }
        _ => match error["message"].as_str() {
            Some(message) => refused(format!("Google Drive refused it: {message}")),
            None => refused(format!("Google Drive answered with error {status}")),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::google::tests::{account, serve_with, sites};
    use crate::tests::answer;

    fn go(
        is_shared: bool,
        answers: impl Fn(&str) -> Vec<String>,
    ) -> (Result<Uploaded, PublishError>, Vec<String>) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.mp4");
        std::fs::write(&file, "film").unwrap();
        let (url, server) = serve_with(answers);
        let details = Details {
            name: " Best \"fight\" ".into(),
            is_shared,
        };
        let on = |_| ControlFlow::Continue(());
        let account = account(Service::Drive);
        let result = upload_at(&sites(&url), &account, &details, &file, on, |_| {});
        let asked = server.join().unwrap();
        let text = |r: Vec<u8>| String::from_utf8(r).unwrap();
        (result, asked.into_iter().map(text).collect())
    }

    fn token() -> String {
        answer("200 OK", "", "{\"access_token\":\"A\"}")
    }

    fn session(url: &str) -> String {
        answer("200 OK", &format!("Location: {url}/session\r\n"), "")
    }

    #[test]
    fn clips_stay_private_unless_asked() {
        let (result, asked) = go(false, |url| {
            vec![
                token(),
                answer("200 OK", "", "{\"files\":[{\"id\":\"F1\"}]}"),
                session(url),
                answer("200 OK", "", "{\"id\":\"c-1_\"}"),
            ]
        });
        let expected = Uploaded {
            link: "https://drive.google.com/file/d/c-1_/view".into(),
            not_shared: None,
        };
        assert_eq!(result.unwrap(), expected);
        assert!(asked[1].starts_with("GET /drive/v3/files?") && asked[1].contains("Bearer A"));
        assert!(asked[2].starts_with("POST /upload/drive/v3/files?uploadType=resumable"));
        assert!(asked[2].contains("ignoreDefaultVisibility=true"));
        assert!(asked[2].contains("\"parents\":[\"F1\"]"));
        assert!(asked[2].contains(r#""name":"Best \"fight\".mp4""#));
        assert!(asked[3].ends_with("film"));
    }

    #[test]
    fn a_folder_is_made_and_clips_are_shared() {
        let answers = |permission: String| {
            move |url: &str| {
                vec![
                    token(),
                    answer("200 OK", "", "{\"files\":[]}"),
                    answer("200 OK", "", "{\"id\":\"F2\"}"),
                    session(url),
                    answer("200 OK", "", "{\"id\":\"c2\"}"),
                    token(),
                    permission.clone(),
                ]
            }
        };
        let (result, asked) = go(true, answers(answer("200 OK", "", "{}")));
        assert_eq!(result.unwrap().not_shared, None);
        assert!(asked[2].contains(FOLDER_KIND) && asked[3].contains("[\"F2\"]"));
        assert!(asked[6].starts_with("POST /drive/v3/files/c2/permissions"));
        assert!(asked[6].contains("\"anyone\"") && asked[6].contains("\"reader\""));

        // The clip is there even if sharing it is not allowed.
        let no = "{\"error\":{\"message\":\"ACL change not allowed\"}}";
        let (result, _) = go(true, answers(answer("400 Bad", "", no)));
        assert!(result.unwrap().not_shared.unwrap().contains("ACL change"));
    }

    #[test]
    fn problems_are_explained() {
        let full = "{\"error\":{\"errors\":[{\"reason\":\"storageQuotaExceeded\"}]}}";
        let (result, _) = go(false, |_| {
            vec![
                token(),
                answer("200 OK", "", "{\"files\":[{\"id\":\"F1\"}]}"),
                answer("403 No", "", full),
            ]
        });
        assert!(result.unwrap_err().to_string().contains("full"));
        let (result, _) = go(false, |_| vec![token(), answer("401 No", "", "")]);
        assert!(matches!(
            result,
            Err(PublishError::SignInAgain(Service::Drive))
        ));
    }
}
