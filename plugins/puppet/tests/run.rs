//! The running half, against stand-ins for `puppet` and `bolt`.

use std::fs;
use std::path::Path;

use meridian_plugin_testkit::{
    agent_stand_ins, artifact, credential, scratch, secrets, stand_in, KeptLog,
};
use meridian_sdk::{AgentPrograms, Artifact, ChangeAction, RunContext, Runner, SecretRef};
use meridian_target_puppet::{PuppetRunner, Transport};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

fn compiled() -> Artifact {
    artifact(&[
        ("manifests/init.pp", "class meridian_web {\n}\n"),
        ("site.pp", "node 'web01' {\n  include meridian_web\n}\n"),
    ])
}

fn context(dir: &Path, host: &str) -> RunContext {
    RunContext {
        document: "web".into(),
        host: host.into(),
        work_dir: dir.join("work"),
        ..RunContext::default()
    }
}

fn runner(dir: &Path, puppet: &str, bolt: &str) -> PuppetRunner {
    let record = |name: &str, body: &str| {
        stand_in(
            dir,
            name,
            &format!("echo \"$@\" > \"{}/{name}.args\"\n{body}", dir.display()),
        )
        .to_str()
        .unwrap()
        .to_owned()
    };
    PuppetRunner {
        puppet: record("puppet", puppet),
        bolt: record("bolt", bolt),
        transport: None,
        extra_args: Vec::new(),
        agent: AgentPrograms::default(),
    }
}

const NOOP: &str = "cat <<'OUT'
Notice: Compiled catalog for web01 in environment production in 0.05 seconds
Notice: /Stage[main]/Meridian_web/Package[app_pkg]/ensure: current_value 'absent', should be 'present' (noop)
Notice: /Stage[main]/Meridian_web/File[app_conf]/content: current_value '{sha256}aa', should be '{sha256}bb' (noop)
Notice: /Stage[main]/Meridian_web/Service[app_svc]: Would have triggered 'refresh' from 1 event
Notice: Class[Meridian_web]: Would have triggered 'refresh' from 2 events
Notice: Applied catalog in 0.03 seconds
OUT";

#[test]
fn on_the_node_itself_a_plan_is_puppet_apply_noop() {
    let dir = scratch(TMP, "local-plan");
    let log = KeptLog::default();
    let plan = runner(&dir, NOOP, "exit 9")
        .plan(&context(&dir, "localhost"), &compiled(), &log)
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("puppet.args")).unwrap().trim(),
        "apply --detailed-exitcodes --color=false --noop apply.pp"
    );
    assert_eq!(
        fs::read_to_string(dir.join("work/apply.pp")).unwrap(),
        "class meridian_web {\n}\n\ninclude meridian_web\n"
    );
    let shown: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        shown,
        [
            "create app_pkg: ensure: current_value 'absent', should be 'present' (noop)",
            "update app_conf: content: current_value '{sha256}aa', should be '{sha256}bb' (noop)",
            "update app_svc: Would have triggered 'refresh' from 1 event",
        ]
    );
    assert!(!plan.unknown);
    assert_eq!(log.text().len(), 6);
}

#[test]
fn exit_status_two_means_changed_and_four_means_failed() {
    let dir = scratch(TMP, "local-apply");
    let body = "echo \"Notice: /Stage[main]/Meridian_web/Package[app_pkg]/ensure: created\"";
    let applied = runner(&dir, &format!("{body}\nexit 2"), "exit 9")
        .apply(
            &context(&dir, "localhost"),
            &compiled(),
            &KeptLog::default(),
        )
        .unwrap();
    assert_eq!(
        applied.changes[0].to_string(),
        "create app_pkg: ensure: created"
    );
    assert_eq!(
        fs::read_to_string(dir.join("puppet.args")).unwrap().trim(),
        "apply --detailed-exitcodes --color=false apply.pp"
    );

    let err = runner(
        &dir,
        &format!("{body}\necho 'Error: Could not start Service[app_svc]' >&2\nexit 6"),
        "exit 9",
    )
    .apply(
        &context(&dir, "localhost"),
        &compiled(),
        &KeptLog::default(),
    )
    .unwrap_err();
    assert_eq!(err.msg, "puppet apply reported a failed resource");
    assert_eq!(err.exit_code, Some(6));
    assert_eq!(err.changes.len(), 1);
    assert!(err.output.contains("Could not start Service[app_svc]"));
}

const BOLT_REPORT: &str = r#"cat <<'OUT'
{"items":[{"target":"web01","action":"apply","object":null,"status":"success","value":{"report":{"status":"changed","resource_statuses":{"Package[app_pkg]":{"changed":true,"events":[{"property":"ensure","message":"created","status":"success"}]},"Service[app_svc]":{"changed":false,"events":[]}}}}}],"target_count":1,"elapsed_time":3}
OUT"#;

#[test]
fn another_host_is_reached_with_bolt() {
    let dir = scratch(TMP, "bolt-apply");
    let log = KeptLog::default();
    let applied = runner(&dir, "exit 9", BOLT_REPORT)
        .apply(&context(&dir, "web01"), &compiled(), &log)
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("bolt.args")).unwrap().trim(),
        "apply apply.pp --targets web01 --format json"
    );
    assert_eq!(applied.changes.len(), 1);
    assert_eq!(
        applied.changes[0].to_string(),
        "create app_pkg: ensure: created"
    );
    assert_eq!(log.text(), ["create app_pkg: ensure: created"]);
}

#[test]
fn a_bolt_report_that_cannot_be_read_is_not_taken_for_in_sync() {
    let dir = scratch(TMP, "bolt-unreadable");
    let plan = runner(&dir, "exit 9", "echo 'Finished on web01'")
        .plan(&context(&dir, "web01"), &compiled(), &KeptLog::default())
        .unwrap();
    assert!(plan.unknown);
    assert!(!plan.in_sync());
    assert_eq!(
        fs::read_to_string(dir.join("bolt.args")).unwrap().trim(),
        "apply apply.pp --targets web01 --format json --noop"
    );
}

#[test]
fn the_transport_can_be_forced_and_a_bolt_failure_keeps_its_output() {
    let dir = scratch(TMP, "bolt-failed");
    let mut forced = runner(
        &dir,
        "exit 9",
        "echo '{\"items\":[]}'\necho 'Failed to connect to web01' >&2\nexit 2",
    );
    forced.transport = Some(Transport::Bolt);
    let err = forced
        .apply(
            &context(&dir, "localhost"),
            &compiled(),
            &KeptLog::default(),
        )
        .unwrap_err();
    assert_eq!(err.msg, "bolt apply failed");
    assert!(err.output.contains("Failed to connect to web01"));
}

#[test]
fn an_artifact_from_another_plugin_is_refused() {
    let dir = scratch(TMP, "foreign");
    let err = runner(&dir, "exit 9", "exit 9")
        .plan(
            &context(&dir, "localhost"),
            &artifact(&[("playbook.yml", "")]),
            &KeptLog::default(),
        )
        .unwrap_err();
    assert!(err
        .msg
        .starts_with("the artifact has no manifests/init.pp and site.pp"));
}

#[test]
fn a_target_bolt_would_read_as_an_option_is_refused_before_it_runs() {
    // Issue 134: the core refuses such a host first; the runner is the last
    // thing between it and the command line.
    let dir = scratch(TMP, "hostile-host");
    let err = runner(&dir, "exit 9", BOLT_REPORT)
        .apply(
            &context(&dir, "-oProxyCommand=touch /tmp/pwned"),
            &compiled(),
            &KeptLog::default(),
        )
        .expect_err("refused");
    assert!(
        err.to_string().contains("bolt cannot be given this target"),
        "{err}"
    );
    assert!(!dir.join("bolt.args").exists());
}

// ---- secrets ------------------------------------------------------------

/// A stand-in body that keeps what a tool given `--hiera_config` (or Bolt's
/// `--hiera-config`) could read: the configuration, the data file beside it
/// and its mode, and the environment, then prints `report`.
fn keeping_hiera(dir: &Path, report: &str) -> String {
    format!(
        "env > \"{dir}/env\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --hiera_config|--hiera-config)
      echo \"$2\" > \"{dir}/config-path\"
      cp \"$2\" \"{dir}/hiera.yaml\"
      cp \"$(dirname \"$2\")/common.yaml\" \"{dir}/common.yaml\"
      stat -c %a \"$(dirname \"$2\")/common.yaml\" > \"{dir}/mode\" 2>/dev/null || stat -f %Lp \"$(dirname \"$2\")/common.yaml\" > \"{dir}/mode\"
      shift;;
  esac
  shift
done
{report}",
        dir = dir.display()
    )
}

fn with_secret(dir: &Path, host: &str) -> RunContext {
    let mut context = context(dir, host);
    context.secrets = secrets(&[(SecretRef::new(1), "db_password", "hunter2\"\\")]);
    context
}

#[test]
fn secrets_reach_puppet_apply_as_hiera_data_in_a_private_directory_and_nowhere_else() {
    let dir = scratch(TMP, "secrets-local");
    let log = KeptLog::default();
    runner(&dir, &keeping_hiera(&dir, NOOP), "exit 9")
        .apply(&with_secret(&dir, "localhost"), &compiled(), &log)
        .unwrap();

    // The data file holds the value under its key, as a JSON string, which
    // YAML reads the same.
    assert_eq!(
        fs::read_to_string(dir.join("common.yaml")).unwrap(),
        "---\n\"meridian_secret_db_password\": \"hunter2\\\"\\\\\"\n"
    );
    #[cfg(unix)]
    assert_eq!(fs::read_to_string(dir.join("mode")).unwrap().trim(), "600");
    // The configuration beside it names that directory and nothing else.
    let config = fs::read_to_string(dir.join("hiera.yaml")).unwrap();
    let config_path = fs::read_to_string(dir.join("config-path")).unwrap();
    let private_dir = Path::new(config_path.trim()).parent().unwrap();
    assert!(config.contains("version: 5\n"), "{config}");
    assert!(
        config.contains(&format!(
            "datadir: {}\n",
            meridian_sdk::Value::String(private_dir.to_string_lossy().into_owned()).canonical()
        )),
        "{config}"
    );
    assert!(config.contains("path: common.yaml\n"), "{config}");
    assert!(!config.contains("hunter2"), "{config}");
    // The command line named the configuration and nothing more, and the
    // environment held nothing.
    let args = fs::read_to_string(dir.join("puppet.args")).unwrap();
    assert!(args.contains("--hiera_config "), "{args}");
    assert!(!args.contains("hunter2"), "{args}");
    assert!(!fs::read_to_string(dir.join("env"))
        .unwrap()
        .contains("hunter2"));
    assert!(!log.text().iter().any(|l| l.contains("hunter2")));
    // Neither the work directory nor the private one holds it now.
    assert!(
        !private_dir.exists(),
        "{} was left behind",
        private_dir.display()
    );
    assert!(!fs::read_to_string(dir.join("work/apply.pp"))
        .unwrap()
        .contains("hunter2"));
}

#[test]
fn over_bolt_the_hiera_configuration_is_passed_as_bolt_spells_it() {
    let dir = scratch(TMP, "secrets-bolt");
    runner(&dir, "exit 9", &keeping_hiera(&dir, BOLT_REPORT))
        .apply(
            &with_secret(&dir, "web01"),
            &compiled(),
            &KeptLog::default(),
        )
        .unwrap();
    let args = fs::read_to_string(dir.join("bolt.args")).unwrap();
    assert!(args.contains("--hiera-config "), "{args}");
    assert!(!args.contains("--hiera_config"), "{args}");
    assert!(!args.contains("hunter2"), "{args}");
    assert_eq!(
        fs::read_to_string(dir.join("common.yaml")).unwrap(),
        "---\n\"meridian_secret_db_password\": \"hunter2\\\"\\\\\"\n"
    );
    let config_path = fs::read_to_string(dir.join("config-path")).unwrap();
    assert!(!Path::new(config_path.trim()).exists());
}

#[test]
fn a_run_without_secrets_names_no_hiera_configuration() {
    let dir = scratch(TMP, "no-secrets");
    runner(&dir, NOOP, "exit 9")
        .plan(
            &context(&dir, "localhost"),
            &compiled(),
            &KeptLog::default(),
        )
        .unwrap();
    let args = fs::read_to_string(dir.join("puppet.args")).unwrap();
    assert!(!args.contains("hiera"), "{args}");
}

// ---- credentials ----------------------------------------------------------

const KEY: &str =
    "-----BEGIN OPENSSH PRIVATE KEY-----\nnot-a-real-key-9fXw\n-----END OPENSSH PRIVATE KEY-----";

/// A `bolt` stand-in body that keeps its environment and a copy of the
/// inventory it is given, with the inventory's mode, then prints the report.
fn keeping_inventory(dir: &Path) -> String {
    format!(
        "env > \"{dir}/env\"
while [ $# -gt 0 ]; do
  case \"$1\" in
    --inventoryfile)
      echo \"$2\" > \"{dir}/inventory-path\"
      cp \"$2\" \"{dir}/inventory.yaml\"
      stat -c %a \"$2\" > \"{dir}/mode\" 2>/dev/null || stat -f %Lp \"$2\" > \"{dir}/mode\"
      shift;;
  esac
  shift
done
{BOLT_REPORT}",
        dir = dir.display()
    )
}

fn with_credential(dir: &Path, host: &str, kind: &str, fields: &[(&str, &str)]) -> RunContext {
    let mut context = context(dir, host);
    context.credential = Some(credential(kind, "deploy", fields));
    context
}

#[test]
fn a_credentials_key_reaches_bolt_through_an_agent_and_its_user_in_a_private_inventory() {
    let dir = scratch(TMP, "credential-agent");
    let mut puppet = runner(&dir, "exit 9", &keeping_inventory(&dir));
    puppet.agent = agent_stand_ins(&dir);
    let log = KeptLog::default();
    let applied = puppet
        .apply(
            &with_credential(
                &dir,
                "web01",
                "ssh",
                &[("privateKey", KEY), ("passphrase", "open sesame")],
            ),
            &compiled(),
            &log,
        )
        .unwrap();
    assert_eq!(applied.changes.len(), 1);

    let args = fs::read_to_string(dir.join("bolt.args")).unwrap();
    assert!(
        args.starts_with("apply apply.pp --targets web01 --format json --inventoryfile "),
        "{args}"
    );
    assert!(!args.contains("deploy"), "{args}");
    assert_eq!(
        fs::read_to_string(dir.join("inventory.yaml")).unwrap(),
        "---\n# Written by Meridian for this run, and removed with it.\n\
         targets:\n  - uri: \"web01\"\n    config:\n      transport: ssh\n      ssh:\n        user: \"deploy\"\n"
    );
    // Bolt was told the agent's socket and nothing else of the credential.
    let agent_args = fs::read_to_string(dir.join("ssh-agent.args")).unwrap();
    let socket = agent_args
        .trim()
        .strip_prefix("-D -a ")
        .expect("ssh-agent -D -a <socket>");
    let env = fs::read_to_string(dir.join("env")).unwrap();
    assert!(env.contains(&format!("SSH_AUTH_SOCK={socket}")), "{env}");
    assert!(
        !env.contains("not-a-real-key") && !env.contains("sesame"),
        "{env}"
    );
    assert_eq!(
        fs::read_to_string(dir.join("added-key")).unwrap(),
        format!("{KEY}\n")
    );
    assert_eq!(
        fs::read_to_string(dir.join("added-passphrase")).unwrap(),
        "open sesame\n"
    );
    // The inventory and the agent's directory are gone, and nothing printed
    // holds the key.
    let inventory_path = fs::read_to_string(dir.join("inventory-path")).unwrap();
    assert!(!Path::new(inventory_path.trim()).exists());
    assert!(!Path::new(socket).parent().unwrap().exists());
    assert!(!log
        .text()
        .iter()
        .any(|l| l.contains("not-a-real-key") || l.contains("sesame")));
}

#[test]
fn a_credentials_password_is_in_the_private_inventory_and_nowhere_else() {
    let dir = scratch(TMP, "credential-password");
    let mut puppet = runner(&dir, "exit 9", &keeping_inventory(&dir));
    puppet.agent = agent_stand_ins(&dir);
    let log = KeptLog::default();
    puppet
        .plan(
            &with_credential(
                &dir,
                "web01",
                "usernamePassword",
                &[("password", "hunter2\"\\")],
            ),
            &compiled(),
            &log,
        )
        .unwrap();
    assert!(fs::read_to_string(dir.join("inventory.yaml"))
        .unwrap()
        .ends_with(
            "      ssh:\n        user: \"deploy\"\n        password: \"hunter2\\\"\\\\\"\n"
        ));
    #[cfg(unix)]
    assert_eq!(fs::read_to_string(dir.join("mode")).unwrap().trim(), "600");
    assert!(
        !dir.join("ssh-agent.args").exists(),
        "an agent was started for no key"
    );
    let shown = format!(
        "{}\n{}\n{}",
        fs::read_to_string(dir.join("bolt.args")).unwrap(),
        fs::read_to_string(dir.join("env")).unwrap(),
        log.text().join("\n")
    );
    assert!(!shown.contains("hunter2"), "{shown}");
    for entry in fs::read_dir(dir.join("work")).unwrap() {
        let path = entry.unwrap().path();
        if let Ok(text) = fs::read_to_string(&path) {
            assert!(
                !text.contains("hunter2"),
                "{} holds the password",
                path.display()
            );
        }
    }
}

#[test]
fn a_credential_for_this_machine_is_refused() {
    let dir = scratch(TMP, "credential-local");
    let err = runner(&dir, NOOP, "exit 9")
        .plan(
            &with_credential(&dir, "localhost", "ssh", &[("privateKey", KEY)]),
            &compiled(),
            &KeptLog::default(),
        )
        .unwrap_err();
    assert!(
        err.msg.contains(
            "the host is this machine, which puppet apply configures as the user running Meridian"
        ),
        "{}",
        err.msg
    );
    assert!(!dir.join("puppet.args").exists(), "puppet was started");
}

#[test]
fn a_debug_level_reaches_puppet_apply_and_bolt_each_as_its_own_switch() {
    let dir = scratch(TMP, "debug");
    let debug = |host: &str, level: u32| RunContext {
        debug_level: level,
        ..context(&dir, host)
    };

    runner(&dir, NOOP, "exit 9")
        .plan(&debug("localhost", 2), &compiled(), &KeptLog::default())
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("puppet.args")).unwrap().trim(),
        "apply --detailed-exitcodes --color=false --debug --noop apply.pp"
    );

    // Bolt logs to standard error; the report on standard output is read
    // as before.
    let bolt = format!("echo 'DEBUG  [Bolt::Executor] Running apply' >&2\n{BOLT_REPORT}");
    let log = KeptLog::default();
    let applied = runner(&dir, "exit 9", &bolt)
        .apply(&debug("web01", 3), &compiled(), &log)
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("bolt.args")).unwrap().trim(),
        "apply apply.pp --targets web01 --format json --log-level trace"
    );
    assert_eq!(applied.changes.len(), 1);
    assert!(log.text().iter().any(|l| l.contains("Bolt::Executor")));

    runner(&dir, "exit 9", BOLT_REPORT)
        .apply(&debug("web01", 0), &compiled(), &KeptLog::default())
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("bolt.args")).unwrap().trim(),
        "apply apply.pp --targets web01 --format json"
    );
}

#[test]
fn bolt_applys_own_report_is_a_list_of_results_and_is_read_too() {
    // What `bolt apply --format json` prints: the results, unwrapped.
    let dir = scratch(TMP, "bolt-list");
    let list = r#"cat <<'OUT'
[{"target":"web01","action":"apply","object":null,"status":"success","value":{"report":{"status":"changed","resource_statuses":{"Package[app_pkg]":{"changed":true,"events":[{"property":"ensure","message":"created","status":"success"}]}}}}}]
OUT"#;
    let applied = runner(&dir, "exit 9", list)
        .apply(&context(&dir, "web01"), &compiled(), &KeptLog::default())
        .unwrap();
    assert_eq!(
        applied
            .changes
            .iter()
            .map(|c| c.to_string())
            .collect::<Vec<_>>(),
        ["create app_pkg: ensure: created"]
    );
}

#[test]
fn a_failed_resource_and_what_it_held_back_are_named_from_puppets_errors() {
    let dir = scratch(TMP, "local-failures");
    let body = r#"cat >&2 <<'OUT'
Error: /Stage[main]/Meridian_web/Exec[migrate]/returns: change from 'notrun' to ['0'] failed: '/bin/false' returned 3 instead of one of [0]
Warning: /Stage[main]/Meridian_web/Service[app_svc]: Skipping because of failed dependencies
OUT
exit 4"#;
    let err = runner(&dir, body, "exit 9")
        .apply(
            &context(&dir, "localhost"),
            &compiled(),
            &KeptLog::default(),
        )
        .unwrap_err();
    let got: Vec<(&str, &str, &str)> = err
        .failures
        .iter()
        .map(|f| (f.resource.as_str(), f.cause.as_str(), f.tool_code.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("migrate", "resource-failed", "rc=3"),
            ("app_svc", "dependency-failed", "")
        ]
    );
    assert_eq!(
        err.failures[0].summary,
        "'/bin/false' returned 3 instead of one of [0]"
    );

    let err = runner(
        &dir,
        "echo \"Error: Evaluation Error: Unknown variable: 'nope'. (file: apply.pp, line: 3, column: 9) on node web01\" >&2\nexit 1",
        "exit 9",
    )
    .plan(&context(&dir, "localhost"), &compiled(), &KeptLog::default())
    .unwrap_err();
    assert_eq!(err.failures[0].cause.as_str(), "invalid-config");
    assert_eq!(err.failures[0].resource, "");
}

#[test]
fn bolt_names_the_failed_resource_on_its_target_and_a_target_it_could_not_reach() {
    let dir = scratch(TMP, "bolt-failures");
    let failed = r#"cat <<'OUT'
[{"target":"web01","action":"apply","object":null,"status":"failure","value":{"report":{"status":"failed","resource_statuses":{"Package[app_pkg]":{"failed":true,"events":[{"property":"ensure","message":"change from 'purged' to 'present' failed: Execution of '/usr/bin/apt-get -q -y install app' returned 100: E: Unable to locate package app","status":"failure"}]}}}}}]
OUT
exit 1"#;
    let err = runner(&dir, "exit 9", failed)
        .apply(&context(&dir, "web01"), &compiled(), &KeptLog::default())
        .unwrap_err();
    let f = &err.failures[0];
    assert_eq!(
        (f.resource.as_str(), f.endpoint.as_str(), f.cause.as_str()),
        ("app_pkg", "web01", "resource-failed")
    );
    assert!(f.summary.starts_with("Execution of"), "{}", f.summary);

    let unreached = r#"cat <<'OUT'
[{"target":"web01","action":"apply","object":null,"status":"failure","value":{"_error":{"kind":"puppetlabs.tasks/connect-error","msg":"Failed to connect to web01: Connection refused","details":{}}}}]
OUT
exit 2"#;
    let err = runner(&dir, "exit 9", unreached)
        .apply(&context(&dir, "web01"), &compiled(), &KeptLog::default())
        .unwrap_err();
    let f = &err.failures[0];
    assert_eq!(
        (f.endpoint.as_str(), f.cause.as_str(), f.tool_code.as_str()),
        ("web01", "unreachable", "puppetlabs.tasks/connect-error")
    );
}

fn declaring() -> Artifact {
    artifact(&[
        (
            "manifests/init.pp",
            "class meridian_web {\n  file { 'app_conf':\n    ensure  => file,\n    mode    => '0644',\n    path    => '/etc/app.conf',\n  }\n\n  package { 'app_pkg':\n    ensure => installed,\n  }\n}\n",
        ),
        ("site.pp", "node 'web01' {\n  include meridian_web\n}\n"),
    ])
}

const READ: &str = "if [ \"$1\" = resource ]; then
cat <<'OUT'
---
file:
  \"/etc/app.conf\":
    ensure: file
    content: \"{sha256}aa\"
    mode: '0600'
OUT
else
cat <<'OUT'
Notice: /Stage[main]/Meridian_web/File[app_conf]/mode: current_value '0600', should be '0644' (noop)
OUT
fi";

#[test]
fn inspect_on_the_node_reads_the_resource_and_asks_a_noop_run() {
    let dir = scratch(TMP, "inspect-local");
    let read = runner(&dir, READ, "exit 9")
        .inspect(
            &context(&dir, "localhost"),
            &declaring(),
            "app_conf",
            "localhost",
        )
        .unwrap();
    // The last call is the read; the noop run came before it.
    assert_eq!(
        fs::read_to_string(dir.join("puppet.args")).unwrap().trim(),
        "resource file /etc/app.conf --to_yaml --color=false"
    );
    assert!(read.found);
    assert_eq!(read.in_desired_state, Some(false));
    assert_eq!(
        read.actual.get("mode"),
        Some(&meridian_sdk::Value::from("0600"))
    );
    assert!(!read.actual.contains_key("content"));
    assert_eq!(
        read.command,
        "puppet resource file /etc/app.conf --to_yaml; puppet apply --noop"
    );

    let error = runner(&dir, READ, "exit 9")
        .inspect(
            &context(&dir, "localhost"),
            &declaring(),
            "nothing",
            "localhost",
        )
        .unwrap_err();
    assert_eq!(
        error.msg,
        "manifests/init.pp declares no resource titled \"nothing\""
    );
}

#[test]
fn inspect_over_bolt_runs_puppet_resource_on_the_node() {
    let dir = scratch(TMP, "inspect-bolt");
    let bolt = r#"if [ "$1" = command ]; then
cat <<'OUT'
[{"target":"web01","value":{"stdout":"---\npackage:\n  app_pkg:\n    ensure: 1.2.3\n","stderr":"","exit_code":0}}]
OUT
else
echo '[{"target":"web01","value":{"report":{"resource_statuses":{}}}}]'
fi"#;
    let read = runner(&dir, "exit 9", bolt)
        .inspect(&context(&dir, "web01"), &declaring(), "app_pkg", "web01")
        .unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("bolt.args")).unwrap().trim(),
        "command run --targets web01 --format json /opt/puppetlabs/bin/puppet resource package app_pkg --to_yaml"
    );
    assert!(read.found);
    assert_eq!(read.in_desired_state, Some(true));
    assert_eq!(
        read.actual.get("ensure"),
        Some(&meridian_sdk::Value::from("1.2.3"))
    );
    assert_eq!(
        read.command,
        "bolt command run: puppet resource package app_pkg --to_yaml; puppet apply --noop"
    );
}

#[test]
fn a_destroy_applies_the_inverse_manifest_and_marks_what_it_removed() {
    let dir = scratch(TMP, "destroy");
    let manifest = "\
class meridian_web {
  package { 'app_pkg':
    ensure => present,
    name   => 'app',
  }

  exec { 'warm_cache':
    command => '/usr/local/bin/warm-cache',
  }
}
";
    let artifact = artifact(&[
        ("manifests/init.pp", manifest),
        ("site.pp", "node 'web01' {\n  include meridian_web\n}\n"),
    ]);
    let body =
        "echo \"Notice: /Stage[main]/Meridian_web/Package[app_pkg]/ensure: removed\"\nexit 2";
    let log = KeptLog::default();
    let changes = runner(&dir, body, "exit 9")
        .destroy(&context(&dir, "localhost"), &artifact, &log)
        .unwrap();
    // What is applied is the inverse, in the forward file's place.
    let applied = fs::read_to_string(dir.join("work/apply.pp")).unwrap();
    assert!(applied.contains("class meridian_web {"), "{applied}");
    assert!(applied.contains("ensure => absent"), "{applied}");
    assert!(!applied.contains("present"), "{applied}");
    assert!(!applied.contains("warm_cache"), "{applied}");
    assert_eq!(
        fs::read_to_string(dir.join("puppet.args")).unwrap().trim(),
        "apply --detailed-exitcodes --color=false apply.pp"
    );
    assert_eq!(changes.len(), 1);
    assert_eq!(changes[0].action, ChangeAction::Delete);
    assert_eq!(changes[0].summary, "removed");
    // The exec has no ensure to invert, so it is left in place and named.
    let text = log.text().join("\n");
    assert!(text.contains("unsupported-destroy"), "{text}");
    assert!(text.contains("warm_cache"), "{text}");
}

#[test]
fn a_plan_destroy_names_what_it_leaves_in_place() {
    let dir = scratch(TMP, "plan-destroy-kept");
    let manifest = "\
class meridian_web {
  package { 'app_pkg':
    ensure => present,
    name   => 'app',
  }

  exec { 'warm_cache':
    command => '/usr/local/bin/warm-cache',
  }
}
";
    let artifact = artifact(&[
        ("manifests/init.pp", manifest),
        ("site.pp", "node 'web01' {\n  include meridian_web\n}\n"),
    ]);
    let log = KeptLog::default();
    runner(&dir, "exit 0", "exit 9")
        .plan_destroy(&context(&dir, "localhost"), &artifact, &log)
        .unwrap();
    // The preview names what the destroy will leave, before it runs.
    let text = log.text().join("\n");
    assert!(text.contains("unsupported-destroy"), "{text}");
    assert!(text.contains("warm_cache"), "{text}");
}
