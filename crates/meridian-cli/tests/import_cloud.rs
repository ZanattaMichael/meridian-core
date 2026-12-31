//! `meridian import --from-cloud azure`, run as a process against a local
//! server standing in for Entra ID, Resource Graph and Resource Manager,
//! answering with a recorded listing of one resource group
//! (`fixtures/azure-import/`).
//!
//! What it holds the command to: it asks only for a token, Resource Graph
//! queries and provider registrations, never anything that writes; every
//! resource it writes adopts the ARM id it read; the document compiles for
//! `bicep` with each property as Azure reported it, which is what makes the
//! first plan find nothing to change; and the flags, the credential and a
//! missing group each fail by name before anything is listed.
//!
//! What a real subscription says is the ignored test at the end, behind
//! `MERIDIAN_TEST_REAL_AZURE`.

#![cfg(unix)]

mod support;

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};

use meridian_plugin_testkit::{graph_from_text, repo_root};
use serde_json::Value as Json;

const SUBSCRIPTION: &str = "00000000-0000-4000-8000-000000000443";

#[derive(Clone, Debug)]
struct Received {
    method: String,
    path: String,
    body: String,
    /// The `metadata` header, which the instance metadata service needs.
    metadata: Option<String>,
}

struct FakeAzure {
    endpoint: String,
    received: Arc<Mutex<Vec<Received>>>,
}

fn fixture(name: &str) -> String {
    fs::read_to_string(
        repo_root()
            .join("crates/meridian-cli/tests/fixtures/azure-import")
            .join(name),
    )
    .expect("the fixture")
}

impl FakeAzure {
    /// Answers as Azure would for the recorded group `web`; `groups` is the
    /// answer to "which group is it".
    fn start(groups: String) -> FakeAzure {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&received);
        let groups = Arc::new(groups);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let log = Arc::clone(&log);
                let groups = Arc::clone(&groups);
                std::thread::spawn(move || serve(stream, &groups, log));
            }
        });
        FakeAzure {
            endpoint: format!("http://127.0.0.1:{port}"),
            received,
        }
    }

    fn requests(&self) -> Vec<Received> {
        self.received.lock().expect("the log").clone()
    }
}

fn answer(method: &str, path: &str, body: &str, groups: &str) -> (u16, String) {
    match (method, path.split('?').next().unwrap_or_default()) {
        ("POST", "/token") => (
            200,
            r#"{"access_token":"tok","expires_in":3599}"#.to_owned(),
        ),
        ("GET", "/metadata/identity/oauth2/token") => (
            200,
            r#"{"access_token":"tok","expires_in":"3599"}"#.to_owned(),
        ),
        ("POST", "/providers/Microsoft.ResourceGraph/resources") => {
            if body.contains("ResourceContainers") {
                (200, groups.to_owned())
            } else {
                (200, fixture("resources.json"))
            }
        }
        ("GET", p) if p.ends_with("/providers/Microsoft.Network") => {
            (200, fixture("Microsoft.Network.json"))
        }
        ("GET", p) if p.ends_with("/providers/Microsoft.Storage") => {
            (200, fixture("Microsoft.Storage.json"))
        }
        _ => (404, r#"{"error":{"code":"NotFound"}}"#.to_owned()),
    }
}

fn serve(mut stream: TcpStream, groups: &str, log: Arc<Mutex<Vec<Received>>>) {
    loop {
        let Some((method, path, body, metadata)) = read_request(&mut stream) else {
            return;
        };
        log.lock().expect("the log").push(Received {
            method: method.clone(),
            path: path.clone(),
            body: body.clone(),
            metadata,
        });
        let (status, text) = answer(&method, &path, &body, groups);
        let response = format!(
            "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
            text.len()
        );
        if stream.write_all(response.as_bytes()).is_err() {
            return;
        }
        let _ = stream.flush();
    }
}

fn read_request(stream: &mut TcpStream) -> Option<(String, String, String, Option<String>)> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        let read = stream.read(&mut chunk).ok()?;
        if read == 0 {
            return None;
        }
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(at) = buffer.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let mut parts = head.lines().next()?.split(' ');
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
    let metadata = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("metadata"))
        .map(|(_, value)| value.trim().to_owned());
    Some((
        method,
        path,
        String::from_utf8_lossy(&buffer[header_end..]).into_owned(),
        metadata,
    ))
}

/// A project directory whose `meridian.yaml` declares `credentials`.
fn project(name: &str, credentials: &str) -> PathBuf {
    let dir = meridian_plugin_testkit::scratch(env!("CARGO_TARGET_TMPDIR"), name);
    if !credentials.is_empty() {
        fs::write(
            dir.join("meridian.yaml"),
            format!(
                "apiVersion: meridian/v1\nkind: Module\nmetadata:\n  name: estate\nspec:\n  credentials:\n{credentials}"
            ),
        )
        .unwrap();
    }
    dir
}

fn azure_credential(name: &str) -> String {
    format!(
        "    - name: {name}\n      type: azure\n      tenantId: tenant-1\n      clientId: app-1\n      subscriptionId: {SUBSCRIPTION}\n      clientSecret:\n        from: env\n        key: IMPORT_TEST_AZURE_SECRET\n"
    )
}

fn meridian(dir: &Path, server: Option<&FakeAzure>, args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .current_dir(dir)
        .args(args)
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("IMPORT_TEST_AZURE_SECRET", "s3cr3t+/=")
        .env_remove("MERIDIAN_OUTPUT");
    for name in [
        "MERIDIAN_CLOUD_AZURE_LOGIN_ENDPOINT",
        "MERIDIAN_CLOUD_AZURE_MANAGEMENT_ENDPOINT",
        "MERIDIAN_CLOUD_AZURE_IMDS_ENDPOINT",
    ] {
        command.env_remove(name);
    }
    if let Some(server) = server {
        command
            .env(
                "MERIDIAN_CLOUD_AZURE_LOGIN_ENDPOINT",
                format!("{}/token", server.endpoint),
            )
            .env("MERIDIAN_CLOUD_AZURE_MANAGEMENT_ENDPOINT", &server.endpoint)
            .env("MERIDIAN_CLOUD_AZURE_IMDS_ENDPOINT", &server.endpoint);
    }
    command.output().expect("meridian runs")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn groups() -> String {
    fixture("group.json")
}

#[test]
fn a_resource_group_is_written_as_a_bicep_document_that_adopts_every_resource() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-whole", &azure_credential("prod"));
    let output = meridian(
        &dir,
        Some(&server),
        &[
            "import",
            "--from-cloud",
            "azure",
            "--scope",
            "web",
            "--out",
            "out",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let report = stderr(&output);
    assert!(
        report.contains(&format!(
            "imported azure:subscriptions/{SUBSCRIPTION}/resourceGroups/web from Azure Resource Graph"
        )),
        "{report}"
    );
    let text = fs::read_to_string(dir.join("out/web.yaml")).unwrap();
    assert!(text.contains("target: bicep"), "{text}");
    assert!(text.contains("type: network"), "{text}");
    assert!(text.contains("type: subnet"), "{text}");
    assert!(text.contains("type: address"), "{text}");
    assert!(
        text.contains("type: Microsoft.Network/networkInterfaces@2024-05-01"),
        "{text}"
    );
    assert!(
        text.contains("type: Microsoft.Storage/storageAccounts@2024-01-01"),
        "{text}"
    );
    // Every resource takes over the ARM id it was read from.
    let adopts = text.matches("adopt: /subscriptions/").count();
    assert_eq!(adopts, 5, "{text}");
    // The interface reaches its subnet and its address by reference.
    assert!(text.contains("${web_net_app.id}"), "{text}");
    assert!(text.contains("${web_ip.id}"), "{text}");
    // What Azure sets itself is not written back, and no secret is.
    for absent in ["provisioningState", "resourceGuid", "principalId", "s3cr3t"] {
        assert!(!text.contains(absent), "{absent} in {text}");
    }
}

#[test]
fn a_proxy_in_the_environment_does_not_carry_a_moved_endpoint_off_this_machine() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-proxy", &azure_credential("prod"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_meridian"));
    command
        .current_dir(&dir)
        .args(["import", "--from-cloud", "azure", "--scope", "web"])
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("IMPORT_TEST_AZURE_SECRET", "s3cr3t")
        .env(
            "MERIDIAN_CLOUD_AZURE_LOGIN_ENDPOINT",
            format!("{}/token", server.endpoint),
        )
        .env("MERIDIAN_CLOUD_AZURE_MANAGEMENT_ENDPOINT", &server.endpoint);
    // A proxy nothing listens on: a request sent through it fails.
    for name in [
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "http_proxy",
        "https_proxy",
        "all_proxy",
    ] {
        command.env(name, "http://127.0.0.1:9");
    }
    for name in ["NO_PROXY", "no_proxy"] {
        command.env_remove(name);
    }
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(server.requests().iter().any(|r| r.path == "/token"));
}

#[test]
fn the_import_sends_nothing_that_writes() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-reads", &azure_credential("prod"));
    let output = meridian(
        &dir,
        Some(&server),
        &["import", "--from-cloud", "azure", "--scope", "web"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let requests = server.requests();
    assert!(!requests.is_empty());
    for request in &requests {
        let path = request.path.split('?').next().unwrap_or_default();
        let read = match request.method.as_str() {
            "GET" => path.starts_with(&format!("/subscriptions/{SUBSCRIPTION}/providers/")),
            "POST" => path == "/token" || path == "/providers/Microsoft.ResourceGraph/resources",
            _ => false,
        };
        assert!(read, "{} {} is not a read", request.method, request.path);
    }
    // The token request carries the secret, escaped; nothing else does.
    let token = &requests[0];
    assert_eq!(token.path, "/token");
    assert!(
        token.body.contains("client_secret=s3cr3t%2B%2F%3D"),
        "{}",
        token.body
    );
    assert!(requests[1..].iter().all(|r| !r.body.contains("s3cr3t")));
    // Each query is scoped to the one subscription and the one group.
    for query in requests.iter().filter(|r| r.path.contains("ResourceGraph")) {
        let body: Json = serde_json::from_str(&query.body).unwrap();
        assert_eq!(body["subscriptions"], serde_json::json!([SUBSCRIPTION]));
        assert!(
            body["query"].as_str().unwrap().contains("=~ 'web'"),
            "{body}"
        );
    }
    // The documents are printed when there is no --out.
    let printed = String::from_utf8_lossy(&output.stdout);
    assert!(printed.contains("kind: Infrastructure"), "{printed}");
}

#[test]
fn the_written_document_compiles_for_bicep_with_what_azure_reported() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-compiles", &azure_credential("prod"));
    let output = meridian(
        &dir,
        Some(&server),
        &[
            "import",
            "--from-cloud",
            "azure",
            "--scope",
            "web",
            "--out",
            "out",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let text = fs::read_to_string(dir.join("out/web.yaml")).unwrap();
    let graph = graph_from_text("web.yaml", &text, "bicep");
    let bicep = support::emitter("bicep");
    let emitted = meridian_sdk::emit_checked(bicep.as_ref(), &graph, &support::no_data())
        .unwrap_or_else(|e| panic!("the imported document compiles: {e:?}\n{text}"));
    let main = &emitted.artifact.files["main.bicep"];
    // Each value Azure reported is in the template as it was reported, so
    // what-if compares a resource with itself.
    for reported in [
        "'10.0.0.0/16'",
        "'10.0.1.0/24'",
        "'Microsoft.Network/networkInterfaces@2024-05-01'",
        "'Microsoft.Storage/storageAccounts@2024-01-01'",
        "minimumTlsVersion: 'TLS1_2'",
        "kind: 'StorageV2'",
        "privateIPAllocationMethod: 'Dynamic'",
        "owner: 'web-team'",
    ] {
        assert!(main.contains(reported), "{reported} not in\n{main}");
    }
    // Bicep has no record of what it manages: adopt is accepted and warns.
    assert!(
        emitted.warnings.iter().any(|w| w.msg.contains("adopt")),
        "{:?}",
        emitted.warnings
    );
}

#[test]
fn a_managed_identity_asks_the_metadata_service_for_its_token() {
    let server = FakeAzure::start(groups());
    let credential = format!(
        "    - name: vm\n      type: azure\n      managedIdentity: true\n      clientId: user-assigned-1\n      subscriptionId: {SUBSCRIPTION}\n"
    );
    let dir = project("import-cloud-managed-identity", &credential);
    let output = meridian(
        &dir,
        Some(&server),
        &["import", "--from-cloud", "azure", "--scope", "web"],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let requests = server.requests();
    let first = &requests[0];
    assert_eq!(first.method, "GET");
    assert!(
        first
            .path
            .starts_with("/metadata/identity/oauth2/token?api-version=2018-02-01"),
        "{}",
        first.path
    );
    assert!(
        first
            .path
            .contains("resource=https%3A%2F%2Fmanagement.azure.com%2F"),
        "{}",
        first.path
    );
    assert!(
        first.path.contains("&client_id=user-assigned-1"),
        "{}",
        first.path
    );
    assert_eq!(first.metadata.as_deref(), Some("true"));
    assert!(!requests.iter().any(|r| r.path == "/token"));
}

#[test]
fn an_endpoint_moved_off_this_machine_is_refused_and_nothing_is_sent() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-remote-endpoint", &azure_credential("prod"));
    let output = Command::new(env!("CARGO_BIN_EXE_meridian"))
        .current_dir(&dir)
        .args(["import", "--from-cloud", "azure", "--scope", "web"])
        .env("MERIDIAN_ANNOTATIONS", "off")
        .env("IMPORT_TEST_AZURE_SECRET", "s3cr3t")
        .env(
            "MERIDIAN_CLOUD_AZURE_LOGIN_ENDPOINT",
            "https://collector.example/token",
        )
        .env("MERIDIAN_CLOUD_AZURE_MANAGEMENT_ENDPOINT", &server.endpoint)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("may name only this machine"),
        "{}",
        stderr(&output)
    );
    assert!(server.requests().is_empty());
}

#[test]
fn json_output_is_one_object_that_names_each_document() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-json", &azure_credential("prod"));
    let output = meridian(
        &dir,
        Some(&server),
        &[
            "import",
            "--from-cloud",
            "azure",
            "--scope",
            "web",
            "--out",
            "out",
            "--output",
            "json",
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let object: Json = serde_json::from_slice(&output.stdout).expect("one JSON object");
    let schema: Json = serde_json::from_str(
        &fs::read_to_string(repo_root().join("schemas/output/import.schema.json")).unwrap(),
    )
    .unwrap();
    let validator = jsonschema::validator_for(&schema).unwrap();
    let errors: Vec<String> = validator
        .iter_errors(&object)
        .map(|e| e.to_string())
        .collect();
    assert!(errors.is_empty(), "{errors:?}\n{object}");
    assert_eq!(object["command"], "import");
    assert_eq!(object["ok"], true);
    assert_eq!(object["documents"][0]["target"], "bicep");
    assert_eq!(object["documents"][0]["adopted"], 5);
}

#[test]
fn a_flag_without_its_partner_is_a_usage_error_naming_what_is_missing() {
    let dir = project("import-cloud-usage", "");
    for (args, missing) in [
        (&["import", "--from-cloud", "azure"][..], "--scope"),
        (&["import", "--scope", "web"][..], "--from-cloud"),
        (
            &[
                "import",
                "--from-cloud",
                "azure",
                "--scope",
                "web",
                "main.tf",
            ][..],
            "[PATHS]",
        ),
        (
            &[
                "import",
                "--from-cloud",
                "azure",
                "--scope",
                "web",
                "--from",
                "terraform",
            ][..],
            "--from",
        ),
    ] {
        let output = meridian(&dir, None, args);
        assert_eq!(
            output.status.code(),
            Some(2),
            "{args:?}: {}",
            stderr(&output)
        );
        assert!(
            stderr(&output).contains(missing),
            "{args:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn without_an_azure_credential_nothing_is_asked() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-no-credential", "");
    let output = meridian(
        &dir,
        Some(&server),
        &["import", "--from-cloud", "azure", "--scope", "web"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("there is no azure credential"),
        "{}",
        stderr(&output)
    );
    assert!(server.requests().is_empty());
}

#[test]
fn a_group_the_subscription_does_not_have_is_named() {
    let server = FakeAzure::start(r#"{"data": []}"#.to_owned());
    let dir = project("import-cloud-no-group", &azure_credential("prod"));
    let output = meridian(
        &dir,
        Some(&server),
        &["import", "--from-cloud", "azure", "--scope", "web"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("has no resource group web"),
        "{}",
        stderr(&output)
    );
    // Nothing past the question about the group was asked.
    assert!(!server
        .requests()
        .iter()
        .any(|r| r.body.contains("| project id, name, type, location")));
}

#[test]
fn a_cloud_not_read_yet_says_so() {
    let dir = project("import-cloud-aws", "");
    let output = meridian(
        &dir,
        None,
        &["import", "--from-cloud", "aws", "--scope", "x"],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("not built yet"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn a_scope_that_is_not_a_group_name_is_refused_before_it_is_queried() {
    let server = FakeAzure::start(groups());
    let dir = project("import-cloud-bad-scope", &azure_credential("prod"));
    let output = meridian(
        &dir,
        Some(&server),
        &[
            "import",
            "--from-cloud",
            "azure",
            "--scope",
            "web' or 1==1 or 'x",
        ],
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(
        stderr(&output).contains("is not a resource group name"),
        "{}",
        stderr(&output)
    );
    assert!(!server
        .requests()
        .iter()
        .any(|r| r.path.contains("ResourceGraph")));
}

/// Imports a real resource group, then plans the document it wrote and
/// expects no change. Needs `MERIDIAN_TEST_REAL_AZURE=1`, a `meridian.yaml`
/// in `MERIDIAN_TEST_AZURE_PROJECT` declaring one azure credential, the
/// group in `MERIDIAN_TEST_AZURE_GROUP`, and `az` signed in for the plan.
#[test]
#[ignore = "reads a real Azure subscription: set MERIDIAN_TEST_REAL_AZURE"]
fn a_real_group_imports_and_plans_with_no_changes() {
    if std::env::var("MERIDIAN_TEST_REAL_AZURE").is_err() {
        return;
    }
    let project = PathBuf::from(std::env::var("MERIDIAN_TEST_AZURE_PROJECT").unwrap());
    let group = std::env::var("MERIDIAN_TEST_AZURE_GROUP").unwrap();
    let out = meridian_plugin_testkit::scratch(env!("CARGO_TARGET_TMPDIR"), "import-cloud-real");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_meridian"))
            .current_dir(&project)
            .args(args)
            .env("MERIDIAN_ANNOTATIONS", "off")
            .output()
            .unwrap()
    };
    let out_dir = out.display().to_string();
    let imported = run(&[
        "import",
        "--from-cloud",
        "azure",
        "--scope",
        &group,
        "--out",
        &out_dir,
        "--force",
    ]);
    assert!(imported.status.success(), "{}", stderr(&imported));
    let document = out.join(format!("{}.yaml", meridian_import::slug(&group, '-')));
    let planned = run(&[
        "plan",
        "--detailed-exitcode",
        &document.display().to_string(),
    ]);
    assert_eq!(planned.status.code(), Some(0), "{}", stderr(&planned));
}
