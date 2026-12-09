//! The running half, against stand-ins for `cloud-init` and `ssh`, so it is
//! tested on a machine with neither a cloud-init to check with nor a machine
//! to wait for.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use meridian_plugin_testkit::{artifact, scratch, secrets, stand_in, KeptLog};
use meridian_sdk::{Artifact, ChangeAction, RunContext, Runner, SecretRef, Value};
use meridian_target_cloud_init::{CloudInitRunner, Sudo, Wait};

const TMP: &str = env!("CARGO_TARGET_TMPDIR");

fn compiled(user_data: &str) -> Artifact {
    artifact(&[
        ("user-data", user_data),
        ("meta-data", "instance-id: meridian-web\n"),
    ])
}

const USER_DATA: &str = "#cloud-config\npackages:\n  - nginx\n";

fn context(dir: &Path) -> RunContext {
    RunContext {
        document: "web".into(),
        host: "web01.example.com".into(),
        work_dir: dir.join("work"),
        ..RunContext::default()
    }
}

/// A stand-in that records its arguments and directory under `name`, then
/// runs `body`.
fn recording(dir: &Path, name: &str, body: &str) -> String {
    let program = stand_in(
        dir,
        name,
        &format!(
            "echo \"$@\" >> \"{0}/{name}.args\"\npwd > \"{0}/{name}.cwd\"\n{body}",
            dir.display()
        ),
    );
    program.to_str().unwrap().to_owned()
}

/// A runner whose cloud-init accepts everything, or does what `body` says.
fn runner(dir: &Path, body: &str) -> CloudInitRunner {
    CloudInitRunner {
        program: recording(dir, "cloud-init", body),
        validate: true,
        wait: None,
        secret_wait: Duration::from_secs(5),
        sudo: Sudo::Off,
        misconfigured: None,
    }
}

fn waiting(dir: &Path, ssh_body: &str) -> CloudInitRunner {
    CloudInitRunner {
        wait: Some(Wait {
            program: recording(dir, "ssh", ssh_body),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        ..runner(dir, "echo 'Valid schema user-data'")
    }
}

fn seed(dir: &Path) -> PathBuf {
    // The stand-in reports the directory by its real path, so the seed is
    // compared the same way.
    dir.join("work").join("seed")
}

fn read(path: PathBuf) -> String {
    fs::read_to_string(&path).unwrap_or_else(|e| panic!("reading {}: {e}", path.display()))
}

#[test]
fn a_plan_checks_the_user_data_and_writes_no_seed() {
    let dir = scratch(TMP, "plan");
    let log = KeptLog::default();
    let plan = runner(&dir, "echo 'Valid schema user-data'")
        .plan(&context(&dir), &compiled(USER_DATA), &log)
        .unwrap();

    assert_eq!(
        read(dir.join("cloud-init.args")).trim(),
        "schema --config-file user-data"
    );
    // cloud-init is run where the candidate was written, and that is not
    // the seed.
    let cwd = read(dir.join("cloud-init.cwd"));
    let cwd = Path::new(cwd.trim());
    assert!(cwd.ends_with("work/check"), "{}", cwd.display());
    assert_eq!(read(cwd.join("user-data")), USER_DATA);
    assert!(!seed(&dir).exists());

    let changes: Vec<String> = plan.changes.iter().map(|c| c.to_string()).collect();
    assert_eq!(
        changes,
        [format!(
            "create user-data: seed would be written to {}; a machine applies it on its first boot",
            seed(&dir).display()
        )]
    );
    assert!(!plan.unknown && !plan.in_sync());
    assert_eq!(log.text(), ["Valid schema user-data"]);
}

#[test]
fn an_apply_writes_the_seed_and_says_where_it_is() {
    let dir = scratch(TMP, "apply");
    let applied = runner(&dir, "")
        .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap();

    assert_eq!(read(seed(&dir).join("user-data")), USER_DATA);
    assert_eq!(
        read(seed(&dir).join("meta-data")),
        "instance-id: meridian-web\n"
    );
    assert_eq!(applied.changes.len(), 1);
    assert_eq!(applied.changes[0].action, ChangeAction::Create);
    assert_eq!(applied.changes[0].resource, "user-data");
    assert!(
        applied.changes[0].summary.starts_with("seed written to "),
        "{}",
        applied.changes[0].summary
    );

    let outputs: Vec<(&str, &Value, bool)> = applied
        .outputs
        .iter()
        .map(|o| (o.name.as_str(), &o.value, o.sensitive))
        .collect();
    let path = |p: PathBuf| Value::String(p.to_string_lossy().into_owned());
    assert_eq!(
        outputs,
        [
            ("seed_dir", &path(seed(&dir)), false),
            ("user_data_file", &path(seed(&dir).join("user-data")), false),
        ]
    );
}

#[test]
fn a_seed_that_is_current_is_in_sync_and_one_that_is_not_is_replaced() {
    let dir = scratch(TMP, "in-sync");
    let runner = runner(&dir, "");
    let log = KeptLog::default();
    runner
        .apply(&context(&dir), &compiled(USER_DATA), &log)
        .unwrap();

    // The same document again: nothing to do, and it is still checked.
    let plan = runner
        .plan(&context(&dir), &compiled(USER_DATA), &log)
        .unwrap();
    assert!(plan.in_sync());
    let again = runner
        .apply(&context(&dir), &compiled(USER_DATA), &log)
        .unwrap();
    assert!(again.changes.is_empty());
    assert_eq!(again.outputs.len(), 2);
    assert_eq!(read(dir.join("cloud-init.args")).lines().count(), 3);

    // A changed document replaces the seed, and a plan says so first.
    let changed = compiled("#cloud-config\npackages:\n  - nginx\n  - curl\n");
    let plan = runner.plan(&context(&dir), &changed, &log).unwrap();
    assert_eq!(plan.changes[0].action, ChangeAction::Update);
    assert!(
        plan.changes[0]
            .summary
            .starts_with("seed would be replaced in "),
        "{}",
        plan.changes[0].summary
    );
    assert_eq!(read(seed(&dir).join("user-data")), USER_DATA);

    let applied = runner.apply(&context(&dir), &changed, &log).unwrap();
    assert_eq!(applied.changes[0].action, ChangeAction::Update);
    assert!(read(seed(&dir).join("user-data")).contains("curl"));

    // The meta-data alone changing counts too.
    let renamed = artifact(&[
        (
            "user-data",
            "#cloud-config\npackages:\n  - nginx\n  - curl\n",
        ),
        ("meta-data", "instance-id: meridian-other\n"),
    ]);
    let plan = runner.plan(&context(&dir), &renamed, &log).unwrap();
    assert_eq!(plan.changes.len(), 1);
}

#[test]
fn user_data_cloud_init_rejects_never_becomes_the_seed() {
    let dir = scratch(TMP, "rejected");
    let body =
        "echo 'Error: Cloud config schema errors: packages: 4 is not of type array' >&2\nexit 1";
    let runner = runner(&dir, body);
    for apply in [false, true] {
        let err = if apply {
            runner
                .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
                .unwrap_err()
        } else {
            runner
                .plan(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
                .unwrap_err()
        };
        assert_eq!(err.msg, "cloud-init rejected the user-data");
        assert_eq!(err.exit_code, Some(1));
        assert_eq!(err.failures[0].cause.as_str(), "invalid-config");
        // A failure's fields are not printed in an assertion message: a
        // runner that handles secrets must keep them out of whatever a panic
        // writes, and the host does not trust a plugin to mask (CodeQL's
        // "cleartext logging of sensitive information").
        assert!(
            err.output.contains("is not of type array"),
            "the tool's own output is carried"
        );
        assert!(
            err.command.ends_with("schema --config-file user-data"),
            "the command that ran is named"
        );
        assert!(err.changes.is_empty());
    }
    assert!(!seed(&dir).exists());
}

#[test]
fn a_missing_cloud_init_says_how_to_go_on_and_the_check_can_be_turned_off() {
    let dir = scratch(TMP, "missing");
    let mut runner = CloudInitRunner {
        program: "meridian-no-such-cloud-init".into(),
        validate: true,
        wait: None,
        secret_wait: Duration::from_secs(5),
        sudo: Sudo::Off,
        misconfigured: None,
    };
    let err = runner
        .plan(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap_err();
    assert!(
        err.msg
            .starts_with("could not run meridian-no-such-cloud-init: it is not installed"),
        "the message says the program is missing"
    );
    assert!(
        err.msg.ends_with(
            "install it, name it with MERIDIAN_CLOUD_INIT, or set \
             MERIDIAN_CLOUD_INIT_VALIDATE=off to go without the check"
        ),
        "the message says how to go on"
    );

    runner.validate = false;
    let applied = runner
        .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap();
    assert_eq!(applied.changes.len(), 1);
    assert_eq!(read(seed(&dir).join("user-data")), USER_DATA);
}

#[test]
fn a_foreign_artifact_and_a_meaningless_setting_are_plain_errors() {
    let dir = scratch(TMP, "foreign");
    let mut runner = runner(&dir, "");
    let err = runner
        .plan(
            &context(&dir),
            &artifact(&[("playbook.yml", "")]),
            &KeptLog::default(),
        )
        .unwrap_err();
    assert_eq!(
        err.msg,
        "the artifact has no user-data; it was not compiled by this plugin"
    );

    runner.misconfigured = Some("MERIDIAN_CLOUD_INIT_WAIT is \"telnet\"".into());
    let err = runner
        .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.msg, "MERIDIAN_CLOUD_INIT_WAIT is \"telnet\"");
    assert!(!dir.join("cloud-init.args").exists());
}

#[test]
fn outputs_are_read_from_the_seed_without_applying() {
    let dir = scratch(TMP, "outputs");
    let runner = runner(&dir, "");
    let err = runner.outputs(&context(&dir)).unwrap_err();
    assert_eq!(
        err.msg,
        "no seed has been written yet; apply the document first"
    );

    let applied = runner
        .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap();
    assert_eq!(runner.outputs(&context(&dir)).unwrap(), applied.outputs);
}

const BOOT_DONE: &str = "cat <<'OUT'
status: done
extended_status: done
boot_status_code: enabled-by-generator
detail: DataSourceNoCloud [seed=/dev/sr0]
errors: []
OUT";

#[test]
fn an_apply_can_wait_for_the_first_boot_to_finish() {
    let dir = scratch(TMP, "wait");
    let log = KeptLog::default();
    let applied = waiting(&dir, BOOT_DONE)
        .apply(&context(&dir), &compiled(USER_DATA), &log)
        .unwrap();

    assert_eq!(
        read(dir.join("ssh.args")).trim(),
        "-o BatchMode=yes -l ubuntu web01.example.com cloud-init status --wait --long"
    );
    assert_eq!(applied.changes.len(), 1);
    assert!(log.text().contains(&"status: done".to_owned()));
}

#[test]
fn a_plan_never_waits() {
    let dir = scratch(TMP, "plan-no-wait");
    waiting(&dir, BOOT_DONE)
        .plan(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap();
    assert!(!dir.join("ssh.args").exists());
}

#[test]
fn a_failed_first_boot_fails_the_apply_and_keeps_what_was_done() {
    let dir = scratch(TMP, "boot-failed");
    let body = "echo 'status: error'\necho 'errors:'\necho \"  - ('scripts_user', RuntimeError('Runparts: 1 failures'))\"\nexit 1";
    let err = waiting(&dir, body)
        .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap_err();
    assert_eq!(
        err.msg,
        "cloud-init on web01.example.com reports that the first boot failed"
    );
    assert_eq!(err.exit_code, Some(1));
    assert!(
        err.output.contains("Runparts: 1 failures"),
        "the boot's own output is carried"
    );
    assert!(
        err.command
            .ends_with("web01.example.com cloud-init status --wait --long"),
        "the command that ran is named"
    );
    let f = &err.failures[0];
    assert_eq!(
        (f.resource.as_str(), f.endpoint.as_str(), f.cause.as_str()),
        ("scripts_user", "web01.example.com", "resource-failed")
    );
    // The seed was written before the wait began.
    assert_eq!(err.changes.len(), 1);
    assert_eq!(err.changes[0].action, ChangeAction::Create);
}

#[test]
fn a_boot_that_finished_with_recoverable_errors_passes_and_says_so() {
    let dir = scratch(TMP, "boot-degraded");
    let log = KeptLog::default();
    waiting(
        &dir,
        "echo 'status: done'\necho 'extended_status: degraded done'\nexit 2",
    )
    .apply(&context(&dir), &compiled(USER_DATA), &log)
    .unwrap();
    assert_eq!(
        log.text().last().unwrap(),
        "cloud-init on web01.example.com finished the first boot with recoverable errors"
    );
}

#[test]
fn a_host_that_cannot_be_reached_or_was_never_named_is_said_plainly() {
    let dir = scratch(TMP, "unreachable");
    let runner = waiting(
        &dir,
        "echo 'ssh: connect to host web01.example.com port 22: Connection refused' >&2\nexit 255",
    );
    let err = runner
        .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap_err();
    assert_eq!(err.msg, "could not reach web01.example.com over ssh");
    assert!(err.output.contains("Connection refused"));

    let err = waiting(&dir, "exit 7")
        .apply(&context(&dir), &compiled(USER_DATA), &KeptLog::default())
        .unwrap_err();
    assert_eq!(
        err.msg,
        "waiting for cloud-init on web01.example.com failed"
    );

    let nowhere = RunContext {
        host: String::new(),
        ..context(&dir)
    };
    let err = runner
        .apply(&nowhere, &compiled(USER_DATA), &KeptLog::default())
        .unwrap_err();
    assert_eq!(
        err.msg,
        "MERIDIAN_CLOUD_INIT_WAIT=ssh needs a host to wait for, and this document resolved none"
    );
}

#[test]
fn a_host_ssh_would_read_as_an_option_is_refused_before_the_wait() {
    // Issue 134: the core refuses such a host first; the runner is the last
    // thing between it and ssh's command line.
    let dir = scratch(TMP, "hostile-host");
    let hostile = RunContext {
        host: "-oProxyCommand=touch /tmp/pwned".into(),
        ..context(&dir)
    };
    let err = waiting(&dir, BOOT_DONE)
        .apply(&hostile, &compiled(USER_DATA), &KeptLog::default())
        .expect_err("refused");
    assert!(
        err.to_string().contains("ssh cannot be given this host"),
        "{err}"
    );
    assert!(!dir.join("ssh.args").exists());
}

/// An artifact whose user-data waits for one delivered key file.
fn compiled_with_secret() -> Artifact {
    artifact(&[
        ("user-data", "#cloud-config\npackages:\n  - nginx\n"),
        ("meta-data", "instance-id: meridian-web\n"),
        (
            "meridian-secrets.json",
            "{\"files\":[{\"group\":\"root\",\"mode\":\"0600\",\"owner\":\"root\",\
             \"path\":\"/etc/ssl/private/web.key\",\"secret\":\"tls_key_secret\"}]}\n",
        ),
    ])
}

/// A stand-in `ssh` that captures the script Meridian pipes to it when it
/// delivers a secret, and answers the boot wait otherwise.
fn delivering_ssh(dir: &Path) -> String {
    recording(
        dir,
        "ssh",
        &format!(
            "case \"$*\" in\n  *cloud-init*) echo 'status: done' ;;\n  *) cat > \"{}/ssh.stdin\" ;;\nesac\nexit 0",
            dir.display()
        ),
    )
}

#[test]
fn a_secret_is_delivered_over_ssh_and_never_put_on_the_command_line() {
    let dir = scratch(TMP, "secret-deliver");
    let runner = CloudInitRunner {
        wait: Some(Wait {
            program: delivering_ssh(&dir),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let mut context = context(&dir);
    context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "hunter2 x'y")]);

    let applied = runner
        .apply(&context, &compiled_with_secret(), &KeptLog::default())
        .expect("the secret is delivered");

    // The value the run holds reaches the tool on standard input, as a
    // single-quoted word the shell never re-reads, into a fresh file beside
    // the target that is renamed into place once it is complete and owned.
    let script = read(dir.join("ssh.stdin"));
    assert!(
        script.contains("t=$(mktemp \"$d/.meridian.XXXXXX\")"),
        "{script}"
    );
    assert!(
        script.contains("trap 'rm -f \"$t\"' EXIT"),
        "a delivery that fails part-way removes the temporary file instead of \
         leaving the value beside the target: {script}"
    );
    assert!(
        script.contains("trap 'rm -f \"$t\"; exit 1' HUP INT PIPE TERM"),
        "a shell killed by a signal (a write to a closed stderr gets PIPE) runs \
         no EXIT trap: the value must still not be left beside the target: {script}"
    );
    assert!(
        script.contains("printf '%s' 'hunter2 x'\\''y' > \"$t\""),
        "{script}"
    );
    assert!(script.contains("chmod 0600 \"$t\""), "{script}");
    assert!(
        script.contains("chown root:root \"$t\""),
        "the owner and group are set before the rename: {script}"
    );
    assert!(
        script.contains("mv -f \"$t\" /etc/ssl/private/web.key"),
        "the file is renamed into place, so a symlink is replaced rather than \
         written through: {script}"
    );

    // It never appears on ssh's command line, where every user of the
    // machine can read it.
    let args = read(dir.join("ssh.args"));
    assert!(!args.contains("hunter2"), "{args}");

    // The delivery is reported beside the seed, and the boot wait still ran.
    let summaries: Vec<&str> = applied.changes.iter().map(|c| c.summary.as_str()).collect();
    assert!(
        summaries
            .iter()
            .any(|s| s.starts_with("delivered the secret \"tls_key_secret\"")),
        "{summaries:?}"
    );
}

#[test]
fn a_plan_names_the_delivery_and_writes_nothing() {
    let dir = scratch(TMP, "secret-plan");
    let runner = CloudInitRunner {
        wait: Some(Wait {
            program: delivering_ssh(&dir),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let mut context = context(&dir);
    context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "hunter2")]);

    let plan = runner
        .plan(&context, &compiled_with_secret(), &KeptLog::default())
        .expect("the plan is made");
    assert!(
        plan.changes.iter().any(|c| c
            .summary
            .starts_with("the secret \"tls_key_secret\" would be delivered")),
        "{:?}",
        plan.changes
    );
    // A plan delivers nothing.
    assert!(!dir.join("ssh.stdin").exists());
}

#[test]
fn a_plan_after_a_delivery_is_in_sync_and_an_apply_reports_each_file_it_wrote() {
    let dir = scratch(TMP, "secret-again");
    let runner = CloudInitRunner {
        wait: Some(Wait {
            program: delivering_ssh(&dir),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let mut context = context(&dir);
    context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "hunter2")]);
    let artifact = compiled_with_secret();
    let log = KeptLog::default();

    let first = runner
        .apply(&context, &artifact, &log)
        .expect("the secret is delivered");
    assert!(
        first
            .changes
            .iter()
            .any(|c| c.summary.contains("delivered the secret")),
        "{:?}",
        first.changes
    );

    // The same manifest again: the same bytes are written, which is no
    // change, and a plan that always found one would never be in sync. The
    // plan compares the manifest, which holds no value.
    let plan = runner
        .plan(&context, &artifact, &log)
        .expect("the plan is made");
    assert!(
        plan.in_sync(),
        "a plan after the delivery is in sync: {:?}",
        plan.changes
    );

    // The apply writes each file again, so it says so: the write happened,
    // and only the apply can tell an operator that a rotated value reached
    // the host, because the manifest holds no value to compare.
    let again = runner
        .apply(&context, &artifact, &log)
        .expect("the secret is delivered again");
    let summaries: Vec<&str> = again.changes.iter().map(|c| c.summary.as_str()).collect();
    assert!(
        summaries
            .iter()
            .any(|s| s.starts_with("delivered the secret \"tls_key_secret\"")),
        "the second apply reports the file it wrote: {summaries:?}"
    );
}

#[test]
fn a_rotated_secret_is_delivered_and_reported_by_the_apply_that_writes_it() {
    let dir = scratch(TMP, "secret-rotated");
    let runner = CloudInitRunner {
        wait: Some(Wait {
            program: delivering_ssh(&dir),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let artifact = compiled_with_secret();
    let log = KeptLog::default();

    let mut before = context(&dir);
    before.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "first-key")]);
    runner
        .apply(&before, &artifact, &log)
        .expect("the first key is delivered");

    // The same file with a new value: the manifest is unchanged, so only the
    // write itself can say the new value reached the host.
    let mut after = context(&dir);
    after.secrets = secrets(&[(SecretRef::new(42), "tls_key_secret", "rotated-key")]);
    let rotated = runner
        .apply(&after, &artifact, &log)
        .expect("the rotated key is delivered");
    let summaries: Vec<&str> = rotated.changes.iter().map(|c| c.summary.as_str()).collect();
    assert!(
        summaries.iter().any(|s| s.contains("delivered the secret")),
        "an operator rotating a key sees it delivered: {summaries:?}"
    );
    assert!(
        read(dir.join("ssh.stdin")).contains("rotated-key"),
        "the new value is the one written"
    );
}

#[test]
fn an_empty_secret_is_refused_before_anything_is_written() {
    let dir = scratch(TMP, "secret-empty");
    let runner = CloudInitRunner {
        wait: Some(Wait {
            program: delivering_ssh(&dir),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let mut context = context(&dir);
    context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "")]);

    // The boot waits for the file to hold something, so an empty value could
    // never satisfy it: the run says so instead of failing the boot after the
    // wait.
    let err = runner
        .apply(&context, &compiled_with_secret(), &KeptLog::default())
        .expect_err("an empty secret is refused");
    assert!(err.to_string().contains("is empty"), "{err}");
    assert!(
        err.to_string().contains("tls_key_secret"),
        "the message names the secret: {err}"
    );
    assert!(
        !dir.join("ssh.stdin").exists(),
        "nothing was written to the host"
    );
}

#[test]
fn a_failed_delivery_says_nothing_about_the_secret() {
    let dir = scratch(TMP, "secret-failed");
    let runner = CloudInitRunner {
        wait: Some(Wait {
            program: recording(
                &dir,
                "ssh",
                "cat > /dev/null\necho 'mkdir: cannot create directory: Permission denied' >&2\nexit 1",
            ),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let mut context = context(&dir);
    const VALUE: &str = "zzq-the-secret-itself";
    context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", VALUE)]);

    let err = runner
        .apply(&context, &compiled_with_secret(), &KeptLog::default())
        .expect_err("the delivery fails");
    // CodeQL's "cleartext logging of sensitive information": the value is on
    // ssh's stdin, and nothing a failure carries may repeat it. The host does
    // not trust a plugin to mask, so the runner keeps it out of every field.
    // Each assertion names the field it failed on, and prints none of them.
    assert!(!err.msg.contains(VALUE), "the message repeats the value");
    assert!(!err.output.contains(VALUE), "the output repeats the value");
    assert!(
        !err.command.contains(VALUE),
        "the command repeats the value"
    );
    for failure in &err.failures {
        assert!(
            !failure.summary.contains(VALUE),
            "a failure summary repeats the value"
        );
        assert!(
            !failure.resource.contains(VALUE)
                && !failure.endpoint.contains(VALUE)
                && !failure.tool_code.contains(VALUE),
            "a failure's place repeats the value"
        );
    }
}

#[test]
fn a_delivery_over_a_sudo_account_runs_as_sudo_and_a_root_one_does_not() {
    // The stand-in answers `id -u` as the account would, then records how it
    // was called for the delivery itself.
    let how = |dir: &Path, uid: &str| {
        recording(
            dir,
            "ssh",
            &format!(
                "case \"$*\" in\n  *'id -u'*) echo {uid} ;;\n  *) echo \"$@\" >> \"{0}/delivery.args\"; cat > /dev/null ;;\nesac\nexit 0",
                dir.display()
            ),
        )
    };

    // A sudo account: the delivery goes through `sudo -n`, and never prompts
    // for a password nobody is there to type.
    let dir = scratch(TMP, "secret-sudo");
    let sudo_runner = CloudInitRunner {
        wait: Some(Wait {
            program: how(&dir, "1000"),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        sudo: Sudo::Auto,
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let mut sudo_context = context(&dir);
    sudo_context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "hunter2")]);
    sudo_runner
        .apply(&sudo_context, &compiled_with_secret(), &KeptLog::default())
        .expect("the secret is delivered");
    let calls = read(dir.join("delivery.args"));
    assert!(
        calls.lines().any(|call| call.ends_with("sudo -n sh")),
        "a delivery as a sudo account goes through sudo: {calls}"
    );

    // Root: no sudo, which a minimal image may not have.
    let root = scratch(TMP, "secret-root");
    let root_runner = CloudInitRunner {
        wait: Some(Wait {
            program: how(&root, "0"),
            args: vec!["-l".into(), "root".into()],
        }),
        sudo: Sudo::Auto,
        ..runner(&root, "echo 'Valid schema user-data'")
    };
    let mut root_context = context(&root);
    root_context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "hunter2")]);
    root_runner
        .apply(&root_context, &compiled_with_secret(), &KeptLog::default())
        .expect("the secret is delivered");
    let calls = read(root.join("delivery.args"));
    assert!(
        calls.lines().any(|call| call.ends_with(" sh")),
        "a root delivery runs its script: {calls}"
    );
    assert!(
        !calls.contains("sudo"),
        "a root delivery needs no sudo: {calls}"
    );
}

#[test]
fn a_boot_still_waiting_for_a_secret_fails_as_timed_out() {
    let dir = scratch(TMP, "secret-timeout");
    let runner = CloudInitRunner {
        wait: Some(Wait {
            program: recording(
                &dir,
                "ssh",
                "case \"$*\" in\n  *cloud-init*) sleep 30 ;;\n  *) cat > /dev/null ;;\nesac\nexit 0",
            ),
            args: vec!["-l".into(), "ubuntu".into()],
        }),
        secret_wait: Duration::from_millis(300),
        ..runner(&dir, "echo 'Valid schema user-data'")
    };
    let mut context = context(&dir);
    context.secrets = secrets(&[(SecretRef::new(41), "tls_key_secret", "hunter2")]);

    let err = runner
        .apply(&context, &compiled_with_secret(), &KeptLog::default())
        .expect_err("the wait is stopped at its bound");
    assert_eq!(
        err.failures.first().map(|f| f.cause.as_str()),
        Some("timed-out"),
        "{err}"
    );
}
