//! AWS: the Resource Groups Tagging API finds the resources carrying the run
//! tag, and Cloud Control deletes one by its id. `DeleteResource` only starts
//! a delete, so each one is followed with `GetResourceRequestStatus` until it
//! ends; one still running at the deadline is `pending`, not `destroyed`.
//! Resources are deleted in dependency order (instances first, the VPC last).
//!
//! `--all-regions` is the third call: EC2's `DescribeRegions`, which names the
//! regions this account has enabled, so a sweep can ask all of them.
//!
//! Both calls are signed with Signature Version 4, from `AWS_ACCESS_KEY_ID`,
//! `AWS_SECRET_ACCESS_KEY` and, when the job has one, `AWS_SESSION_TOKEN` —
//! the same environment [decision 0029] hands a tool, so a runner that already
//! holds a role needs nothing else. `AWS_REGION` (or `AWS_DEFAULT_REGION`)
//! names the region asked when the command names none.
//!
//! [decision 0029]: https://github.com/ZanattaMichael/meridian-core/blob/main/docs/decisions/0029-a-cloud-credential-reaches-a-tool-in-its-environment.md

use std::time::Duration;

use serde_json::{json, Value};

use super::http;
use super::{due, Found, Provider, SweptTag, TagOutcome};
use meridian_sdk::infra::LAB_TAG_RUN;

/// The `X-Amz-Target` the tagging API's `GetResources` is called by.
const TAGGING_TARGET: &str = "ResourceGroupsTaggingAPI_20170126.GetResources";
/// The `X-Amz-Target` Cloud Control's `DeleteResource` is called by.
const CLOUD_CONTROL_TARGET: &str = "CloudControlApi.DeleteResource";
/// The `X-Amz-Target` that asks how a Cloud Control request is going.
const CLOUD_CONTROL_STATUS_TARGET: &str = "CloudControlApi.GetResourceRequestStatus";
/// What the two services' JSON protocols are called.
const TAGGING_CONTENT_TYPE: &str = "application/x-amz-json-1.1";
const CLOUD_CONTROL_CONTENT_TYPE: &str = "application/x-amz-json-1.0";
/// How many resources one page of `GetResources` asks for (100 is its most).
const PAGE: usize = 100;
/// The most pages one region is asked for, so an answer that always carries a
/// token cannot loop for ever.
const MAX_PAGES: usize = 1000;
/// The tests point the client at a local server with these.
const TAGGING_ENDPOINT: &str = "MERIDIAN_LAB_AWS_TAGGING_ENDPOINT";
const CLOUD_CONTROL_ENDPOINT: &str = "MERIDIAN_LAB_AWS_CLOUD_CONTROL_ENDPOINT";
/// Where EC2's `DescribeRegions` is asked, for `--all-regions`.
const EC2_ENDPOINT: &str = "MERIDIAN_LAB_AWS_EC2_ENDPOINT";

/// The credential a sweep asks AWS with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub access_key: String,
    pub secret_key: String,
    pub session_token: Option<String>,
}

impl Credentials {
    /// The credential the job's environment holds, or why there is none.
    pub fn from_env() -> Result<Credentials, String> {
        Ok(Credentials {
            access_key: variable("AWS_ACCESS_KEY_ID")
                .ok_or("AWS_ACCESS_KEY_ID is unset, so AWS was not asked")?,
            secret_key: variable("AWS_SECRET_ACCESS_KEY")
                .ok_or("AWS_SECRET_ACCESS_KEY is unset, so AWS was not asked")?,
            session_token: variable("AWS_SESSION_TOKEN"),
        })
    }
}

/// A variable of this process's environment, unless it is empty.
fn variable(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

/// An AWS client for one credential.
pub struct Client {
    credentials: Credentials,
    region: String,
    tagging: Option<String>,
    cloud_control: Option<String>,
    ec2: Option<String>,
}

impl Client {
    /// The client the job's environment describes, or why there is none.
    pub fn from_env() -> Result<Client, String> {
        let credentials = Credentials::from_env()?;
        let region = variable("AWS_REGION")
            .or_else(|| variable("AWS_DEFAULT_REGION"))
            .ok_or("AWS_REGION is unset, so there is no region to ask")?;
        Ok(Client {
            credentials,
            region,
            tagging: variable(TAGGING_ENDPOINT),
            cloud_control: variable(CLOUD_CONTROL_ENDPOINT),
            ec2: variable(EC2_ENDPOINT),
        })
    }

    /// The region asked when the command names none.
    pub fn region(&self) -> &str {
        &self.region
    }

    fn tagging_endpoint(&self, region: &str) -> String {
        self.tagging
            .clone()
            .unwrap_or_else(|| format!("https://tagging.{region}.amazonaws.com/"))
    }

    fn cloud_control_endpoint(&self, region: &str) -> String {
        self.cloud_control
            .clone()
            .unwrap_or_else(|| format!("https://cloudcontrolapi.{region}.amazonaws.com/"))
    }

    /// Every resource in `region` carrying the run tag, and what the sweep did
    /// with it.
    pub fn sweep_region(
        &self,
        region: &str,
        runs: &[String],
        older_than: Option<Duration>,
        at: u64,
    ) -> Result<Vec<SweptTag>, String> {
        let mut found = self.find(region)?;
        found.retain(|f| super::in_runs(&f.run_id, runs));
        super::in_delete_order(&mut found, |f| delete_rank(&f.kind));
        let mut swept = Vec::new();
        for found in found {
            let outcome = if due(found.expires, older_than, at) {
                self.delete(&found, region)
            } else {
                TagOutcome::NotDue
            };
            swept.push(SweptTag { found, outcome });
        }
        Ok(swept)
    }

    /// Every resource in `region` carrying the run tag, following the pages
    /// the tagging API answers with.
    pub fn find(&self, region: &str) -> Result<Vec<Found>, String> {
        let agent = http::agent();
        let url = self.tagging_endpoint(region);
        let mut found = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let mut body = json!({
                "TagFilters": [{ "Key": LAB_TAG_RUN }],
                "ResourcesPerPage": PAGE,
            });
            if let Some(token) = &token {
                body["PaginationToken"] = Value::from(token.as_str());
            }
            let body = body.to_string();
            let (status, text) = post_target(
                &agent,
                &self.credentials,
                region,
                "tagging",
                &url,
                TAGGING_TARGET,
                TAGGING_CONTENT_TYPE,
                &body,
                super::now(),
            )?;
            if !(200..300).contains(&status) {
                return Err(format!(
                    "the tagging API answered {status}: {}",
                    first_line(&text)
                ));
            }
            let answer: Value = serde_json::from_str(&text)
                .map_err(|e| format!("the tagging API's answer is not JSON: {e}"))?;
            if let Some(list) = answer
                .get("ResourceTagMappingList")
                .and_then(Value::as_array)
            {
                for item in list {
                    let Some(arn) = item.get("ResourceARN").and_then(Value::as_str) else {
                        continue;
                    };
                    // The answer's tags are a list of key and value; the rest
                    // of this module reads a map.
                    let mut tags = serde_json::Map::new();
                    for tag in item
                        .get("Tags")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                    {
                        let (Some(key), Some(value)) = (
                            tag.get("Key").and_then(Value::as_str),
                            tag.get("Value").and_then(Value::as_str),
                        ) else {
                            continue;
                        };
                        tags.insert(key.to_owned(), Value::from(value));
                    }
                    let tags = Value::Object(tags);
                    let Some(found_) = super::tags_to_found(
                        Provider::Aws,
                        arn.to_owned(),
                        kind_of(arn),
                        Some(&tags),
                    ) else {
                        continue;
                    };
                    found.push(found_);
                }
            }
            token = answer
                .get("PaginationToken")
                .and_then(Value::as_str)
                .filter(|t| !t.is_empty())
                .map(str::to_owned);
            if token.is_none() {
                return Ok(found);
            }
        }
        Err(format!(
            "the tagging API kept answering pages past {MAX_PAGES} in {region}"
        ))
    }

    /// Deletes one resource by its ARN, through Cloud Control, and follows
    /// the delete until it ends or the deadline passes.
    pub fn delete(&self, found: &Found, region: &str) -> TagOutcome {
        let Some((type_name, identifier)) = cloud_control_target(&found.id) else {
            return TagOutcome::Failed(format!("no delete for {}", found.kind));
        };
        let body = json!({ "TypeName": type_name, "Identifier": identifier }).to_string();
        let agent = http::agent();
        let url = self.cloud_control_endpoint(region);
        let call = |target: &str, body: &str| {
            post_target(
                &agent,
                &self.credentials,
                region,
                "cloudcontrolapi",
                &url,
                target,
                CLOUD_CONTROL_CONTENT_TYPE,
                body,
                super::now(),
            )
        };
        let (status, text) = match call(CLOUD_CONTROL_TARGET, &body) {
            Ok(answer) => answer,
            Err(why) => return TagOutcome::Failed(why),
        };
        if !(200..300).contains(&status) {
            // A resource that is already gone needs no delete: Cloud Control
            // says so with a `ResourceNotFoundException` error.
            if error_code(&text) == Some("ResourceNotFoundException") {
                return TagOutcome::Destroyed;
            }
            return TagOutcome::Failed(format!(
                "Cloud Control answered {status}: {}",
                first_line(&text)
            ));
        }
        // The first look is the delete's own answer; each later one asks
        // `GetResourceRequestStatus` with the request's token.
        let mut first = Some(text);
        let mut token: Option<String> = None;
        super::wait_for(|| {
            let text = match first.take() {
                Some(text) => text,
                None => {
                    let token = token
                        .as_deref()
                        .ok_or("Cloud Control's progress event has no RequestToken")?;
                    let (status, text) = call(
                        CLOUD_CONTROL_STATUS_TARGET,
                        &json!({ "RequestToken": token }).to_string(),
                    )?;
                    if !(200..300).contains(&status) {
                        return Err(format!(
                            "GetResourceRequestStatus answered {status}: {}",
                            first_line(&text)
                        ));
                    }
                    text
                }
            };
            let event = progress_event(&text)?;
            if let Some(t) = event.get("RequestToken").and_then(Value::as_str) {
                token = Some(t.to_owned());
            }
            progress_of(&event)
        })
    }

    /// Every region this account has enabled, for `--all-regions`, asked of
    /// EC2's `DescribeRegions` in the credential's own region. A region the
    /// account has not opted into is left out: a resource cannot exist there,
    /// so asking it would only report a refusal.
    pub fn all_regions(&self) -> Result<Vec<String>, String> {
        let region = self.region.clone();
        let url = self
            .ec2
            .clone()
            .unwrap_or_else(|| format!("https://ec2.{region}.amazonaws.com/"));
        let (host, path) = split_url(&url)?;
        let body = "Action=DescribeRegions&Version=2016-11-15";
        // EC2's query protocol has no `X-Amz-Target`: the action is the body.
        let headers = vec![(
            "content-type".to_owned(),
            "application/x-www-form-urlencoded; charset=utf-8".to_owned(),
        )];
        let signed = signature_headers(
            &self.credentials,
            &region,
            "ec2",
            &host,
            "POST",
            &path,
            body,
            &headers,
            super::now(),
        );
        let mut headers = headers;
        headers.extend(signed);
        let agent = http::agent();
        let (status, text) = http::call(&agent, "POST", &url, &headers, Some(body))?;
        if !(200..300).contains(&status) {
            return Err(format!(
                "EC2 DescribeRegions answered {status}: {}",
                first_line(&text)
            ));
        }
        let regions = enabled_regions(&text);
        if regions.is_empty() {
            return Err("EC2 DescribeRegions named no region this account has enabled".to_owned());
        }
        Ok(regions)
    }
}

/// The `ProgressEvent` of a `DeleteResource` or `GetResourceRequestStatus`
/// answer.
fn progress_event(text: &str) -> Result<Value, String> {
    let answer: Value = serde_json::from_str(text)
        .map_err(|e| format!("Cloud Control's answer is not JSON: {e}"))?;
    answer
        .get("ProgressEvent")
        .cloned()
        .ok_or_else(|| "Cloud Control's answer has no ProgressEvent".to_owned())
}

/// Where a delete stands, from its progress event. `FAILED` with the error
/// code `NotFound` is a resource that is already gone.
fn progress_of(event: &Value) -> Result<super::Progress, String> {
    let field = |name: &str| event.get(name).and_then(Value::as_str);
    match field("OperationStatus") {
        Some("SUCCESS") => Ok(super::Progress::Gone),
        Some("FAILED") if field("ErrorCode") == Some("NotFound") => Ok(super::Progress::Gone),
        Some("FAILED") | Some("CANCEL_COMPLETE") => Ok(super::Progress::Failed(format!(
            "Cloud Control's delete {}: {}{}",
            field("OperationStatus")
                .unwrap_or_default()
                .to_ascii_lowercase(),
            field("ErrorCode")
                .map(|c| format!("{c}: "))
                .unwrap_or_default(),
            first_line(field("StatusMessage").unwrap_or("no message"))
        ))),
        Some("PENDING") | Some("IN_PROGRESS") | Some("CANCEL_IN_PROGRESS") => {
            Ok(super::Progress::Running(None))
        }
        Some(other) => Err(format!("Cloud Control answered the status {other:?}")),
        None => Err("Cloud Control's progress event has no OperationStatus".to_owned()),
    }
}

/// The error code of an AWS JSON error body: the `__type` field, without the
/// namespace before `#` (`com.amazonaws.cloudcontrol#ResourceNotFoundException`).
fn error_code(text: &str) -> Option<&str> {
    let start = text.find("\"__type\"")?;
    let rest = &text[start + "\"__type\"".len()..];
    let rest = rest
        .trim_start()
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    let value = &rest[..rest.find('"')?];
    Some(value.rsplit('#').next().unwrap_or(value))
}

/// When a type is deleted: what runs in a network first, then what attaches
/// to it, then the network's parts, then the network. A type not named here
/// goes in the middle.
fn delete_rank(type_name: &str) -> u8 {
    match type_name {
        "AWS::EC2::Instance" | "AWS::Lambda::Function" | "AWS::RDS::DBInstance" => 0,
        "AWS::EC2::NatGateway" | "AWS::EC2::NetworkInterface" | "AWS::EC2::Volume" => 1,
        "AWS::EC2::InternetGateway" | "AWS::EC2::RouteTable" | "AWS::EC2::Subnet" => 3,
        "AWS::EC2::SecurityGroup" => 4,
        "AWS::EC2::VPC" => 5,
        _ => 2,
    }
}

/// The regions a `DescribeRegions` answer says this account may use. The
/// answer is XML: one `<item>` per region, carrying `<regionName>` and
/// `<optInStatus>` (`opt-in-not-required`, `opted-in` or `not-opted-in`). The
/// last cannot hold a resource, so it is not asked.
fn enabled_regions(xml: &str) -> Vec<String> {
    let mut regions = Vec::new();
    for item in xml.split("<item>").skip(1) {
        let item = item.split("</item>").next().unwrap_or(item);
        let Some(name) = element(item, "regionName") else {
            continue;
        };
        let enabled = match element(item, "optInStatus").as_deref() {
            None | Some("opt-in-not-required") | Some("opted-in") => true,
            Some(_) => false,
        };
        if enabled && !regions.contains(&name) {
            regions.push(name);
        }
    }
    regions
}

/// The text of the first `<name>…</name>` in `item`, when it is not empty.
fn element(item: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let start = item.find(&open)? + open.len();
    let end = item[start..].find(&close)? + start;
    let value = item[start..end].trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// The provider's name for a resource's type, from its ARN: the Cloud
/// Formation type when this module can delete it, else the service and the
/// ARN's own word for it.
fn kind_of(arn: &str) -> String {
    match cloud_control_target(arn) {
        Some((type_name, _)) => type_name.to_owned(),
        None => match arn.splitn(6, ':').collect::<Vec<_>>().as_slice() {
            ["arn", _partition, service, _region, _account, rest] => {
                let word = rest.split(['/', ':']).next().unwrap_or(rest);
                format!("{service}:{word}")
            }
            _ => "an ARN".to_owned(),
        },
    }
}

/// The Cloud Control type name and its identifier for a resource ARN, or
/// `None` when this sweep has no delete for that type. The identifier is the
/// ARN's resource id, which is the whole primary identifier of every type
/// here; an IAM name drops its path. An Elastic IP is left out: its primary
/// identifier is its public IP and its allocation id, and the ARN holds only
/// the second.
fn cloud_control_target(arn: &str) -> Option<(&'static str, String)> {
    let parts: Vec<&str> = arn.splitn(6, ':').collect();
    let ["arn", _partition, service, _region, _account, rest] = parts.as_slice() else {
        return None;
    };
    let rest: &str = rest;
    // A log group separates its word with a colon and keeps the rest of the
    // name whole (`log-group:/aws/lab`); everything else uses a slash.
    let (word, identifier) = match rest.split_once(':') {
        Some((word, _)) if !word.contains('/') => rest.split_once(':').unwrap(),
        _ => match rest.split_once('/') {
            Some((word, identifier)) => (word, identifier),
            None => (rest, rest),
        },
    };
    // An IAM role or user ARN carries its path (`role/path/name`); Cloud
    // Control names it by `RoleName` or `UserName` alone.
    let identifier = if *service == "iam" {
        identifier
            .rsplit('/')
            .next()
            .unwrap_or(identifier)
            .to_owned()
    } else {
        identifier.to_owned()
    };
    let type_name = match (*service, word) {
        ("s3", _) => "AWS::S3::Bucket",
        ("ec2", "instance") => "AWS::EC2::Instance",
        ("ec2", "volume") => "AWS::EC2::Volume",
        ("ec2", "vpc") => "AWS::EC2::VPC",
        ("ec2", "subnet") => "AWS::EC2::Subnet",
        ("ec2", "security-group") => "AWS::EC2::SecurityGroup",
        ("ec2", "internet-gateway") => "AWS::EC2::InternetGateway",
        ("ec2", "natgateway") => "AWS::EC2::NatGateway",
        ("ec2", "network-interface") => "AWS::EC2::NetworkInterface",
        ("ec2", "route-table") => "AWS::EC2::RouteTable",
        ("logs", "log-group") => "AWS::Logs::LogGroup",
        ("lambda", "function") => "AWS::Lambda::Function",
        ("iam", "role") => "AWS::IAM::Role",
        ("iam", "user") => "AWS::IAM::User",
        ("dynamodb", "table") => "AWS::DynamoDB::Table",
        ("rds", "db") => "AWS::RDS::DBInstance",
        _ => return None,
    };
    Some((type_name, identifier))
}

/// One signed request to a service whose protocol is JSON with an
/// `X-Amz-Target` header.
#[allow(clippy::too_many_arguments)]
fn post_target(
    agent: &ureq::Agent,
    credentials: &Credentials,
    region: &str,
    service: &str,
    url: &str,
    target: &str,
    content_type: &str,
    body: &str,
    at: u64,
) -> Result<(u16, String), String> {
    let (host, path) = split_url(url)?;
    let mut headers = vec![
        ("content-type".to_owned(), content_type.to_owned()),
        ("x-amz-target".to_owned(), target.to_owned()),
    ];
    let signed = signature_headers(
        credentials,
        region,
        service,
        &host,
        "POST",
        &path,
        body,
        &headers,
        at,
    );
    headers.extend(signed);
    http::call(agent, "POST", url, &headers, Some(body))
}

/// The host and the path of a URL this module was given.
fn split_url(url: &str) -> Result<(String, String), String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or_else(|| format!("{url} is not an http or https URL"))?;
    match rest.split_once('/') {
        Some((host, path)) => Ok((host.to_owned(), format!("/{path}"))),
        None => Ok((rest.to_owned(), "/".to_owned())),
    }
}

/// The headers a Signature Version 4 request carries: the date, the session
/// token when there is one, and the signature over them and the body.
#[allow(clippy::too_many_arguments)]
fn signature_headers(
    credentials: &Credentials,
    region: &str,
    service: &str,
    host: &str,
    method: &str,
    path: &str,
    body: &str,
    headers: &[(String, String)],
    at: u64,
) -> Vec<(String, String)> {
    let payload_hash = sha256_hex(body.as_bytes());
    let (amz_date, date) = utc_stamps(at);
    let mut canonical = Vec::new();
    for (name, value) in headers {
        // The target and the content type are part of the signature, so a
        // request with the other service's target cannot be replayed against
        // this one.
        canonical.push((name.clone(), value.trim().to_owned()));
    }
    canonical.push(("host".to_owned(), host.to_owned()));
    canonical.push(("x-amz-date".to_owned(), amz_date.clone()));
    if let Some(token) = &credentials.session_token {
        canonical.push(("x-amz-security-token".to_owned(), token.clone()));
    }
    canonical.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical_headers: String = canonical
        .iter()
        .map(|(name, value)| format!("{name}:{value}\n"))
        .collect();
    let signed_headers: Vec<&str> = canonical.iter().map(|(name, _)| name.as_str()).collect();
    let signed_headers = signed_headers.join(";");
    let canonical_request =
        format!("{method}\n{path}\n\n{canonical_headers}\n{signed_headers}\n{payload_hash}");
    let scope = format!("{date}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes())
    );
    let mut key = hmac_sha256(
        format!("AWS4{}", credentials.secret_key).as_bytes(),
        date.as_bytes(),
    );
    for part in [region, service, "aws4_request"] {
        key = hmac_sha256(&key, part.as_bytes());
    }
    let signature = hex(&hmac_sha256(&key, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers}, Signature={signature}",
        credentials.access_key
    );
    // The host header is one `ureq` sets from the URL, so it is signed and not
    // sent; the caller already holds the content type and the target.
    let mut out = vec![("x-amz-date".to_owned(), amz_date)];
    if let Some(token) = &credentials.session_token {
        out.push(("x-amz-security-token".to_owned(), token.clone()));
    }
    out.push(("authorization".to_owned(), authorization));
    out
}

/// The date and the time an AWS request is stamped with, in UTC, as
/// `20261214T031500Z` and `20261214`.
fn utc_stamps(at: u64) -> (String, String) {
    let days = (at / 86_400) as i64;
    let seconds = at % 86_400;
    let (year, month, day) = date_from_days(days);
    (
        format!(
            "{year:04}{month:02}{day:02}T{:02}{:02}{:02}Z",
            seconds / 3600,
            (seconds % 3600) / 60,
            seconds % 60
        ),
        format!("{year:04}{month:02}{day:02}"),
    )
}

/// The calendar date `days` days after 1970-01-01, by Howard Hinnant's
/// `civil_from_days`.
fn date_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// HMAC-SHA-256, as RFC 2104 defines it.
fn hmac_sha256(key: &[u8], message: &[u8]) -> Vec<u8> {
    use sha2::{Digest, Sha256};
    const BLOCK: usize = 64;
    let mut key = if key.len() > BLOCK {
        Sha256::digest(key).to_vec()
    } else {
        key.to_vec()
    };
    key.resize(BLOCK, 0);
    let mut inner = Sha256::new();
    inner.update(key.iter().map(|b| b ^ 0x36).collect::<Vec<_>>());
    inner.update(message);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(key.iter().map(|b| b ^ 0x5c).collect::<Vec<_>>());
    outer.update(inner);
    outer.finalize().to_vec()
}

/// The SHA-256 of `bytes` as lower-case hex.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex(&Sha256::digest(bytes))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// The first line of an error body, capped, for a report line.
fn first_line(text: &str) -> String {
    let line = text.lines().next().unwrap_or("").trim();
    let capped: String = line.chars().take(300).collect();
    if capped.is_empty() {
        "no message".to_owned()
    } else {
        capped
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials() -> Credentials {
        Credentials {
            access_key: "AKIDEXAMPLE".to_owned(),
            secret_key: "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY".to_owned(),
            session_token: None,
        }
    }

    #[test]
    fn every_type_the_sweep_deletes_has_its_identifier_from_the_arn() {
        assert_eq!(
            cloud_control_target("arn:aws:ec2:eu-west-1:123456789012:instance/i-0abc"),
            Some(("AWS::EC2::Instance", "i-0abc".to_owned()))
        );
        assert_eq!(
            cloud_control_target("arn:aws:s3:::nightly-bucket"),
            Some(("AWS::S3::Bucket", "nightly-bucket".to_owned()))
        );
        assert_eq!(
            cloud_control_target("arn:aws:logs:eu-west-1:123456789012:log-group:/aws/lab"),
            Some(("AWS::Logs::LogGroup", "/aws/lab".to_owned()))
        );
        assert_eq!(
            cloud_control_target("arn:aws:lambda:eu-west-1:123456789012:function:handler"),
            Some(("AWS::Lambda::Function", "handler".to_owned()))
        );
        assert_eq!(
            cloud_control_target("arn:aws:ec2:eu-west-1:123456789012:security-group/sg-1"),
            Some(("AWS::EC2::SecurityGroup", "sg-1".to_owned()))
        );
    }

    /// One ARN per type of the table, pinned to the identifier Cloud Control's
    /// schema names as that type's whole primary identifier.
    #[test]
    fn every_type_in_the_table_sends_its_primary_identifier() {
        let account = "arn:aws:{}:eu-west-1:123456789012:";
        let cases = [
            ("arn:aws:s3:::lab-bucket", "AWS::S3::Bucket", "lab-bucket"),
            ("ec2|instance/i-0abc", "AWS::EC2::Instance", "i-0abc"),
            ("ec2|volume/vol-1", "AWS::EC2::Volume", "vol-1"),
            ("ec2|vpc/vpc-1", "AWS::EC2::VPC", "vpc-1"),
            ("ec2|subnet/subnet-1", "AWS::EC2::Subnet", "subnet-1"),
            ("ec2|security-group/sg-1", "AWS::EC2::SecurityGroup", "sg-1"),
            (
                "ec2|internet-gateway/igw-1",
                "AWS::EC2::InternetGateway",
                "igw-1",
            ),
            ("ec2|natgateway/nat-1", "AWS::EC2::NatGateway", "nat-1"),
            (
                "ec2|network-interface/eni-1",
                "AWS::EC2::NetworkInterface",
                "eni-1",
            ),
            ("ec2|route-table/rtb-1", "AWS::EC2::RouteTable", "rtb-1"),
            ("logs|log-group:/aws/lab", "AWS::Logs::LogGroup", "/aws/lab"),
            (
                "lambda|function:handler",
                "AWS::Lambda::Function",
                "handler",
            ),
            ("iam|role/lab-role", "AWS::IAM::Role", "lab-role"),
            (
                "iam|role/service/lab/lab-role",
                "AWS::IAM::Role",
                "lab-role",
            ),
            ("iam|user/ops/lab-user", "AWS::IAM::User", "lab-user"),
            ("dynamodb|table/lab", "AWS::DynamoDB::Table", "lab"),
            ("rds|db:lab-db", "AWS::RDS::DBInstance", "lab-db"),
        ];
        for (short, type_name, identifier) in cases {
            let arn = match short.split_once('|') {
                Some((service, rest)) => format!("{}{rest}", account.replace("{}", service)),
                None => short.to_owned(),
            };
            assert_eq!(
                cloud_control_target(&arn),
                Some((type_name, identifier.to_owned())),
                "{arn}"
            );
        }
        // An Elastic IP's identifier is its public IP and its allocation id;
        // the ARN holds only the second, so it is not deleted by this table.
        let eip = "arn:aws:ec2:eu-west-1:123456789012:elastic-ip/eipalloc-1";
        assert_eq!(cloud_control_target(eip), None);
        assert_eq!(kind_of(eip), "ec2:elastic-ip");
    }

    #[test]
    fn a_progress_event_says_whether_the_delete_finished() {
        use super::super::Progress;
        let event = |status: &str, code: Option<&str>| {
            let mut e = json!({ "OperationStatus": status, "RequestToken": "t" });
            if let Some(code) = code {
                e["ErrorCode"] = Value::from(code);
                e["StatusMessage"] = Value::from("the bucket you tried to delete is not empty");
            }
            e
        };
        assert_eq!(progress_of(&event("SUCCESS", None)), Ok(Progress::Gone));
        assert_eq!(
            progress_of(&event("FAILED", Some("NotFound"))),
            Ok(Progress::Gone)
        );
        assert_eq!(
            progress_of(&event("IN_PROGRESS", None)),
            Ok(Progress::Running(None))
        );
        assert_eq!(
            progress_of(&event("PENDING", None)),
            Ok(Progress::Running(None))
        );
        let Ok(Progress::Failed(why)) =
            progress_of(&event("FAILED", Some("GeneralServiceException")))
        else {
            panic!("a failed delete is a failure");
        };
        assert!(why.contains("GeneralServiceException"), "{why}");
        assert!(progress_of(&json!({})).is_err());
    }

    #[test]
    fn only_the_error_code_says_a_resource_is_not_found() {
        assert_eq!(
            error_code(
                r#"{"__type":"com.amazonaws.cloudcontrol#ResourceNotFoundException","Message":"gone"}"#
            ),
            Some("ResourceNotFoundException")
        );
        assert_eq!(
            error_code(r#"{"__type": "ResourceNotFoundException"}"#),
            Some("ResourceNotFoundException")
        );
        // A message that mentions it is not the code.
        assert_eq!(
            error_code(
                r#"{"__type":"ValidationException","Message":"not a ResourceNotFoundException"}"#
            ),
            Some("ValidationException")
        );
        assert_eq!(error_code("ResourceNotFoundException"), None);
    }

    #[test]
    fn what_runs_in_a_network_is_deleted_before_the_network() {
        let order = [
            "AWS::EC2::Instance",
            "AWS::EC2::NetworkInterface",
            "AWS::S3::Bucket",
            "AWS::EC2::Subnet",
            "AWS::EC2::SecurityGroup",
            "AWS::EC2::VPC",
        ];
        for pair in order.windows(2) {
            assert!(delete_rank(pair[0]) < delete_rank(pair[1]), "{pair:?}");
        }
    }

    #[test]
    fn a_type_with_no_delete_is_named_as_the_service_words_it() {
        assert_eq!(
            cloud_control_target("arn:aws:ecs:eu-west-1:123456789012:service/lab/web"),
            None
        );
        assert_eq!(
            kind_of("arn:aws:ecs:eu-west-1:123456789012:service/lab/web"),
            "ecs:service"
        );
        assert_eq!(
            kind_of("arn:aws:ec2:eu-west-1:123456789012:instance/i-0abc"),
            "AWS::EC2::Instance"
        );
        assert_eq!(kind_of("not an arn"), "an ARN");
    }

    #[test]
    fn a_url_is_read_as_a_host_and_a_path() {
        assert_eq!(
            split_url("https://tagging.eu-west-1.amazonaws.com/").unwrap(),
            ("tagging.eu-west-1.amazonaws.com".to_owned(), "/".to_owned())
        );
        assert_eq!(
            split_url("http://127.0.0.1:8080/tagging").unwrap(),
            ("127.0.0.1:8080".to_owned(), "/tagging".to_owned())
        );
        assert!(split_url("ftp://x/").is_err());
    }

    #[test]
    fn a_time_is_stamped_the_way_a_signature_needs_it() {
        // 2026-12-14T03:15:00Z
        let (date_time, date) = utc_stamps(1_797_218_100);
        assert_eq!(date_time, "20261214T031500Z");
        assert_eq!(date, "20261214");
        // The epoch itself, and a leap day.
        assert_eq!(
            utc_stamps(0),
            ("19700101T000000Z".to_owned(), "19700101".to_owned())
        );
        assert_eq!(
            utc_stamps(1_709_164_800),
            ("20240229T000000Z".to_owned(), "20240229".to_owned())
        );
    }

    #[test]
    fn a_signature_names_the_headers_it_signed_and_the_scope_it_used() {
        let headers = signature_headers(
            &credentials(),
            "eu-west-1",
            "tagging",
            "tagging.eu-west-1.amazonaws.com",
            "POST",
            "/",
            "{\"TagFilters\":[]}",
            &[("x-amz-target".to_owned(), TAGGING_TARGET.to_owned())],
            1_797_218_100,
        );
        let value = |name: &str| {
            headers
                .iter()
                .find(|(h, _)| h == name)
                .map(|(_, v)| v.as_str())
                .unwrap()
        };
        assert_eq!(value("x-amz-date"), "20261214T031500Z");
        let authorization = value("authorization");
        assert!(
            authorization.starts_with(
                "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261214/eu-west-1/tagging/aws4_request"
            ),
            "{authorization}"
        );
        assert!(
            authorization.contains("SignedHeaders=host;x-amz-date;x-amz-target"),
            "{authorization}"
        );
        let signature = authorization.rsplit("Signature=").next().unwrap();
        assert_eq!(signature.len(), 64, "{authorization}");
        assert!(signature.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(
            !headers.iter().any(|(name, _)| name == "host"),
            "the host is a header ureq sets, not one to send twice"
        );
    }

    #[test]
    fn a_body_and_a_day_sign_differently() {
        let sign = |body: &str, at: u64| {
            signature_headers(
                &credentials(),
                "eu-west-1",
                "tagging",
                "h",
                "POST",
                "/",
                body,
                &[],
                at,
            )
            .into_iter()
            .find(|(name, _)| name == "authorization")
            .unwrap()
            .1
        };
        assert_eq!(sign("{}", 1_797_218_100), sign("{}", 1_797_218_100));
        assert_ne!(sign("{}", 1_797_218_100), sign("{\"a\":1}", 1_797_218_100));
        assert_ne!(sign("{}", 1_797_218_100), sign("{}", 1_797_218_101));
    }

    #[test]
    fn a_session_token_is_signed_and_sent() {
        let mut credentials = credentials();
        credentials.session_token = Some("token".to_owned());
        let headers = signature_headers(
            &credentials,
            "eu-west-1",
            "tagging",
            "h",
            "POST",
            "/",
            "{}",
            &[],
            1_797_218_100,
        );
        assert!(headers
            .iter()
            .any(|(name, value)| name == "x-amz-security-token" && value == "token"));
        let authorization = headers
            .iter()
            .find(|(name, _)| name == "authorization")
            .map(|(_, value)| value)
            .unwrap();
        assert!(authorization.contains("x-amz-security-token"));
    }

    #[test]
    fn an_ec2_page_becomes_the_resources_it_names() {
        let page = json!({
            "PaginationToken": "",
            "ResourceTagMappingList": [
                {
                    "ResourceARN": "arn:aws:ec2:eu-west-1:1:instance/i-1",
                    "Tags": [
                        { "Key": "meridian-lab-run", "Value": "nightly-1" },
                        { "Key": "meridian-lab-expires", "Value": "10" }
                    ]
                },
                {
                    "ResourceARN": "arn:aws:s3:::no-tags",
                    "Tags": []
                }
            ]
        });
        let list = page["ResourceTagMappingList"].as_array().unwrap();
        let item = &list[0];
        let mut tags = serde_json::Map::new();
        for tag in item["Tags"].as_array().unwrap() {
            tags.insert(
                tag["Key"].as_str().unwrap().to_owned(),
                Value::from(tag["Value"].as_str().unwrap()),
            );
        }
        let tags = Value::Object(tags);
        let found = super::super::tags_to_found(
            Provider::Aws,
            "arn:aws:ec2:eu-west-1:1:instance/i-1".to_owned(),
            kind_of("arn:aws:ec2:eu-west-1:1:instance/i-1"),
            Some(&tags),
        )
        .unwrap();
        assert_eq!(found.run_id, "nightly-1");
        assert_eq!(found.expires, Some(10));
        assert_eq!(found.kind, "AWS::EC2::Instance");
        assert_eq!(
            super::super::tag_value(Some(&tags), LAB_TAG_RUN).as_deref(),
            Some("nightly-1")
        );
    }

    #[test]
    fn the_regions_an_account_has_enabled_are_read_from_the_xml() {
        let xml = "<DescribeRegionsResponse><requestId>r</requestId><regionInfo>\
                   <item><regionName>eu-west-1</regionName>\
                   <regionEndpoint>ec2.eu-west-1.amazonaws.com</regionEndpoint>\
                   <optInStatus>opt-in-not-required</optInStatus></item>\
                   <item><regionName>us-east-1</regionName>\
                   <optInStatus>opted-in</optInStatus></item>\
                   <item><regionName>af-south-1</regionName>\
                   <optInStatus>not-opted-in</optInStatus></item>\
                   </regionInfo></DescribeRegionsResponse>";
        assert_eq!(enabled_regions(xml), vec!["eu-west-1", "us-east-1"]);
        // An answer that names no region is a failure at the caller, not an
        // empty sweep that reads as "nothing left".
        assert!(enabled_regions("<DescribeRegionsResponse/>").is_empty());
        assert!(enabled_regions("").is_empty());
        // No status at all: a region is asked rather than silently dropped.
        assert_eq!(
            enabled_regions("<item><regionName>eu-west-1</regionName></item>"),
            vec!["eu-west-1"]
        );
    }

    #[test]
    fn an_element_is_read_and_an_empty_one_is_not() {
        assert_eq!(
            element("<regionName> eu-west-1 </regionName>", "regionName"),
            Some("eu-west-1".to_owned())
        );
        assert_eq!(element("<regionName></regionName>", "regionName"), None);
        assert_eq!(element("<other>x</other>", "regionName"), None);
    }

    #[test]
    fn a_credential_names_the_variable_that_is_unset() {
        // The test's own environment: the names are asserted, not the values,
        // because the runner's variables must not leak into a test.
        let reason = Credentials::from_env()
            .err()
            .unwrap_or_else(|| "the environment has an AWS credential".to_owned());
        assert!(
            reason.contains("AWS_ACCESS_KEY_ID") || reason.contains("has an AWS credential"),
            "{reason}"
        );
    }
}
