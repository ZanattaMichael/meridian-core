//! Google Cloud: Cloud Asset Inventory finds the resources carrying the run
//! label, and each one is deleted through its own service's REST API by the
//! name the inventory gives it. Google Cloud has no "delete by id" of its own,
//! so the services this knows are listed in [`delete_call`]: Compute Engine
//! (every collection, since its REST paths follow the asset names) and Cloud
//! Storage buckets. Any other type is `failed: no delete for <type>`. A
//! Compute delete answers an operation, which is followed until it is `DONE`;
//! one still running at the deadline is `pending`, not `destroyed`.
//!
//! The credential is the one the job's environment already holds
//! ([decision 0029]), read in this order:
//!
//! - `GOOGLE_OAUTH_ACCESS_TOKEN`: an access token made by the job, such as
//!   `google-github-actions/auth` with `token_format: access_token`.
//! - `GOOGLE_APPLICATION_CREDENTIALS`, naming a credential file of one of two
//!   kinds: `external_account` (workload identity federation: the subject
//!   token the file points at is exchanged at Google's STS, then for a service
//!   account's token when the file names one to impersonate), or
//!   `service_account` (a key: a JWT signed with it is exchanged for a token).
//!
//! The project is `--project`, else `GOOGLE_CLOUD_PROJECT`, else
//! `CLOUDSDK_CORE_PROJECT`, else the key file's `project_id`.
//!
//! [decision 0029]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0029-a-cloud-credential-reaches-a-tool-in-its-environment.md

use std::cell::RefCell;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Value};

use super::azure::{encode, first_line};
use super::http;
use super::{due, tags_to_found, Found, Note, Provider, SweptTag, TagOutcome};
use meridian_sdk::infra::LAB_TAG_RUN;

/// The scope every token is asked for.
const SCOPE: &str = "https://www.googleapis.com/auth/cloud-platform";
/// How long a signed assertion is good for, in seconds (Google's most).
const ASSERTION_LIFETIME: u64 = 3600;
/// How old a minted token may grow before it is minted again: Google's last
/// an hour, and a sweep with many pending deletes can outlive one.
const TOKEN_REFRESH: Duration = Duration::from_secs(50 * 60);
/// The most pages Cloud Asset Inventory is asked for.
const MAX_PAGES: usize = 1000;
/// The tests point the client at a local server with these. The token one
/// replaces the scheme and host of every token URL a credential file names
/// (its `token_uri`, `token_url` and `service_account_impersonation_url`).
const TOKEN_ENDPOINT: &str = "MERIDIAN_LAB_GCP_TOKEN_ENDPOINT";
const ASSET_ENDPOINT: &str = "MERIDIAN_LAB_GCP_ASSET_ENDPOINT";
const COMPUTE_ENDPOINT: &str = "MERIDIAN_LAB_GCP_COMPUTE_ENDPOINT";
const STORAGE_ENDPOINT: &str = "MERIDIAN_LAB_GCP_STORAGE_ENDPOINT";

fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// How the client gets its access token.
#[derive(Clone, Debug)]
enum Credential {
    /// A token the job already made.
    Token(String),
    /// A service account key: a signed JWT is exchanged at `token_uri`.
    Key {
        email: String,
        key_id: Option<String>,
        /// The key, as PKCS #8 DER.
        pkcs8: Vec<u8>,
        token_uri: String,
    },
    /// Workload identity federation: the subject token is exchanged at
    /// `token_url`, then for the impersonated service account's token.
    External {
        audience: String,
        subject_token_type: String,
        token_url: String,
        source: SubjectSource,
        impersonation_url: Option<String>,
    },
}

/// Where an `external_account` file's subject token comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
enum SubjectSource {
    File {
        path: String,
        field: Option<String>,
    },
    Url {
        url: String,
        headers: Vec<(String, String)>,
        field: Option<String>,
    },
}

/// A Google Cloud client for one credential and the projects it asks.
pub struct Client {
    credential: Credential,
    projects: Vec<String>,
    token_endpoint: Option<String>,
    asset: String,
    compute: String,
    storage: String,
}

impl Client {
    /// The client the job's environment describes, for `projects` (the
    /// environment's own project when empty). A credential that is not set
    /// is `Skipped`; one that is set and cannot be read is `Failed`.
    pub fn from_env(projects: &[String]) -> Result<Client, Note> {
        let (credential, file_project) = if let Some(token) = variable("GOOGLE_OAUTH_ACCESS_TOKEN")
        {
            (Credential::Token(token), None)
        } else if let Some(path) = variable("GOOGLE_APPLICATION_CREDENTIALS") {
            let text = std::fs::read_to_string(&path).map_err(|e| {
                Note::Failed(format!(
                    "GOOGLE_APPLICATION_CREDENTIALS names {path}, which cannot be read: {e}"
                ))
            })?;
            credential_of(&text)
                .map_err(|why| Note::Failed(format!("the credential file {path}: {why}")))?
        } else {
            return Err(Note::Skipped(
                "GOOGLE_OAUTH_ACCESS_TOKEN and GOOGLE_APPLICATION_CREDENTIALS are unset, so Google Cloud was not asked"
                    .to_owned(),
            ));
        };
        let projects = if projects.is_empty() {
            let project = variable("GOOGLE_CLOUD_PROJECT")
                .or_else(|| variable("CLOUDSDK_CORE_PROJECT"))
                .or(file_project)
                .ok_or_else(|| {
                    Note::Skipped(
                        "GOOGLE_CLOUD_PROJECT is unset and no --project was given, so there is no project to ask"
                            .to_owned(),
                    )
                })?;
            vec![project]
        } else {
            projects.to_vec()
        };
        if let Some(bad) = projects.iter().find(|p| !is_segment(p)) {
            return Err(Note::Failed(format!(
                "{bad:?} is not a Google Cloud project id"
            )));
        }
        Ok(Client {
            credential,
            projects,
            token_endpoint: variable(TOKEN_ENDPOINT),
            asset: variable(ASSET_ENDPOINT)
                .unwrap_or_else(|| "https://cloudasset.googleapis.com".to_owned()),
            compute: variable(COMPUTE_ENDPOINT)
                .unwrap_or_else(|| "https://compute.googleapis.com".to_owned()),
            storage: variable(STORAGE_ENDPOINT)
                .unwrap_or_else(|| "https://storage.googleapis.com".to_owned()),
        })
    }

    /// An access token for every API this sweep calls.
    pub fn token(&self, agent: &ureq::Agent) -> Result<String, String> {
        match &self.credential {
            Credential::Token(token) => Ok(token.clone()),
            Credential::Key {
                email,
                key_id,
                pkcs8,
                token_uri,
            } => {
                let url = self.token_url(token_uri)?;
                let assertion = assertion(
                    email,
                    key_id.as_deref(),
                    pkcs8,
                    token_uri,
                    crate::sweep::now(),
                )?;
                let form = format!(
                    "grant_type={}&assertion={}",
                    encode("urn:ietf:params:oauth:grant-type:jwt-bearer"),
                    encode(&assertion)
                );
                let answer = post_form(agent, &url, &form, "the token endpoint")?;
                field(&answer, "access_token", "the token endpoint")
            }
            Credential::External {
                audience,
                subject_token_type,
                token_url,
                source,
                impersonation_url,
            } => {
                let subject = subject_token(agent, source)?;
                let url = self.token_url(token_url)?;
                let form = format!(
                    "grant_type={}&audience={}&scope={}&requested_token_type={}&subject_token_type={}&subject_token={}",
                    encode("urn:ietf:params:oauth:grant-type:token-exchange"),
                    encode(audience),
                    encode(SCOPE),
                    encode("urn:ietf:params:oauth:token-type:access_token"),
                    encode(subject_token_type),
                    encode(&subject),
                );
                let answer = post_form(agent, &url, &form, "Google's STS")?;
                let federated = field(&answer, "access_token", "Google's STS")?;
                let Some(impersonation_url) = impersonation_url else {
                    return Ok(federated);
                };
                let url = self.token_url(impersonation_url)?;
                let (status, text) = http::call(
                    agent,
                    "POST",
                    &url,
                    &[
                        ("content-type".to_owned(), "application/json".to_owned()),
                        ("authorization".to_owned(), format!("Bearer {federated}")),
                    ],
                    Some(&json!({ "scope": [SCOPE] }).to_string()),
                )?;
                let answer = json_answer(status, &text, "the service account impersonation")?;
                field(&answer, "accessToken", "the service account impersonation")
            }
        }
    }

    /// A token URL a credential file names, checked to be Google's own (the
    /// token goes to it), or moved to the tests' server.
    fn token_url(&self, url: &str) -> Result<String, String> {
        if let Some(endpoint) = &self.token_endpoint {
            return Ok(format!("{endpoint}{}", path_of(url)));
        }
        if is_google_url(url) {
            Ok(url.to_owned())
        } else {
            Err(format!(
                "{url} is not a googleapis.com HTTPS URL, so no credential is sent to it"
            ))
        }
    }

    /// Every resource in each project carrying the run label, and what the
    /// sweep did with it. One project's error does not hide another's
    /// resources: it is returned beside them.
    pub fn sweep(
        &self,
        runs: &[String],
        older_than: Option<Duration>,
        at: u64,
    ) -> Result<(Vec<SweptTag>, Vec<String>), String> {
        let session = Session::start(self)?;
        let mut found = Vec::new();
        let mut errors = Vec::new();
        for project in &self.projects {
            match self.find(&session, project) {
                Ok(mut more) => found.append(&mut more),
                Err(why) => errors.push(format!("{project}: {why}")),
            }
        }
        found.retain(|f| super::in_runs(&f.run_id, runs));
        super::in_delete_order(&mut found, |f| delete_rank(&f.id));
        let swept = found
            .into_iter()
            .map(|found| {
                let outcome = if due(found.expires, older_than, at) {
                    self.delete(&session, &found)
                } else {
                    TagOutcome::NotDue
                };
                SweptTag { found, outcome }
            })
            .collect();
        Ok((swept, errors))
    }

    /// Every resource in `project` carrying the run label, following the
    /// pages Cloud Asset Inventory answers with.
    fn find(&self, session: &Session, project: &str) -> Result<Vec<Found>, String> {
        let mut found = Vec::new();
        let mut page: Option<String> = None;
        let query = encode(&format!("labels.{LAB_TAG_RUN}:*"));
        for _ in 0..MAX_PAGES {
            let mut url = format!(
                "{}/v1/projects/{project}:searchAllResources?query={query}&pageSize=500",
                self.asset
            );
            if let Some(page) = &page {
                url.push_str(&format!("&pageToken={}", encode(page)));
            }
            let (status, text) = session.call("GET", &url)?;
            let answer = json_answer(status, &text, "Cloud Asset Inventory")?;
            found.extend(
                answer
                    .get("results")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(row_to_found),
            );
            page = answer
                .get("nextPageToken")
                .and_then(Value::as_str)
                .filter(|token| !token.is_empty())
                .map(str::to_owned);
            if page.is_none() {
                return Ok(found);
            }
        }
        Err(format!(
            "Cloud Asset Inventory kept answering pages past {MAX_PAGES}"
        ))
    }

    /// Deletes one resource through its own service, and follows a Compute
    /// operation until it ends or the deadline passes.
    fn delete(&self, session: &Session, found: &Found) -> TagOutcome {
        let Some(call) = delete_call(&found.id) else {
            return TagOutcome::Failed(format!("no delete for {}", found.kind));
        };
        match call {
            DeleteCall::Bucket(bucket) => {
                let url = format!("{}/storage/v1/b/{bucket}", self.storage);
                match session.call("DELETE", &url) {
                    // 404 is "it is not there", the sweep's end state too.
                    Ok((200 | 204 | 404, _)) => TagOutcome::Destroyed,
                    Ok((status, text)) => TagOutcome::Failed(format!(
                        "Cloud Storage answered {status}: {}",
                        error_message(&text)
                    )),
                    Err(why) => TagOutcome::Failed(why),
                }
            }
            DeleteCall::Compute { path, operations } => {
                let url = format!("{}/compute/v1/{path}", self.compute);
                if path.rsplit('/').nth(1) == Some("instances") {
                    match session.call("GET", &url) {
                        Ok((404, _)) => return TagOutcome::Destroyed,
                        Ok((status, text)) if (200..300).contains(&status) => {
                            if let Some(group) = managed_by(&text) {
                                return TagOutcome::Failed(format!(
                                    "managed by {group}: the group would make it again, so it is left for the group's own delete"
                                ));
                            }
                        }
                        Ok((status, text)) => {
                            return TagOutcome::Failed(format!(
                                "reading the instance: Compute Engine answered {status}: {}",
                                error_message(&text)
                            ))
                        }
                        Err(why) => return TagOutcome::Failed(why),
                    }
                }
                let (status, text) = match session.call("DELETE", &url) {
                    Ok(answer) => answer,
                    Err(why) => return TagOutcome::Failed(why),
                };
                if status == 404 {
                    return TagOutcome::Destroyed;
                }
                if !(200..300).contains(&status) {
                    return TagOutcome::Failed(format!(
                        "Compute Engine answered {status}: {}",
                        error_message(&text)
                    ));
                }
                let first = match operation_progress(&text) {
                    Ok(progress) => progress,
                    Err(why) => {
                        return TagOutcome::Pending(format!(
                            "the delete was accepted, then its operation could not be read: {why}"
                        ))
                    }
                };
                let Some(name) = serde_json::from_str::<Value>(&text)
                    .ok()
                    .and_then(|op| op.get("name").and_then(Value::as_str).map(str::to_owned))
                    .filter(|name| is_segment(name))
                else {
                    return match first {
                        super::Progress::Running(_) => TagOutcome::Pending(
                            "Compute Engine accepted the delete and named no operation to follow it by"
                                .to_owned(),
                        ),
                        super::Progress::Gone => TagOutcome::Destroyed,
                        super::Progress::Failed(why) => TagOutcome::Failed(why),
                    };
                };
                // Built from the resource's own path, so the token only ever
                // goes to Compute Engine.
                let monitor = format!("{}/compute/v1/{operations}/{name}", self.compute);
                let mut first = Some(first);
                super::wait_for(|| {
                    if let Some(progress) = first.take() {
                        return Ok(progress);
                    }
                    let (status, text) = session.call("GET", &monitor)?;
                    if !(200..300).contains(&status) {
                        return Err(format!(
                            "the operation answered {status}: {}",
                            error_message(&text)
                        ));
                    }
                    operation_progress(&text)
                })
            }
        }
    }
}

/// One sweep's agent and token. A token minted from a key or a federation
/// file is minted again once it is [`TOKEN_REFRESH`] old, or when a call
/// answers 401; a token the job gave cannot be renewed.
struct Session<'a> {
    client: &'a Client,
    agent: ureq::Agent,
    token: RefCell<(String, Instant)>,
}

impl<'a> Session<'a> {
    fn start(client: &'a Client) -> Result<Session<'a>, String> {
        let agent = http::agent();
        let token = client.token(&agent)?;
        Ok(Session {
            client,
            agent,
            token: RefCell::new((token, Instant::now())),
        })
    }

    fn renewable(&self) -> bool {
        !matches!(self.client.credential, Credential::Token(_))
    }

    fn renew(&self) -> Result<(), String> {
        let token = self.client.token(&self.agent)?;
        *self.token.borrow_mut() = (token, Instant::now());
        Ok(())
    }

    /// One call with the token, renewed first when it is old and once more
    /// when the call answers 401.
    fn call(&self, method: &str, url: &str) -> Result<(u16, String), String> {
        if self.renewable() && self.token.borrow().1.elapsed() >= TOKEN_REFRESH {
            self.renew()?;
        }
        let send = || {
            let bearer = [(
                "authorization".to_owned(),
                format!("Bearer {}", self.token.borrow().0),
            )];
            http::call(&self.agent, method, url, &bearer, None)
        };
        let answer = send()?;
        if answer.0 == 401 && self.renewable() {
            self.renew()?;
            return send();
        }
        Ok(answer)
    }
}

/// The instance group that made an instance, from its `created-by`
/// metadata: a managed instance group (and so a GKE node pool) puts it there
/// and makes the instance again if it is deleted on its own.
fn managed_by(instance: &str) -> Option<String> {
    serde_json::from_str::<Value>(instance)
        .ok()?
        .pointer("/metadata/items")?
        .as_array()?
        .iter()
        .find(|item| item.get("key").and_then(Value::as_str) == Some("created-by"))?
        .get("value")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
}

/// The credential a credential file describes, and the project it names.
fn credential_of(text: &str) -> Result<(Credential, Option<String>), String> {
    let file: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    let text_of = |name: &str| {
        file.get(name)
            .and_then(Value::as_str)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    };
    let needed = |name: &str| text_of(name).ok_or_else(|| format!("it has no {name}"));
    match file.get("type").and_then(Value::as_str) {
        Some("service_account") => {
            let pem = needed("private_key")?;
            Ok((
                Credential::Key {
                    email: needed("client_email")?,
                    key_id: text_of("private_key_id"),
                    pkcs8: pkcs8_of(&pem)?,
                    token_uri: text_of("token_uri")
                        .unwrap_or_else(|| "https://oauth2.googleapis.com/token".to_owned()),
                },
                text_of("project_id"),
            ))
        }
        Some("external_account") => {
            let source = file
                .get("credential_source")
                .ok_or("it has no credential_source")?;
            let field = source
                .get("format")
                .filter(|f| f.get("type").and_then(Value::as_str) == Some("json"))
                .map(|f| {
                    f.get("subject_token_field_name")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .ok_or("its credential_source format is json and names no subject_token_field_name")
                })
                .transpose()?;
            let source = if let Some(path) = source.get("file").and_then(Value::as_str) {
                SubjectSource::File {
                    path: path.to_owned(),
                    field,
                }
            } else if let Some(url) = source.get("url").and_then(Value::as_str) {
                let headers = source
                    .get("headers")
                    .and_then(Value::as_object)
                    .into_iter()
                    .flatten()
                    .filter_map(|(k, v)| Some((k.to_ascii_lowercase(), v.as_str()?.to_owned())))
                    .collect();
                SubjectSource::Url {
                    url: url.to_owned(),
                    headers,
                    field,
                }
            } else {
                return Err(
                    "its credential_source has neither file nor url; an executable or AWS source is not read by the sweep"
                        .to_owned(),
                );
            };
            Ok((
                Credential::External {
                    audience: needed("audience")?,
                    subject_token_type: needed("subject_token_type")?,
                    token_url: text_of("token_url")
                        .unwrap_or_else(|| "https://sts.googleapis.com/v1/token".to_owned()),
                    source,
                    impersonation_url: text_of("service_account_impersonation_url"),
                },
                // A quota project bills the calls; it is not the lab's.
                None,
            ))
        }
        Some(other) => Err(format!(
            "its type is {other}; the sweep reads service_account and external_account"
        )),
        None => Err("it names no type".to_owned()),
    }
}

/// The subject token an `external_account` source gives.
fn subject_token(agent: &ureq::Agent, source: &SubjectSource) -> Result<String, String> {
    let (text, field) = match source {
        SubjectSource::File { path, field } => (
            std::fs::read_to_string(path)
                .map_err(|e| format!("the subject token file {path} cannot be read: {e}"))?,
            field,
        ),
        SubjectSource::Url {
            url,
            headers,
            field,
        } => {
            let (status, text) = http::call(agent, "GET", url, headers, None)?;
            if !(200..300).contains(&status) {
                return Err(format!(
                    "the subject token URL answered {status}: {}",
                    first_line(&text)
                ));
            }
            (text, field)
        }
    };
    let token = match field {
        None => text.trim().to_owned(),
        Some(name) => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get(name).and_then(Value::as_str).map(str::to_owned))
            .ok_or_else(|| format!("the subject token answer has no {name}"))?,
    };
    if token.is_empty() {
        return Err("the subject token is empty".to_owned());
    }
    Ok(token)
}

/// A PEM private key's DER body.
fn pkcs8_of(pem: &str) -> Result<Vec<u8>, String> {
    let body: String = pem
        .lines()
        .map(str::trim)
        .skip_while(|line| *line != "-----BEGIN PRIVATE KEY-----")
        .skip(1)
        .take_while(|line| *line != "-----END PRIVATE KEY-----")
        .collect();
    if body.is_empty() {
        return Err("its private_key is not a PEM PRIVATE KEY".to_owned());
    }
    base64::engine::general_purpose::STANDARD
        .decode(body)
        .map_err(|e| format!("its private_key is not base64: {e}"))
}

/// The JWT a service account key signs to ask `audience` for a token.
fn assertion(
    email: &str,
    key_id: Option<&str>,
    pkcs8: &[u8],
    audience: &str,
    at: u64,
) -> Result<String, String> {
    use aws_lc_rs::signature::{RsaKeyPair, RSA_PKCS1_SHA256};
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    let mut header = json!({ "alg": "RS256", "typ": "JWT" });
    if let Some(id) = key_id {
        header["kid"] = Value::from(id);
    }
    let claims = json!({
        "iss": email,
        "scope": SCOPE,
        "aud": audience,
        "iat": at,
        "exp": at + ASSERTION_LIFETIME,
    });
    let signed = format!(
        "{}.{}",
        b64.encode(header.to_string()),
        b64.encode(claims.to_string())
    );
    let key = RsaKeyPair::from_pkcs8(pkcs8)
        .map_err(|e| format!("the service account key is not an RSA key: {e}"))?;
    let mut signature = vec![0; key.public_modulus_len()];
    key.sign(
        &RSA_PKCS1_SHA256,
        &aws_lc_rs::rand::SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .map_err(|_| "the service account key could not sign".to_owned())?;
    Ok(format!("{signed}.{}", b64.encode(signature)))
}

fn post_form(agent: &ureq::Agent, url: &str, form: &str, who: &str) -> Result<Value, String> {
    let (status, text) = http::call(
        agent,
        "POST",
        url,
        &[(
            "content-type".to_owned(),
            "application/x-www-form-urlencoded".to_owned(),
        )],
        Some(form),
    )?;
    json_answer(status, &text, who)
}

/// A 2xx answer's JSON, or the error it carries.
fn json_answer(status: u16, text: &str, who: &str) -> Result<Value, String> {
    if !(200..300).contains(&status) {
        return Err(format!("{who} answered {status}: {}", error_message(text)));
    }
    serde_json::from_str(text).map_err(|e| format!("{who}'s answer is not JSON: {e}"))
}

fn field(answer: &Value, name: &str, who: &str) -> Result<String, String> {
    answer
        .get(name)
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("{who} answered no {name}"))
}

/// The message of a Google error body (`error.message`, or an OAuth
/// `error_description`), else its first line.
fn error_message(text: &str) -> String {
    let body: Option<Value> = serde_json::from_str(text).ok();
    let message = body.as_ref().and_then(|b| {
        b.get("error_description")
            .and_then(Value::as_str)
            .or_else(|| b.get("error")?.get("message")?.as_str())
    });
    first_line(message.unwrap_or(text))
}

/// One Cloud Asset Inventory result, when it carries the run label.
fn row_to_found(row: &Value) -> Option<Found> {
    let name = row.get("name").and_then(Value::as_str)?;
    let kind = row
        .get("assetType")
        .and_then(Value::as_str)
        .unwrap_or("a resource");
    tags_to_found(
        Provider::Gcp,
        name.to_owned(),
        kind.to_owned(),
        row.get("labels"),
    )
}

/// How one asset is deleted.
#[derive(Clone, Debug, PartialEq, Eq)]
enum DeleteCall {
    /// `DELETE compute/v1/<path>`, followed at `compute/v1/<operations>/<op>`.
    Compute { path: String, operations: String },
    /// `DELETE storage/v1/b/<bucket>`.
    Bucket(String),
}

/// The call that deletes the asset `name`, or `None` for a service this
/// sweep has no delete for. Every segment must be a plain name, so an asset
/// name cannot steer the call anywhere else.
fn delete_call(name: &str) -> Option<DeleteCall> {
    if let Some(path) = name.strip_prefix("//compute.googleapis.com/") {
        let words: Vec<&str> = path.split('/').collect();
        // projects/P/(zones/Z|regions/R|global)/COLLECTION/NAME[...]
        if words.len() < 5 || words[0] != "projects" || !words.iter().all(|w| is_segment(w)) {
            return None;
        }
        let place = match words[2] {
            "zones" | "regions" if words.len() >= 6 => 4,
            "global" => 3,
            _ => return None,
        };
        let operations = format!("{}/operations", words[..place].join("/"));
        return Some(DeleteCall::Compute {
            path: path.to_owned(),
            operations,
        });
    }
    if let Some(rest) = name.strip_prefix("//storage.googleapis.com/") {
        let bucket = rest.strip_prefix("projects/_/buckets/").unwrap_or(rest);
        return is_segment(bucket).then(|| DeleteCall::Bucket(bucket.to_owned()));
    }
    None
}

/// Where a Compute operation stands.
fn operation_progress(text: &str) -> Result<super::Progress, String> {
    let op: Value =
        serde_json::from_str(text).map_err(|e| format!("the operation is not JSON: {e}"))?;
    match op.get("status").and_then(Value::as_str) {
        Some("DONE") => {
            let errors: Vec<String> = op
                .pointer("/error/errors")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|e| {
                    format!(
                        "{}: {}",
                        e.get("code").and_then(Value::as_str).unwrap_or("ERROR"),
                        first_line(e.get("message").and_then(Value::as_str).unwrap_or(""))
                    )
                })
                .collect();
            if errors.is_empty() {
                Ok(super::Progress::Gone)
            } else {
                Ok(super::Progress::Failed(format!(
                    "the delete failed: {}",
                    errors.join("; ")
                )))
            }
        }
        Some(_) => Ok(super::Progress::Running(None)),
        None => Err("the operation names no status".to_owned()),
    }
}

/// When a resource is deleted, from its asset name: instances first, then
/// disks and forwarding rules, then other types, then addresses. (An instance
/// group manager takes no labels, so it is never found.)
fn delete_rank(name: &str) -> u8 {
    let collection = name
        .strip_prefix("//compute.googleapis.com/")
        .and_then(|path| path.rsplit('/').nth(1));
    match collection {
        Some("instances") => 0,
        Some("disks" | "forwardingRules" | "globalForwardingRules") => 1,
        Some("addresses" | "globalAddresses") => 3,
        _ => 2,
    }
}

/// A name that stands for itself in a URL path.
fn is_segment(word: &str) -> bool {
    !word.is_empty()
        && word != "."
        && word != ".."
        && word
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
}

/// An HTTPS URL on a googleapis.com host.
fn is_google_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host == "googleapis.com" || host.ends_with(".googleapis.com")
}

/// A URL's path and query, without its scheme and host.
fn path_of(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.find('/').map_or("", |at| &rest[at..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::signature::{KeyPair, RsaKeyPair, UnparsedPublicKey};

    #[test]
    fn a_compute_asset_is_deleted_by_its_path_and_followed_in_its_place() {
        assert_eq!(
            delete_call("//compute.googleapis.com/projects/p/zones/europe-west1-b/instances/web"),
            Some(DeleteCall::Compute {
                path: "projects/p/zones/europe-west1-b/instances/web".to_owned(),
                operations: "projects/p/zones/europe-west1-b/operations".to_owned(),
            })
        );
        assert_eq!(
            delete_call("//compute.googleapis.com/projects/p/regions/europe-west1/addresses/ip"),
            Some(DeleteCall::Compute {
                path: "projects/p/regions/europe-west1/addresses/ip".to_owned(),
                operations: "projects/p/regions/europe-west1/operations".to_owned(),
            })
        );
        assert_eq!(
            delete_call("//compute.googleapis.com/projects/p/global/images/base"),
            Some(DeleteCall::Compute {
                path: "projects/p/global/images/base".to_owned(),
                operations: "projects/p/global/operations".to_owned(),
            })
        );
    }

    #[test]
    fn a_bucket_is_deleted_by_its_name_in_either_spelling() {
        assert_eq!(
            delete_call("//storage.googleapis.com/logs-1"),
            Some(DeleteCall::Bucket("logs-1".to_owned()))
        );
        assert_eq!(
            delete_call("//storage.googleapis.com/projects/_/buckets/logs-1"),
            Some(DeleteCall::Bucket("logs-1".to_owned()))
        );
    }

    #[test]
    fn an_asset_of_another_service_or_a_crafted_name_has_no_delete() {
        assert_eq!(
            delete_call("//container.googleapis.com/projects/p/locations/l/clusters/c"),
            None
        );
        assert_eq!(
            delete_call("//compute.googleapis.com/projects/p/zones/z/instances/../../x"),
            None
        );
        assert_eq!(
            delete_call("//compute.googleapis.com/projects/p/zones/z/instances/a?b"),
            None
        );
        assert_eq!(
            delete_call("//compute.googleapis.com/projects/p/global"),
            None
        );
        assert_eq!(delete_call("//storage.googleapis.com/a/b"), None);
    }

    #[test]
    fn an_instance_goes_before_its_disk_and_the_address_last() {
        let name = |c: &str| format!("//compute.googleapis.com/projects/p/zones/z/{c}/x");
        let order = [
            name("instances"),
            name("disks"),
            "//storage.googleapis.com/b".to_owned(),
            "//compute.googleapis.com/projects/p/regions/r/addresses/x".to_owned(),
        ];
        for pair in order.windows(2) {
            assert!(delete_rank(&pair[0]) < delete_rank(&pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn an_instance_a_group_made_names_its_group() {
        let managed = json!({
            "name": "web-abcd",
            "metadata": { "items": [
                { "key": "startup-script", "value": "true" },
                { "key": "created-by", "value": "projects/1/zones/z/instanceGroupManagers/web" }
            ]}
        });
        assert_eq!(
            managed_by(&managed.to_string()).as_deref(),
            Some("projects/1/zones/z/instanceGroupManagers/web")
        );
        assert_eq!(
            managed_by(r#"{"name":"web","metadata":{"items":[]}}"#),
            None
        );
        assert_eq!(managed_by(r#"{"name":"web"}"#), None);
    }

    #[test]
    fn an_operation_is_done_failed_or_still_running() {
        use super::super::Progress;
        assert_eq!(
            operation_progress(r#"{"name":"op","status":"DONE"}"#),
            Ok(Progress::Gone)
        );
        assert_eq!(
            operation_progress(r#"{"name":"op","status":"RUNNING"}"#),
            Ok(Progress::Running(None))
        );
        let Ok(Progress::Failed(why)) = operation_progress(
            r#"{"status":"DONE","error":{"errors":[{"code":"RESOURCE_IN_USE_BY_ANOTHER_RESOURCE","message":"in use"}]}}"#,
        ) else {
            panic!("a done operation with errors is a failure");
        };
        assert!(why.contains("RESOURCE_IN_USE_BY_ANOTHER_RESOURCE"), "{why}");
        assert!(operation_progress("{}").is_err());
    }

    #[test]
    fn a_result_becomes_the_resource_it_names() {
        let row = json!({
            "name": "//compute.googleapis.com/projects/p/zones/z/instances/web",
            "assetType": "compute.googleapis.com/Instance",
            "labels": {
                "meridian-lab-run": "l0c3d51ee-1",
                "meridian-lab-cell": "1",
                "meridian-lab-expires": "1800000000"
            }
        });
        let found = row_to_found(&row).unwrap();
        assert_eq!(found.provider, Provider::Gcp);
        assert_eq!(found.kind, "compute.googleapis.com/Instance");
        assert_eq!(found.run_id, "l0c3d51ee-1");
        assert_eq!(found.expires, Some(1_800_000_000));
        assert!(row_to_found(&json!({ "name": "x", "labels": {} })).is_none());
    }

    #[test]
    fn a_token_goes_only_to_google_unless_the_tests_move_it() {
        assert!(is_google_url("https://oauth2.googleapis.com/token"));
        assert!(is_google_url(
            "https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/a@b:generateAccessToken"
        ));
        assert!(!is_google_url("http://oauth2.googleapis.com/token"));
        assert!(!is_google_url("https://googleapis.com.evil.example/token"));
        assert!(!is_google_url("https://evil.example/?h=.googleapis.com"));
        assert_eq!(path_of("https://sts.googleapis.com/v1/token"), "/v1/token");
        assert_eq!(path_of("https://host"), "");
    }

    #[test]
    fn a_service_account_key_signs_an_assertion_google_can_check() {
        let key = RsaKeyPair::generate(aws_lc_rs::rsa::KeySize::Rsa2048).unwrap();
        let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&key).unwrap();
        let pem = format!(
            "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
            base64::engine::general_purpose::STANDARD.encode(der.as_ref())
        );
        let file = json!({
            "type": "service_account",
            "project_id": "lab-project",
            "private_key_id": "k1",
            "private_key": pem,
            "client_email": "sweep@lab-project.iam.gserviceaccount.com",
            "token_uri": "https://oauth2.googleapis.com/token"
        });
        let (credential, project) = credential_of(&file.to_string()).unwrap();
        assert_eq!(project.as_deref(), Some("lab-project"));
        let Credential::Key {
            email,
            key_id,
            pkcs8,
            token_uri,
        } = credential
        else {
            panic!("a key file is a key");
        };
        let jwt = assertion(&email, key_id.as_deref(), &pkcs8, &token_uri, 1_000).unwrap();
        let parts: Vec<&str> = jwt.split('.').collect();
        assert_eq!(parts.len(), 3);
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let header: Value = serde_json::from_slice(&b64.decode(parts[0]).unwrap()).unwrap();
        assert_eq!(header["alg"], "RS256");
        assert_eq!(header["kid"], "k1");
        let claims: Value = serde_json::from_slice(&b64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["iss"], "sweep@lab-project.iam.gserviceaccount.com");
        assert_eq!(claims["aud"], "https://oauth2.googleapis.com/token");
        assert_eq!(claims["scope"], SCOPE);
        assert_eq!(claims["exp"], 1_000 + ASSERTION_LIFETIME);
        UnparsedPublicKey::new(
            &aws_lc_rs::signature::RSA_PKCS1_2048_8192_SHA256,
            key.public_key().as_ref(),
        )
        .verify(
            format!("{}.{}", parts[0], parts[1]).as_bytes(),
            &b64.decode(parts[2]).unwrap(),
        )
        .expect("the signature checks with the key's public half");
    }

    #[test]
    fn a_federated_file_names_its_subject_and_who_to_impersonate() {
        let file = json!({
            "type": "external_account",
            "audience": "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/p/providers/gh",
            "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
            "token_url": "https://sts.googleapis.com/v1/token",
            "service_account_impersonation_url": "https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/s@p.iam.gserviceaccount.com:generateAccessToken",
            "credential_source": {
                "url": "https://token.actions.example/?audience=x",
                "headers": { "Authorization": "bearer gh" },
                "format": { "type": "json", "subject_token_field_name": "value" }
            }
        });
        let (credential, project) = credential_of(&file.to_string()).unwrap();
        assert_eq!(project, None);
        let Credential::External {
            source,
            impersonation_url,
            ..
        } = credential
        else {
            panic!("a federated file is external");
        };
        assert_eq!(
            source,
            SubjectSource::Url {
                url: "https://token.actions.example/?audience=x".to_owned(),
                headers: vec![("authorization".to_owned(), "bearer gh".to_owned())],
                field: Some("value".to_owned()),
            }
        );
        assert!(impersonation_url.unwrap().ends_with(":generateAccessToken"));
    }

    #[test]
    fn a_credential_file_the_sweep_cannot_use_says_why() {
        let why = |text: &str| credential_of(text).err().unwrap();
        assert!(why("not json").contains("not JSON"));
        assert!(why(r#"{"type":"authorized_user"}"#).contains("authorized_user"));
        assert!(
            why(r#"{"type":"service_account","client_email":"a","private_key":"x"}"#)
                .contains("PEM")
        );
        assert!(why(
            r#"{"type":"external_account","audience":"a","subject_token_type":"t","credential_source":{"executable":{}}}"#
        )
        .contains("neither file nor url"));
    }

    #[test]
    fn a_google_error_gives_its_message() {
        assert_eq!(
            error_message(
                r#"{"error":{"code":403,"message":"Cloud Asset API has not been used"}}"#
            ),
            "Cloud Asset API has not been used"
        );
        assert_eq!(
            error_message(r#"{"error":"invalid_grant","error_description":"Invalid JWT"}"#),
            "Invalid JWT"
        );
        assert_eq!(error_message("<html>"), "<html>");
    }
}
