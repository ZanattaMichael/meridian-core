//! `Runner.Check`: what a host asks of a plugin, and what it does with the
//! answer. A check is the one call made against a step that may not work at
//! all, so the host trusts none of it: none of the document's secrets are
//! sent, the call has a deadline, and what comes back is masked and capped
//! before anyone sees it.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use meridian_plugin_host::{Client, StartOptions, EVIDENCE_LIMIT};
use meridian_sdk::{
    Artifact, CheckStatus, Credential, HeldCredential, RunContext, SecretRef, SecretValue, Secrets,
};

fn fake() -> String {
    meridian_target_fake::plugin_path()
        .to_string_lossy()
        .into_owned()
}

/// The fake plugin in the mode that stands in for a plugin which does this
/// one thing wrong.
fn start(mode: &str) -> Client {
    let mut env: Vec<(String, String)> = std::env::vars().collect();
    env.push(("FAKE_CHECK".to_owned(), mode.to_owned()));
    let options = StartOptions {
        env: Some(env),
        ..StartOptions::default()
    };
    Client::start(&fake(), &options).expect("the fake plugin starts")
}

/// A fresh work directory per test, so they can run side by side.
fn context(test: &str) -> RunContext {
    let work_dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("check")
        .join(test);
    let _ = fs::remove_dir_all(&work_dir);
    fs::create_dir_all(&work_dir).unwrap();
    RunContext {
        document: "web".to_owned(),
        host: "web01.example.com".to_owned(),
        work_dir,
        ..RunContext::default()
    }
}

fn secret(text: &str) -> SecretValue {
    SecretValue::from_reader(text.as_bytes(), 4096).expect("a secret")
}

#[test]
fn a_check_is_handed_none_of_the_steps_secrets() {
    let client = start("report-secrets");
    assert!(client.info().checks);

    let mut context = context("no-secrets");
    context.secrets = Secrets::from_values(vec![(
        SecretRef::new(1),
        "db_password".to_owned(),
        secret("hunter2-but-long-enough"),
    )]);

    let checked = client
        .check(&context, &Artifact::default(), "web01", false)
        .expect("the fake checks");
    let reported = checked
        .checks
        .iter()
        .find(|c| c.name == "secrets")
        .expect("the fake says what it was handed");
    assert_eq!(reported.detail, "none", "the step's secret was sent");
}

/// The other half of the rule: a check answers whether the step's credential
/// is accepted, so the credential crosses and nothing else the document
/// supplies does.
#[test]
fn a_check_is_handed_the_credential_and_none_of_the_documents_secrets() {
    let client = start("report-secrets");

    let mut context = context("credential");
    context.secrets = Secrets::from_values(vec![(
        SecretRef::new(1),
        "db_password".to_owned(),
        secret("hunter2-but-long-enough"),
    )]);
    context.credential = Some(HeldCredential::from_values(
        Credential {
            name: "deploy".to_owned(),
            kind: "ssh".to_owned(),
            ambient: false,
            text: BTreeMap::from([("user".to_owned(), "deploy".to_owned())]),
            flags: BTreeMap::new(),
            secret_fields: vec!["privateKey".to_owned()],
        },
        vec![(
            "privateKey".to_owned(),
            secret("-----BEGIN KEY-----but-long-enough"),
        )],
    ));

    let checked = client
        .check(&context, &Artifact::default(), "web01", false)
        .expect("the fake checks");
    let credential = checked
        .checks
        .iter()
        .find(|c| c.name == "credential")
        .expect("the fake says what credential it was handed");
    assert_eq!(
        credential.detail, "deploy privateKey",
        "the credential did not reach the check, so it cannot test it"
    );
    let secrets = checked
        .checks
        .iter()
        .find(|c| c.name == "secrets")
        .expect("the fake says what else it was handed");
    assert_eq!(secrets.detail, "none", "the step's secret was sent");
}

#[test]
fn an_endpoint_that_never_answers_is_reported_not_waited_on() {
    let client = start("hang");
    let started = Instant::now();

    let checked = client
        .check_with_timeout(
            &context("deadline"),
            &Artifact::default(),
            "web01",
            false,
            Duration::from_millis(200),
        )
        .expect("a deadline is an answer, not a failure");

    assert!(started.elapsed() < Duration::from_secs(5), "it hung");
    assert_eq!(checked.checks.len(), 1);
    let endpoint = &checked.checks[0];
    assert_eq!(endpoint.name, "endpoint");
    assert_eq!(endpoint.status, CheckStatus::Fail);
    assert_eq!(endpoint.detail, "timed out after 200 ms");
    assert!(!endpoint.fix.is_empty());
}

#[test]
fn the_host_masks_a_secret_the_plugin_echoes() {
    let client = start("leak");
    let mut context = context("masked");
    context.secrets = Secrets::from_values(vec![(
        SecretRef::new(1),
        "db_password".to_owned(),
        secret(meridian_target_fake::CHECK_LEAK),
    )]);

    let checked = client
        .check(&context, &Artifact::default(), "web01", true)
        .expect("the fake checks");

    let mut shown = String::new();
    for check in &checked.checks {
        shown.push_str(&check.name);
        shown.push_str(&check.detail);
        shown.push_str(&check.fix);
    }
    shown.push_str(&String::from_utf8_lossy(&checked.evidence));

    assert!(
        !shown.contains(meridian_target_fake::CHECK_LEAK),
        "a secret the plugin echoed reached the host: {shown}"
    );
    assert!(
        shown.contains("(sensitive)"),
        "nothing was masked at all: {shown}"
    );
}

#[test]
fn the_host_cuts_evidence_at_the_limit() {
    let client = start("flood");

    let checked = client
        .check(&context("capped"), &Artifact::default(), "web01", true)
        .expect("the fake checks");

    assert!(
        checked.evidence.len() <= EVIDENCE_LIMIT.saturating_add(64),
        "kept {} bytes",
        checked.evidence.len()
    );
    assert!(checked.evidence.ends_with(b"[evidence truncated]\n"));
}

#[test]
fn a_status_the_plugin_never_gave_is_a_warning() {
    let client = start("unstated");

    let checked = client
        .check(&context("unstated"), &Artifact::default(), "web01", false)
        .expect("the fake checks");

    assert_eq!(checked.checks[0].status, CheckStatus::Warn);
    assert_eq!(checked.checks[0].detail, "the plugin reported no status");
}
