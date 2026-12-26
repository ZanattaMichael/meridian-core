//! `meridian lab sweep --by-tag`, run as a process against a local server
//! standing in for the clouds: the AWS tagging API is asked what carries the
//! run tag, Cloud Control is asked to delete it by id, and a cloud whose
//! credential is unset is skipped rather than failed. `--all-regions` asks
//! EC2 which regions the account has enabled, and only those.
//!
//! Google Cloud is asked through Cloud Asset Inventory, and what it finds is
//! deleted through Compute Engine or Cloud Storage.
//!
//! Nothing here talks to AWS, Azure or Google Cloud. The two endpoints are moved with the
//! environment variables the discovery layer documents for exactly this, and
//! the answers are canned. What a real account says is what
//! `MERIDIAN_TEST_REAL_AWS` and `MERIDIAN_TEST_REAL_AZURE` exist for, and both
//! wait for the sandbox accounts of issue 239.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use serde_json::Value as Json;

/// One request the fake server was sent.
#[derive(Clone, Debug)]
struct Received {
    method: String,
    path: String,
    body: String,
    headers: BTreeMap<String, String>,
}

/// What the fake server answers, by path.
type Canned = dyn Fn(&str, &str) -> (u16, String) + Send + Sync;
/// The same, with headers of the answer's own.
type CannedWithHeaders = dyn Fn(&str, &str) -> (u16, String, Vec<(String, String)>) + Send + Sync;

/// A server on a port of its own, running until the test process ends.
struct FakeServer {
    endpoint: String,
    received: Arc<Mutex<Vec<Received>>>,
}

impl FakeServer {
    fn start(canned: Box<Canned>) -> FakeServer {
        FakeServer::start_with_headers(Box::new(move |path, body| {
            let (status, answer) = canned(path, body);
            (status, answer, Vec::new())
        }))
    }

    fn start_with_headers(canned: Box<CannedWithHeaders>) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&received);
        let canned: Arc<CannedWithHeaders> = Arc::from(canned);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let canned = Arc::clone(&canned);
                let log = Arc::clone(&log);
                std::thread::spawn(move || serve(stream, &*canned, log));
            }
        });
        FakeServer {
            endpoint: format!("http://127.0.0.1:{port}"),
            received,
        }
    }

    fn requests(&self) -> Vec<Received> {
        self.received.lock().expect("the log").clone()
    }

    fn requests_to(&self, path: &str) -> Vec<Received> {
        self.requests()
            .into_iter()
            .filter(|r| r.path == path)
            .collect()
    }
}

/// Answers one connection, request after request, until the client hangs up.
fn serve(mut stream: TcpStream, canned: &CannedWithHeaders, log: Arc<Mutex<Vec<Received>>>) {
    loop {
        let Some((method, path, body, headers)) = read_request(&mut stream) else {
            return;
        };
        log.lock().expect("the log").push(Received {
            method: method.clone(),
            path: path.clone(),
            body: body.clone(),
            headers,
        });
        let (status, answer, headers) = canned(&path, &body);
        let extra: String = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let response = format!(
            "HTTP/1.1 {status} {}\r\ncontent-type: application/json\r\ncontent-length: {}\r\n{extra}connection: close\r\n\r\n{answer}",
            match status {
                200 => "OK",
                202 => "Accepted",
                400 => "Bad Request",
                _ => "No Content",
            },
            answer.len()
        );
        if stream.write_all(response.as_bytes()).is_err() {
            return;
        }
        let _ = stream.flush();
    }
}

fn read_request(
    stream: &mut TcpStream,
) -> Option<(String, String, String, BTreeMap<String, String>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end;
    loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(at) = find(&buffer, b"\r\n\r\n") {
            header_end = at + 4;
            break;
        }
    }
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut lines = head.lines();
    let request_line = lines.next()?;
    let mut parts = request_line.split(' ');
    let method = parts.next()?.to_owned();
    let path = parts.next()?.to_owned();
    let length: usize = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse().ok())
        .unwrap_or(0);
    while buffer.len() < header_end + length {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = String::from_utf8_lossy(&buffer[header_end..]).into_owned();
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    Some((method, path, body, headers))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Cloud Control's answer to a delete that finished at once.
const SUCCESS: &str = r#"{"ProgressEvent":{"OperationStatus":"SUCCESS","RequestToken":"t-1"}}"#;

/// The tagging API's answer for every ARN given, each carrying the run tag.
fn tagging_pages(arns: &[&str], expires: u64) -> String {
    let list: Vec<Json> = arns
        .iter()
        .map(|arn| {
            serde_json::json!({
                "ResourceARN": arn,
                "Tags": [
                    { "Key": "meridian-lab-run", "Value": "nightly-1" },
                    { "Key": "meridian-lab-expires", "Value": expires.to_string() },
                ],
            })
        })
        .collect();
    serde_json::json!({ "PaginationToken": "", "ResourceTagMappingList": list }).to_string()
}

/// The tagging API's answer for one ARN carrying the run tag.
fn tagging_page(arn: &str, expires: u64) -> String {
    serde_json::json!({
        "PaginationToken": "",
        "ResourceTagMappingList": [{
            "ResourceARN": arn,
            "Tags": [
                { "Key": "meridian-lab-run", "Value": "nightly-1" },
                { "Key": "meridian-lab-cell", "Value": "2" },
                { "Key": "meridian-lab-expires", "Value": expires.to_string() },
            ],
        }],
    })
    .to_string()
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn scratch(name: &str) -> PathBuf {
    let dir =
        std::env::temp_dir().join(format!("meridian-sweep-tag-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("a scratch directory");
    dir
}

/// `meridian`, in `dir`, with the environment the cloud needs.
fn meridian(dir: &Path, env: &[(&str, &str)], args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command.current_dir(dir).args(args);
    for name in [
        "AWS_ACCESS_KEY_ID",
        "AWS_SECRET_ACCESS_KEY",
        "AWS_SESSION_TOKEN",
        "AWS_REGION",
        "AWS_DEFAULT_REGION",
        "AZURE_CLIENT_ID",
        "AZURE_TENANT_ID",
        "AZURE_CLIENT_SECRET",
        "AZURE_SUBSCRIPTION_ID",
        "MERIDIAN_LAB_AWS_TAGGING_ENDPOINT",
        "MERIDIAN_LAB_AWS_CLOUD_CONTROL_ENDPOINT",
        "MERIDIAN_LAB_AWS_EC2_ENDPOINT",
        "MERIDIAN_LAB_AZURE_LOGIN_ENDPOINT",
        "MERIDIAN_LAB_AZURE_MANAGEMENT_ENDPOINT",
        "GOOGLE_OAUTH_ACCESS_TOKEN",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GOOGLE_CLOUD_PROJECT",
        "CLOUDSDK_CORE_PROJECT",
        "MERIDIAN_LAB_GCP_TOKEN_ENDPOINT",
        "MERIDIAN_LAB_GCP_ASSET_ENDPOINT",
        "MERIDIAN_LAB_GCP_COMPUTE_ENDPOINT",
        "MERIDIAN_LAB_GCP_STORAGE_ENDPOINT",
        "MERIDIAN_LAB_SWEEP_WAIT_SECONDS",
    ] {
        command.env_remove(name);
    }
    command.env("MERIDIAN_ANNOTATIONS", "off");
    for (name, value) in env {
        command.env(name, value);
    }
    command.output().expect("meridian runs")
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn json(output: &Output) -> Json {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {}", text(output)))
}

fn valid(output: &Output, schema: &str) -> Json {
    let value = json(output);
    let path = meridian_plugin_testkit::repo_root()
        .join("schemas/output")
        .join(schema);
    let schema: Json = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let errors: Vec<String> = jsonschema::draft7::new(&schema)
        .unwrap()
        .iter_errors(&value)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(errors.is_empty(), "{errors:#?}\n{value:#}");
    value
}

fn aws_env(server: &FakeServer) -> BTreeMap<&'static str, String> {
    BTreeMap::from([
        ("AWS_ACCESS_KEY_ID", "AKIDEXAMPLE".to_owned()),
        ("AWS_SECRET_ACCESS_KEY", "secret".to_owned()),
        ("AWS_REGION", "eu-west-1".to_owned()),
        (
            "MERIDIAN_LAB_AWS_TAGGING_ENDPOINT",
            format!("{}/tagging", server.endpoint),
        ),
        (
            "MERIDIAN_LAB_AWS_CLOUD_CONTROL_ENDPOINT",
            format!("{}/cloudcontrol", server.endpoint),
        ),
    ])
}

fn pairs<'a>(map: &'a BTreeMap<&'static str, String>) -> Vec<(&'a str, &'a str)> {
    map.iter().map(|(k, v)| (*k, v.as_str())).collect()
}

#[test]
fn a_resource_past_its_expiry_is_deleted_by_its_id_and_said_so() {
    let arn = "arn:aws:ec2:eu-west-1:123456789012:instance/i-0abc";
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (200, tagging_page(arn, now() - 60)),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("destroyed");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    let found = result["discoveredByTag"].as_array().expect("the list");
    assert_eq!(found.len(), 1, "{result:#}");
    assert_eq!(found[0]["provider"], "aws");
    assert_eq!(found[0]["resourceId"], arn);
    assert_eq!(found[0]["runId"], "nightly-1");
    assert_eq!(found[0]["cell"], "2");
    assert_eq!(found[0]["outcome"], "destroyed");
    assert_eq!(found[0]["error"], Json::Null);
    assert_eq!(result["summary"]["byTag"]["destroyed"], 1, "{result:#}");
    // The delete named the type and the id, and nothing was run through a
    // plugin: the state directory holds nothing to run it from.
    let deletes = server.requests_to("/cloudcontrol");
    assert_eq!(deletes.len(), 1, "{:?}", server.requests());
    assert_eq!(deletes[0].method, "POST");
    assert!(
        deletes[0].body.contains("\"AWS::EC2::Instance\""),
        "{}",
        deletes[0].body
    );
    assert!(
        deletes[0].body.contains("\"i-0abc\""),
        "{}",
        deletes[0].body
    );
    let queries = server.requests_to("/tagging");
    assert_eq!(queries.len(), 1, "{:?}", server.requests());
    assert!(
        queries[0].body.contains("meridian-lab-run"),
        "{}",
        queries[0].body
    );
    assert_eq!(
        queries[0].headers.get("x-amz-target").map(String::as_str),
        Some("ResourceGroupsTaggingAPI_20170126.GetResources")
    );
    let authorization = queries[0]
        .headers
        .get("authorization")
        .expect("a signature");
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/"),
        "{authorization}"
    );
    assert_eq!(
        deletes[0].headers.get("x-amz-target").map(String::as_str),
        Some("CloudControlApi.DeleteResource")
    );
    assert!(deletes[0].headers.contains_key("authorization"));
}

#[test]
fn a_resource_whose_expiry_has_not_passed_is_left_and_told_apart() {
    let arn = "arn:aws:s3:::nightly-bucket";
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (200, tagging_page(arn, now() + 3600)),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("not-due");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(
        result["discoveredByTag"][0]["outcome"], "not-due",
        "{result:#}"
    );
    assert_eq!(result["summary"]["byTag"]["notDue"], 1, "{result:#}");
    assert!(
        server.requests_to("/cloudcontrol").is_empty(),
        "{:?}",
        server.requests()
    );
}

#[test]
fn a_type_the_sweep_has_no_delete_for_fails_and_names_the_type() {
    let arn = "arn:aws:ecs:eu-west-1:123456789012:service/lab/web";
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (200, tagging_page(arn, now() - 60)),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("no-delete");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(result["ok"], false, "{result:#}");
    assert_eq!(
        result["discoveredByTag"][0]["outcome"], "failed",
        "{result:#}"
    );
    let error = result["discoveredByTag"][0]["error"].as_str().unwrap_or("");
    assert!(error.contains("no delete for ecs:service"), "{error}");
    assert!(
        server.requests_to("/cloudcontrol").is_empty(),
        "nothing was sent to a service with no delete: {:?}",
        server.requests()
    );
}

#[test]
fn a_cloud_whose_credential_is_unset_is_skipped_and_not_a_failure() {
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (
            200,
            tagging_page("arn:aws:ec2:eu-west-1:1:instance/i-1", now() - 60),
        ),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("skipped");
    // The credential's names are unset; the region is not enough.
    let env = BTreeMap::from([(
        "MERIDIAN_LAB_AWS_TAGGING_ENDPOINT",
        format!("{}/tagging", server.endpoint),
    )]);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(result["ok"], true, "{result:#}");
    let notes = result["providerNotes"].as_array().expect("the notes");
    assert_eq!(notes.len(), 1, "{result:#}");
    assert_eq!(notes[0]["provider"], "aws");
    assert_eq!(notes[0]["outcome"], "skipped");
    let reason = notes[0]["reason"].as_str().unwrap_or("");
    assert!(reason.contains("AWS_ACCESS_KEY_ID"), "{reason}");
    assert!(
        server.requests().is_empty(),
        "a skipped provider is not asked: {:?}",
        server.requests()
    );
    assert_eq!(result["discoveredByTag"].as_array().map(Vec::len), Some(0));
}

#[test]
fn the_text_output_gives_one_line_per_resource_and_says_how_many() {
    let arn = "arn:aws:ec2:eu-west-1:123456789012:instance/i-0abc";
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (200, tagging_page(arn, now() - 60)),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("text");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &["lab", "sweep", "--by-tag", "--provider", "aws"],
    );
    assert!(out.status.success(), "{}", text(&out));
    let printed = text(&out);
    assert!(
        printed.contains(&format!("destroyed  aws:{arn} (nightly-1)")),
        "{printed}"
    );
    assert!(
        printed.contains("by tag: 1 resource: 1 destroyed, 0 failed, 0 not due"),
        "{printed}"
    );
}

#[test]
fn by_tag_without_a_provider_is_refused_and_no_cloud_is_asked() {
    let dir = scratch("no-provider");
    let out = meridian(&dir, &[], &["lab", "sweep", "--by-tag"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("--by-tag needs --provider"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_provider_the_cli_does_not_know_is_refused() {
    let dir = scratch("unknown-provider");
    let out = meridian(
        &dir,
        &[],
        &["lab", "sweep", "--by-tag", "--provider", "google"],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("name aws, azure or gcp"),
        "{}",
        text(&out)
    );
}

#[test]
fn a_region_on_its_own_needs_by_tag() {
    let dir = scratch("region-alone");
    let out = meridian(&dir, &[], &["lab", "sweep", "--region", "eu-west-1"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("need --by-tag"), "{}", text(&out));
}

/// Azure's answers for one VM carrying the run tag: the login, Resource
/// Graph, `Microsoft.Compute`'s registration, and a delete Resource Manager
/// accepts with `202` and then reports `finished` as `Succeeded` or `Failed`.
fn azure_server(id: &'static str, finished: &'static str) -> FakeServer {
    // The operation's URL is the server's own, known once it has a port.
    let base = Arc::new(Mutex::new(String::new()));
    let own = Arc::clone(&base);
    let server = FakeServer::start_with_headers(Box::new(move |path, _body| {
        if path.starts_with("/login") {
            (
                200,
                "{\"access_token\":\"token\",\"expires_in\":3599}".to_owned(),
                Vec::new(),
            )
        } else if path.starts_with("/management/providers/Microsoft.ResourceGraph/resources") {
            (
                200,
                serde_json::json!({
                    "data": [{
                        "id": id,
                        "name": "web",
                        "type": "microsoft.compute/virtualmachines",
                        "tags": {
                            "meridian-lab-run": "nightly-2",
                            "meridian-lab-cell": "1",
                            "meridian-lab-expires": "1",
                        },
                    }],
                    "totalRecords": 1,
                    "resultTruncated": "false",
                })
                .to_string(),
                Vec::new(),
            )
        } else if path.starts_with("/management/subscriptions/s/providers/Microsoft.Compute?") {
            (
                200,
                serde_json::json!({
                    "namespace": "Microsoft.Compute",
                    "resourceTypes": [
                        { "resourceType": "availabilitySets", "apiVersions": ["2019-03-01"] },
                        { "resourceType": "virtualMachines",
                          "apiVersions": ["2025-04-01-preview", "2024-11-01", "2024-07-01"] },
                    ],
                })
                .to_string(),
                Vec::new(),
            )
        } else if path.starts_with("/management/subscriptions/s/resourceGroups/") {
            (
                202,
                String::new(),
                vec![
                    (
                        "Azure-AsyncOperation".to_owned(),
                        format!("{}/management/operations/1", own.lock().expect("the base")),
                    ),
                    ("Retry-After".to_owned(), "0".to_owned()),
                ],
            )
        } else if path.starts_with("/management/operations/1") {
            (200, finished.to_owned(), Vec::new())
        } else {
            (404, format!("{path} was not asked for"), Vec::new())
        }
    }));
    *base.lock().expect("the base") = server.endpoint.clone();
    server
}

fn azure_env(server: &FakeServer) -> BTreeMap<&'static str, String> {
    BTreeMap::from([
        ("AZURE_CLIENT_ID", "client".to_owned()),
        ("AZURE_TENANT_ID", "tenant".to_owned()),
        ("AZURE_CLIENT_SECRET", "secret".to_owned()),
        ("AZURE_SUBSCRIPTION_ID", "s".to_owned()),
        (
            "MERIDIAN_LAB_AZURE_LOGIN_ENDPOINT",
            format!("{}/login", server.endpoint),
        ),
        (
            "MERIDIAN_LAB_AZURE_MANAGEMENT_ENDPOINT",
            format!("{}/management", server.endpoint),
        ),
    ])
}

#[test]
fn an_azure_resource_is_found_by_tag_and_deleted_by_its_id() {
    let id = "/subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/web";
    let server = azure_server(id, r#"{"status":"Succeeded"}"#);
    let dir = scratch("azure");
    let env = azure_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "azure",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(
        result["discoveredByTag"][0]["provider"], "azure",
        "{result:#}"
    );
    assert_eq!(result["discoveredByTag"][0]["resourceId"], id, "{result:#}");
    assert_eq!(
        result["discoveredByTag"][0]["outcome"], "destroyed",
        "{result:#}"
    );

    let requests = server.requests();
    let login = requests
        .iter()
        .find(|r| r.path.starts_with("/login"))
        .expect("the login endpoint was asked");
    assert!(
        login.body.contains("grant_type=client_credentials")
            && login.body.contains("client_id=client")
            && login
                .body
                .contains("scope=https%3A%2F%2Fmanagement.azure.com%2F.default"),
        "{}",
        login.body
    );
    let graph = requests
        .iter()
        .find(|r| {
            r.path
                .starts_with("/management/providers/Microsoft.ResourceGraph")
        })
        .expect("Resource Graph was asked");
    assert_eq!(
        graph.headers.get("authorization").map(String::as_str),
        Some("Bearer token")
    );
    assert!(graph.body.contains("meridian-lab-run"), "{}", graph.body);
    assert!(
        graph.body.contains("\"subscriptions\":[\"s\"]"),
        "{}",
        graph.body
    );
    let delete = requests
        .iter()
        .find(|r| r.method == "DELETE")
        .expect("the resource was deleted");
    assert!(delete.path.contains(id), "{}", delete.path);
    // The version is the type's own newest stable one, read from its
    // provider's registration: "Delete By Id" checks it against the type.
    assert!(
        delete.path.ends_with("?api-version=2024-11-01"),
        "{}",
        delete.path
    );
    // The delete was accepted, and followed to `Succeeded`.
    assert!(
        requests
            .iter()
            .any(|r| r.method == "GET" && r.path == "/management/operations/1"),
        "{requests:?}"
    );
}

#[test]
fn an_azure_delete_accepted_then_failed_is_a_failure_not_destroyed() {
    let id = "/subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/web";
    let server = azure_server(
        id,
        r#"{"status":"Failed","error":{"code":"OperationNotAllowed","message":"the VM is locked"}}"#,
    );
    let dir = scratch("azure-failed");
    let env = azure_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "azure",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    let found = &result["discoveredByTag"][0];
    assert_eq!(found["outcome"], "failed", "{result:#}");
    assert!(
        found["error"]
            .as_str()
            .unwrap_or("")
            .contains("OperationNotAllowed"),
        "{result:#}"
    );
    assert_eq!(result["summary"]["byTag"]["destroyed"], 0, "{result:#}");
}

/// Cloud Control's answer to a delete still running, then `then` on the
/// first `GetResourceRequestStatus`.
fn in_progress_then(arn: &'static str, then: &'static str) -> FakeServer {
    FakeServer::start(Box::new(move |path, body| match path {
        "/tagging" => (200, tagging_page(arn, now() - 60)),
        "/cloudcontrol" if body.contains("RequestToken") => (200, then.to_owned()),
        "/cloudcontrol" => (
            200,
            r#"{"ProgressEvent":{"OperationStatus":"IN_PROGRESS","RequestToken":"t-1"}}"#
                .to_owned(),
        ),
        other => (404, format!("{other} was not asked for")),
    }))
}

#[test]
fn an_aws_delete_accepted_then_failed_is_a_failure_not_destroyed() {
    let arn = "arn:aws:s3:::nightly-bucket";
    let server = in_progress_then(
        arn,
        r#"{"ProgressEvent":{"OperationStatus":"FAILED","RequestToken":"t-1","ErrorCode":"GeneralServiceException","StatusMessage":"The bucket you tried to delete is not empty"}}"#,
    );
    let dir = scratch("aws-failed");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    let found = &result["discoveredByTag"][0];
    assert_eq!(found["outcome"], "failed", "{result:#}");
    assert!(
        found["error"].as_str().unwrap_or("").contains("not empty"),
        "{result:#}"
    );
    let status = server
        .requests_to("/cloudcontrol")
        .into_iter()
        .find(|r| r.body.contains("RequestToken"))
        .expect("the delete was followed");
    assert_eq!(
        status.headers.get("x-amz-target").map(String::as_str),
        Some("CloudControlApi.GetResourceRequestStatus")
    );
    assert!(status.body.contains("\"t-1\""), "{}", status.body);
}

#[test]
fn an_aws_delete_followed_to_not_found_is_destroyed() {
    let arn = "arn:aws:s3:::nightly-bucket";
    let server = in_progress_then(
        arn,
        r#"{"ProgressEvent":{"OperationStatus":"FAILED","RequestToken":"t-1","ErrorCode":"NotFound"}}"#,
    );
    let dir = scratch("aws-not-found");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(
        result["discoveredByTag"][0]["outcome"], "destroyed",
        "{result:#}"
    );
}

#[test]
fn a_delete_still_running_at_the_deadline_is_pending_and_fails_the_sweep() {
    let arn = "arn:aws:s3:::nightly-bucket";
    let server = in_progress_then(
        arn,
        r#"{"ProgressEvent":{"OperationStatus":"IN_PROGRESS","RequestToken":"t-1"}}"#,
    );
    let dir = scratch("aws-pending");
    let mut env = aws_env(&server);
    env.insert("MERIDIAN_LAB_SWEEP_WAIT_SECONDS", "0".to_owned());
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(
        result["discoveredByTag"][0]["outcome"], "pending",
        "{result:#}"
    );
    assert_eq!(result["summary"]["byTag"]["pending"], 1, "{result:#}");
    assert_eq!(result["summary"]["byTag"]["destroyed"], 0, "{result:#}");
    let printed = text(&meridian(
        &dir,
        &pairs(&env),
        &["lab", "sweep", "--by-tag", "--provider", "aws"],
    ));
    assert!(
        printed.contains(&format!("PENDING    aws:{arn}")),
        "{printed}"
    );
    assert!(printed.contains("1 pending"), "{printed}");
}

#[test]
fn what_sits_in_a_network_is_deleted_before_the_network() {
    let vpc = "arn:aws:ec2:eu-west-1:123456789012:vpc/vpc-1";
    let subnet = "arn:aws:ec2:eu-west-1:123456789012:subnet/subnet-1";
    let instance = "arn:aws:ec2:eu-west-1:123456789012:instance/i-1";
    let server = FakeServer::start(Box::new(move |path, _body| match path {
        // Listed network first, as an API may list them.
        "/tagging" => (200, tagging_pages(&[vpc, subnet, instance], now() - 60)),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("order");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &["lab", "sweep", "--by-tag", "--provider", "aws"],
    );
    assert!(out.status.success(), "{}", text(&out));
    let deleted: Vec<String> = server
        .requests_to("/cloudcontrol")
        .iter()
        .map(|r| {
            let body: Json = serde_json::from_str(&r.body).unwrap();
            body["Identifier"].as_str().unwrap().to_owned()
        })
        .collect();
    assert_eq!(deleted, ["i-1", "subnet-1", "vpc-1"]);
}

/// EC2's `DescribeRegions` answer: two regions this account may use and one
/// it has not opted into.
fn regions_xml() -> String {
    "<DescribeRegionsResponse><requestId>r</requestId><regionInfo>\
     <item><regionName>eu-west-1</regionName>\
     <regionEndpoint>ec2.eu-west-1.amazonaws.com</regionEndpoint>\
     <optInStatus>opt-in-not-required</optInStatus></item>\
     <item><regionName>us-east-1</regionName>\
     <optInStatus>opted-in</optInStatus></item>\
     <item><regionName>af-south-1</regionName>\
     <optInStatus>not-opted-in</optInStatus></item>\
     </regionInfo></DescribeRegionsResponse>"
        .to_owned()
}

#[test]
fn all_regions_asks_every_enabled_region_and_skips_one_not_opted_into() {
    let pages = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&pages);
    let server = FakeServer::start(Box::new(move |path, _body| match path {
        "/ec2" => (200, regions_xml()),
        "/tagging" => {
            // One resource per region asked, so two regions read as two
            // resources rather than one deleted twice.
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            (
                200,
                tagging_page(
                    &format!("arn:aws:ec2:eu-west-1:1:instance/i-{n}"),
                    now() - 60,
                ),
            )
        }
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("all-regions");
    let mut env = aws_env(&server);
    env.insert(
        "MERIDIAN_LAB_AWS_EC2_ENDPOINT",
        format!("{}/ec2", server.endpoint),
    );
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--all-regions",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(
        result["discoveredByTag"].as_array().map(Vec::len),
        Some(2),
        "{result:#}"
    );
    assert_eq!(result["summary"]["byTag"]["destroyed"], 2, "{result:#}");

    let regions = server.requests_to("/ec2");
    assert_eq!(regions.len(), 1, "{:?}", server.requests());
    assert!(
        regions[0].body.contains("Action=DescribeRegions"),
        "{}",
        regions[0].body
    );
    let authorization = regions[0]
        .headers
        .get("authorization")
        .expect("a signature");
    assert!(
        authorization.contains("/ec2/aws4_request"),
        "the request is signed for EC2: {authorization}"
    );
    // Two enabled regions, and the one the account has not opted into is not
    // asked: a resource cannot exist there.
    assert_eq!(
        server.requests_to("/tagging").len(),
        2,
        "{:?}",
        server.requests()
    );
    assert_eq!(server.requests_to("/cloudcontrol").len(), 2);
}

#[test]
fn all_regions_an_account_cannot_use_is_a_failure_not_an_empty_sweep() {
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/ec2" => (200, regions_xml()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("all-regions-failed");
    let mut env = aws_env(&server);
    env.insert(
        "MERIDIAN_LAB_AWS_EC2_ENDPOINT",
        format!("{}/ec2", server.endpoint),
    );
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--all-regions",
            "--output",
            "json",
        ],
    );
    // The tagging API answers 404 here, so each enabled region is a failure
    // rather than a silent zero.
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(result["ok"], false, "{result:#}");
    let notes = result["providerNotes"].as_array().expect("the notes");
    assert_eq!(notes.len(), 2, "{result:#}");
    assert_eq!(notes[0]["outcome"], "failed", "{result:#}");
}

#[test]
fn all_regions_with_a_cloud_that_has_none_is_refused() {
    let dir = scratch("all-regions-azure");
    let out = meridian(
        &dir,
        &[],
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "azure",
            "--all-regions",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("--all-regions asks every AWS region"),
        "{}",
        text(&out)
    );
}

#[test]
fn all_regions_and_a_named_region_are_refused_together() {
    let dir = scratch("all-regions-conflict");
    let out = meridian(
        &dir,
        &[],
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--all-regions",
            "--region",
            "eu-west-1",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    let printed = text(&out);
    assert!(
        printed.contains("--all-regions") && printed.contains("--region"),
        "{printed}"
    );
}

#[test]
fn all_regions_alone_needs_by_tag() {
    let dir = scratch("all-regions-alone");
    let out = meridian(&dir, &[], &["lab", "sweep", "--all-regions"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("need --by-tag"), "{}", text(&out));
}

#[test]
fn a_region_list_with_nothing_in_it_is_a_failure_not_an_empty_sweep() {
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/ec2" => (200, "<DescribeRegionsResponse/>".to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("all-regions-empty");
    let mut env = aws_env(&server);
    env.insert(
        "MERIDIAN_LAB_AWS_EC2_ENDPOINT",
        format!("{}/ec2", server.endpoint),
    );
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--all-regions",
            "--output",
            "json",
        ],
    );
    // Nothing was asked of the tagging API: an answer naming no region must
    // not read as "the account has nothing left".
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(result["ok"], false, "{result:#}");
    let notes = result["providerNotes"].as_array().expect("the notes");
    assert_eq!(notes[0]["outcome"], "failed", "{result:#}");
    let reason = notes[0]["reason"].as_str().unwrap_or("");
    assert!(
        reason.contains("no region this account has enabled"),
        "{reason}"
    );
    assert!(
        server.requests_to("/tagging").is_empty(),
        "no region was named, so nothing was swept: {:?}",
        server.requests()
    );
}

#[test]
fn by_tag_at_zero_seconds_needs_a_run_and_asks_no_cloud() {
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (200, tagging_page("arn:aws:s3:::other-runner", now() + 3600)),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("zero-needs-run");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--older-than",
            "0s",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(
        text(&out).contains("--by-tag with --older-than 0s needs --run"),
        "{}",
        text(&out)
    );
    assert!(server.requests().is_empty(), "{:?}", server.requests());
}

#[test]
fn a_run_limits_the_sweep_to_that_runs_resources() {
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (
            200,
            serde_json::json!({
                "PaginationToken": "",
                "ResourceTagMappingList": [
                    {
                        "ResourceARN": "arn:aws:s3:::mine",
                        "Tags": [
                            { "Key": "meridian-lab-run", "Value": "nightly-a1-2" },
                            { "Key": "meridian-lab-expires", "Value": (now() + 3600).to_string() },
                        ],
                    },
                    {
                        "ResourceARN": "arn:aws:s3:::another-runners",
                        "Tags": [
                            { "Key": "meridian-lab-run", "Value": "nightly-b2-1" },
                            { "Key": "meridian-lab-expires", "Value": (now() + 3600).to_string() },
                        ],
                    },
                ],
            })
            .to_string(),
        ),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("run-filter");
    let env = aws_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--older-than",
            "0s",
            "--run",
            "nightly-a1",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    let found = result["discoveredByTag"].as_array().expect("the list");
    assert_eq!(found.len(), 1, "{result:#}");
    assert_eq!(found[0]["resourceId"], "arn:aws:s3:::mine");
    assert_eq!(found[0]["outcome"], "destroyed");
    let deletes = server.requests_to("/cloudcontrol");
    assert_eq!(deletes.len(), 1, "{:?}", server.requests());
    assert!(deletes[0].body.contains("\"mine\""), "{}", deletes[0].body);
    assert_eq!(result["runsUnmatched"], serde_json::json!([]), "{result:#}");
}

#[test]
fn a_run_that_matches_nothing_is_reported() {
    let server = FakeServer::start(Box::new(|path, _body| match path {
        "/tagging" => (
            200,
            serde_json::json!({
                "PaginationToken": "",
                "ResourceTagMappingList": [
                    {
                        "ResourceARN": "arn:aws:s3:::mine",
                        "Tags": [
                            { "Key": "meridian-lab-run", "Value": "l0c3d51ee-1" },
                            { "Key": "meridian-lab-expires", "Value": (now() + 3600).to_string() },
                        ],
                    },
                ],
            })
            .to_string(),
        ),
        "/cloudcontrol" => (200, SUCCESS.to_owned()),
        other => (404, format!("{other} was not asked for")),
    }));
    let dir = scratch("run-unmatched");
    let env = aws_env(&server);
    let args = |output: &'static str| {
        vec![
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--older-than",
            "0s",
            "--run",
            "l0c3d51ee",
            "--run",
            "l0c3d51ee-1",
            "--run",
            "l0000beef",
            "--output",
            output,
        ]
    };
    let out = meridian(&dir, &pairs(&env), &args("json"));
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(
        result["runsUnmatched"],
        serde_json::json!(["l0000beef"]),
        "{result:#}"
    );
    let out = meridian(&dir, &pairs(&env), &args("text"));
    assert!(out.status.success(), "{}", text(&out));
    let shown = text(&out);
    assert!(shown.contains("no match   --run l0000beef"), "{shown}");
    assert!(!shown.contains("--run l0c3d51ee:"), "{shown}");
}

#[test]
fn a_run_on_its_own_needs_by_tag() {
    let dir = scratch("run-alone");
    let out = meridian(&dir, &[], &["lab", "sweep", "--run", "nightly-a1"]);
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("need --by-tag"), "{}", text(&out));
}

/// Stands in for Cloud Asset Inventory, Compute Engine, Cloud Storage and
/// Google's token endpoints, answering `results` to the label search.
fn gcp_server(results: Json) -> FakeServer {
    FakeServer::start(Box::new(move |path, _body| {
        if path.starts_with("/token/v1/token") {
            (
                200,
                r#"{"access_token":"federated","token_type":"Bearer"}"#.to_owned(),
            )
        } else if path.starts_with("/token/v1/projects/-/serviceAccounts/") {
            (
                200,
                r#"{"accessToken":"impersonated","expireTime":"2030-01-01T00:00:00Z"}"#.to_owned(),
            )
        } else if path.starts_with("/asset/v1/projects/p:searchAllResources?") {
            (200, serde_json::json!({ "results": results }).to_string())
        } else if path == "/compute/compute/v1/projects/p/zones/z/instances/web" {
            (200, r#"{"name":"op-1","status":"RUNNING"}"#.to_owned())
        } else if path == "/compute/compute/v1/projects/p/zones/z/operations/op-1" {
            (200, r#"{"name":"op-1","status":"DONE"}"#.to_owned())
        } else if path == "/storage/storage/v1/b/logs-1" {
            (204, String::new())
        } else {
            (400, format!("{path} was not asked for"))
        }
    }))
}

fn gcp_env(server: &FakeServer) -> BTreeMap<&'static str, String> {
    BTreeMap::from([
        ("GOOGLE_OAUTH_ACCESS_TOKEN", "token".to_owned()),
        ("GOOGLE_CLOUD_PROJECT", "p".to_owned()),
        ("MERIDIAN_LAB_SWEEP_WAIT_SECONDS", "30".to_owned()),
        (
            "MERIDIAN_LAB_GCP_TOKEN_ENDPOINT",
            format!("{}/token", server.endpoint),
        ),
        (
            "MERIDIAN_LAB_GCP_ASSET_ENDPOINT",
            format!("{}/asset", server.endpoint),
        ),
        (
            "MERIDIAN_LAB_GCP_COMPUTE_ENDPOINT",
            format!("{}/compute", server.endpoint),
        ),
        (
            "MERIDIAN_LAB_GCP_STORAGE_ENDPOINT",
            format!("{}/storage", server.endpoint),
        ),
    ])
}

fn gcp_result(name: &str, kind: &str, expires: u64) -> Json {
    serde_json::json!({
        "name": name,
        "assetType": kind,
        "project": "projects/123",
        "labels": {
            "meridian-lab-run": "nightly-1",
            "meridian-lab-cell": "2",
            "meridian-lab-expires": expires.to_string(),
        },
    })
}

#[test]
fn a_google_cloud_resource_is_found_by_label_and_deleted_through_its_service() {
    let server = gcp_server(serde_json::json!([
        gcp_result(
            "//storage.googleapis.com/projects/_/buckets/logs-1",
            "storage.googleapis.com/Bucket",
            1
        ),
        gcp_result(
            "//container.googleapis.com/projects/p/locations/z/clusters/c",
            "container.googleapis.com/Cluster",
            1
        ),
        gcp_result(
            "//compute.googleapis.com/projects/p/zones/z/instances/web",
            "compute.googleapis.com/Instance",
            1
        ),
        gcp_result(
            "//compute.googleapis.com/projects/p/zones/z/disks/data",
            "compute.googleapis.com/Disk",
            now() + 3600
        ),
    ]));
    let dir = scratch("gcp");
    let env = gcp_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "gcp",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    let outcome = |id: &str| {
        result["discoveredByTag"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["resourceId"].as_str().unwrap().ends_with(id))
            .unwrap_or_else(|| panic!("{id} was found: {result:#}"))
            .clone()
    };
    assert_eq!(
        outcome("instances/web")["outcome"],
        "destroyed",
        "{result:#}"
    );
    assert_eq!(outcome("instances/web")["provider"], "gcp", "{result:#}");
    assert_eq!(
        outcome("buckets/logs-1")["outcome"],
        "destroyed",
        "{result:#}"
    );
    assert_eq!(outcome("disks/data")["outcome"], "not-due", "{result:#}");
    let cluster = outcome("clusters/c");
    assert_eq!(cluster["outcome"], "failed", "{result:#}");
    assert_eq!(
        cluster["error"], "no delete for container.googleapis.com/Cluster",
        "{result:#}"
    );
    assert_eq!(result["summary"]["byTag"]["destroyed"], 2, "{result:#}");

    let requests = server.requests();
    let search = requests
        .iter()
        .find(|r| r.path.starts_with("/asset/"))
        .expect("Cloud Asset Inventory was asked");
    assert!(
        search.path.contains("query=labels.meridian-lab-run%3A%2A"),
        "{}",
        search.path
    );
    assert_eq!(
        search.headers.get("authorization").map(String::as_str),
        Some("Bearer token")
    );
    let deletes: Vec<&str> = requests
        .iter()
        .filter(|r| r.method == "DELETE")
        .map(|r| r.path.as_str())
        .collect();
    assert_eq!(
        deletes,
        [
            "/compute/compute/v1/projects/p/zones/z/instances/web",
            "/storage/storage/v1/b/logs-1"
        ],
        "the instance goes first, and nothing is deleted without a delete for its type"
    );
    assert!(
        requests
            .iter()
            .any(|r| r.method == "GET" && r.path.ends_with("/zones/z/operations/op-1")),
        "the operation was followed to DONE: {requests:?}"
    );
}

#[test]
fn a_federated_credential_is_exchanged_then_impersonated_before_google_cloud_is_asked() {
    let server = gcp_server(serde_json::json!([]));
    let dir = scratch("gcp-federated");
    let subject = dir.join("subject.jwt");
    fs::write(&subject, "subject-jwt\n").unwrap();
    let file = dir.join("credentials.json");
    fs::write(
        &file,
        serde_json::json!({
            "type": "external_account",
            "audience": "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/lab/providers/github",
            "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
            "token_url": "https://sts.googleapis.com/v1/token",
            "service_account_impersonation_url": "https://iamcredentials.googleapis.com/v1/projects/-/serviceAccounts/sweep@p.iam.gserviceaccount.com:generateAccessToken",
            "credential_source": { "file": subject.to_str().unwrap() },
        })
        .to_string(),
    )
    .unwrap();
    let mut env = gcp_env(&server);
    env.remove("GOOGLE_OAUTH_ACCESS_TOKEN");
    env.remove("GOOGLE_CLOUD_PROJECT");
    env.insert(
        "GOOGLE_APPLICATION_CREDENTIALS",
        file.to_str().unwrap().to_owned(),
    );
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "gcp",
            "--project",
            "p",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(
        result["discoveredByTag"],
        serde_json::json!([]),
        "{result:#}"
    );

    let sts = server.requests_to("/token/v1/token");
    assert_eq!(sts.len(), 1, "{:?}", server.requests());
    assert!(
        sts[0].body.contains("subject_token=subject-jwt")
            && sts[0].body.contains("grant-type%3Atoken-exchange"),
        "{}",
        sts[0].body
    );
    let impersonation = server
        .requests()
        .into_iter()
        .find(|r| r.path.ends_with(":generateAccessToken"))
        .expect("the service account was impersonated");
    assert_eq!(
        impersonation
            .headers
            .get("authorization")
            .map(String::as_str),
        Some("Bearer federated")
    );
    let search = server
        .requests()
        .into_iter()
        .find(|r| r.path.starts_with("/asset/"))
        .expect("Cloud Asset Inventory was asked");
    assert_eq!(
        search.headers.get("authorization").map(String::as_str),
        Some("Bearer impersonated")
    );
}

#[test]
fn google_cloud_without_a_credential_is_skipped_and_asked_nothing() {
    let dir = scratch("gcp-skipped");
    let out = meridian(
        &dir,
        &[],
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "gcp",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    assert_eq!(result["providerNotes"][0]["provider"], "gcp", "{result:#}");
    assert_eq!(
        result["providerNotes"][0]["outcome"], "skipped",
        "{result:#}"
    );
    assert!(
        result["providerNotes"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("GOOGLE_APPLICATION_CREDENTIALS"),
        "{result:#}"
    );
}

#[test]
fn a_project_without_google_cloud_is_refused() {
    let dir = scratch("gcp-project");
    let out = meridian(
        &dir,
        &[],
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "aws",
            "--project",
            "p",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{}", text(&out));
    assert!(text(&out).contains("--provider gcp"), "{}", text(&out));
}

#[test]
fn an_instance_a_group_made_is_left_for_the_group_and_not_destroyed() {
    let server = FakeServer::start(Box::new(|path, _body| {
        if path.starts_with("/asset/v1/projects/p:searchAllResources?") {
            let results = serde_json::json!([gcp_result(
                "//compute.googleapis.com/projects/p/zones/z/instances/web-abcd",
                "compute.googleapis.com/Instance",
                1
            )]);
            (200, serde_json::json!({ "results": results }).to_string())
        } else if path == "/compute/compute/v1/projects/p/zones/z/instances/web-abcd" {
            (
                200,
                serde_json::json!({
                    "name": "web-abcd",
                    "metadata": { "items": [
                        { "key": "created-by", "value": "projects/1/zones/z/instanceGroupManagers/web" }
                    ]},
                })
                .to_string(),
            )
        } else {
            (400, format!("{path} was not asked for"))
        }
    }));
    let dir = scratch("gcp-managed");
    let env = gcp_env(&server);
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "gcp",
            "--output",
            "json",
        ],
    );
    assert_eq!(out.status.code(), Some(1), "{}", text(&out));
    let result = valid(&out, "lab-sweep.schema.json");
    let swept = &result["discoveredByTag"][0];
    assert_eq!(swept["outcome"], "failed", "{result:#}");
    assert!(
        swept["error"]
            .as_str()
            .unwrap()
            .starts_with("managed by projects/1/zones/z/instanceGroupManagers/web"),
        "{result:#}"
    );
    assert!(
        server.requests().iter().all(|r| r.method != "DELETE"),
        "a managed instance is never deleted on its own: {:?}",
        server.requests()
    );
}

#[test]
fn a_minted_token_the_cloud_refuses_is_minted_again_once() {
    let searches = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&searches);
    let server = FakeServer::start(Box::new(move |path, _body| {
        if path.starts_with("/token/v1/token") {
            (200, r#"{"access_token":"federated"}"#.to_owned())
        } else if path.starts_with("/asset/v1/projects/p:searchAllResources?") {
            if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                (
                    401,
                    r#"{"error":{"code":401,"message":"expired"}}"#.to_owned(),
                )
            } else {
                (200, r#"{"results":[]}"#.to_owned())
            }
        } else {
            (400, format!("{path} was not asked for"))
        }
    }));
    let dir = scratch("gcp-renew");
    let subject = dir.join("subject.jwt");
    fs::write(&subject, "subject-jwt").unwrap();
    let file = dir.join("credentials.json");
    fs::write(
        &file,
        serde_json::json!({
            "type": "external_account",
            "audience": "//iam.googleapis.com/projects/1/locations/global/workloadIdentityPools/lab/providers/github",
            "subject_token_type": "urn:ietf:params:oauth:token-type:jwt",
            "token_url": "https://sts.googleapis.com/v1/token",
            "credential_source": { "file": subject.to_str().unwrap() },
        })
        .to_string(),
    )
    .unwrap();
    let mut env = gcp_env(&server);
    env.remove("GOOGLE_OAUTH_ACCESS_TOKEN");
    env.insert(
        "GOOGLE_APPLICATION_CREDENTIALS",
        file.to_str().unwrap().to_owned(),
    );
    let out = meridian(
        &dir,
        &pairs(&env),
        &[
            "lab",
            "sweep",
            "--by-tag",
            "--provider",
            "gcp",
            "--output",
            "json",
        ],
    );
    assert!(out.status.success(), "{}", text(&out));
    assert_eq!(
        searches.load(Ordering::SeqCst),
        2,
        "{:?}",
        server.requests()
    );
    assert_eq!(server.requests_to("/token/v1/token").len(), 2);
}
