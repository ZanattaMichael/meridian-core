//! Endpoints: services a deployment runs that report their own test cases.
//!
//! In a lifecycle case's verify phase, Meridian reads each endpoint's case
//! report, by `GET` of a URL or by running a command that prints it, and
//! checks every case in it. Each case is a result of its own, so a failed
//! `database` case is named in the run's results, not left in a log.
//!
//! A case report is JSON: an object whose `cases` lists objects with an
//! `id` and a `status` of `pass`, `fail`, `skip` or `error`, each with an
//! optional `message`, `durationMs` and `details`; or one such case object
//! on its own. `status`, `service` and anything else beside `cases` are
//! read too, and kept for assertions.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use meridian_expr::{Scope, Template};
use meridian_value::Value;

use crate::document::{Endpoint, Source};
use crate::run::Status;

/// How long Meridian waits between two reads of an endpoint under `wait`.
const EVERY: Duration = Duration::from_secs(5);
/// How long one read may take: a `GET`, or a command.
const READ_LIMIT: Duration = Duration::from_secs(120);
/// How much of a command's error output a failure quotes.
const STDERR_SHOWN: usize = 400;

/// One case an endpoint reported, or one Meridian expected and did not
/// get, as a result of its own.
#[derive(Clone, Debug, PartialEq)]
pub struct EndpointCase {
    /// The endpoint's `name`.
    pub endpoint: String,
    /// The case's `id`. Empty when the endpoint gave no report at all: the
    /// row then says why.
    pub id: String,
    pub status: Status,
    /// The case's own `message`, or Meridian's reason.
    pub message: String,
    /// The case's `durationMs`, else 0.
    pub millis: u128,
}

impl EndpointCase {
    /// `<endpoint>/<case>`, or the endpoint alone for a report that could
    /// not be read.
    pub fn label(&self) -> String {
        if self.id.is_empty() {
            self.endpoint.clone()
        } else {
            format!("{}/{}", self.endpoint, self.id)
        }
    }
}

/// What reading every endpoint came to.
#[derive(Default)]
pub(crate) struct Readings {
    /// One row per case, endpoint by endpoint, in the report's order, then
    /// each required case the report left out.
    pub cases: Vec<EndpointCase>,
    /// Why verify fails, one line each.
    pub failures: Vec<String>,
    /// `endpoints.<name>` for assertions.
    pub values: BTreeMap<String, Value>,
}

/// Reads every endpoint, in order. `dir` is where a command runs; `scope`
/// decides each `url` and `command`; `stop` says the case's time is up, so
/// no endpoint waits past it.
pub(crate) fn read_all(
    endpoints: &[Endpoint],
    dir: &Path,
    scope: &Scope,
    stop: &dyn Fn() -> bool,
) -> Readings {
    let mut out = Readings::default();
    for endpoint in endpoints {
        let reading = read_one(endpoint, dir, scope, stop);
        out.failures.extend(reading.failures);
        out.cases.extend(reading.cases);
        out.values.insert(endpoint.name.clone(), reading.value);
    }
    out
}

struct Reading {
    cases: Vec<EndpointCase>,
    failures: Vec<String>,
    value: Value,
}

fn read_one(endpoint: &Endpoint, dir: &Path, scope: &Scope, stop: &dyn Fn() -> bool) -> Reading {
    let name = &endpoint.name;
    let source = match decide(&endpoint.from, scope) {
        Ok(source) => source,
        Err(why) => return unread(name, format!("cannot be asked: {why}")),
    };
    let deadline = endpoint.wait.map(|wait| Instant::now() + wait);
    let mut attempts = 0u32;
    loop {
        attempts += 1;
        let reading = match fetch(&source, dir).and_then(|text| parse(&text)) {
            Ok(report) => judge(endpoint, &report),
            Err(why) => unread(name, why),
        };
        let left = deadline.map(|d| d.saturating_duration_since(Instant::now()));
        let more = left.is_some_and(|left| !left.is_zero());
        if reading.failures.is_empty() || !more || stop() {
            let mut reading = reading;
            if !reading.failures.is_empty() && attempts > 1 {
                reading.failures.push(format!(
                    "endpoint {name}: still failing after {attempts} reads over {}",
                    shown(endpoint.wait.unwrap_or_default())
                ));
            }
            return reading;
        }
        std::thread::sleep(left.unwrap_or_default().min(EVERY));
    }
}

/// An endpoint that gave no report: one row in its own name.
fn unread(name: &str, why: String) -> Reading {
    Reading {
        cases: vec![EndpointCase {
            endpoint: name.to_owned(),
            id: String::new(),
            status: Status::Error,
            message: why.clone(),
            millis: 0,
        }],
        failures: vec![format!("endpoint {name}: {why}")],
        value: Value::Map(
            [
                ("status".to_owned(), Value::String("error".to_owned())),
                ("error".to_owned(), Value::String(why)),
                ("cases".to_owned(), Value::Map(BTreeMap::new())),
            ]
            .into_iter()
            .collect(),
        ),
    }
}

/// Where to read from, with every interpolation decided.
#[derive(Debug)]
enum Decided {
    Url(String),
    Command(Vec<String>),
}

fn decide(source: &Source, scope: &Scope) -> Result<Decided, String> {
    let one = |t: &Template| -> Result<String, String> {
        let value = t.eval(scope).map_err(|e| e.to_string())?;
        match value {
            Value::String(s) => Ok(s),
            Value::Int(n) => Ok(n.to_string()),
            Value::Uint(n) => Ok(n.to_string()),
            Value::Float(n) => Ok(n.to_string()),
            Value::Bool(b) => Ok(b.to_string()),
            Value::Secret(_) => Err("a secret cannot be part of an endpoint".to_owned()),
            other => Err(format!("expected text, found {}", other.describe())),
        }
    };
    Ok(match source {
        Source::Url(t) => Decided::Url(one(t)?),
        Source::Command(pieces) => {
            Decided::Command(pieces.iter().map(one).collect::<Result<_, _>>()?)
        }
    })
}

/// The report's text.
fn fetch(source: &Decided, dir: &Path) -> Result<String, String> {
    match source {
        Decided::Url(url) => get(url),
        Decided::Command(argv) => run(argv, dir),
    }
}

/// `GET`, read whatever the status: a service whose cases fail answers
/// `503` with the report.
fn get(url: &str) -> Result<String, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(READ_LIMIT))
        .timeout_connect(Some(Duration::from_secs(10)))
        .user_agent(concat!("meridian/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let mut answer = agent
        .get(url)
        .header("accept", "application/json")
        .call()
        .map_err(|e| format!("GET {url}: {e}"))?;
    let status = answer.status().as_u16();
    let text = answer
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("GET {url}: the answer could not be read: {e}"))?;
    if text.trim().is_empty() {
        return Err(format!("GET {url} answered {status} with no report"));
    }
    Ok(text)
}

/// Runs the command and gives back what it printed. A non-zero exit is not
/// itself a failure: a checker may print the report and exit 1 because a
/// case failed. Printing no report is.
fn run(argv: &[String], dir: &Path) -> Result<String, String> {
    let shown_cmd = argv.join(" ");
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("`{shown_cmd}` could not start: {e}"))?;
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let mut bytes = Vec::new();
                let _ = pipe.read_to_end(&mut bytes);
                text = String::from_utf8_lossy(&bytes).into_owned();
            }
            text
        })
    };
    let stdout = reader(
        child
            .stdout
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let stderr = reader(
        child
            .stderr
            .take()
            .map(|p| Box::new(p) as Box<dyn Read + Send>),
    );
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if started.elapsed() >= READ_LIMIT => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("`{shown_cmd}`: {e}")),
        }
    };
    let out = stdout.join().unwrap_or_default();
    let err = stderr.join().unwrap_or_default();
    let Some(status) = status else {
        return Err(format!(
            "`{shown_cmd}` was stopped after {}",
            shown(READ_LIMIT)
        ));
    };
    if out.trim().is_empty() {
        let tail = tail(&err);
        return Err(format!(
            "`{shown_cmd}` printed no report ({}){}",
            match status.code() {
                Some(code) => format!("exit {code}"),
                None => "stopped by a signal".to_owned(),
            },
            if tail.is_empty() {
                String::new()
            } else {
                format!(": {tail}")
            }
        ));
    }
    Ok(out)
}

/// The end of a command's error output, on one line.
fn tail(text: &str) -> String {
    let one: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.len() <= STDERR_SHOWN {
        return one;
    }
    let mut start = one.len() - STDERR_SHOWN;
    while !one.is_char_boundary(start) {
        start += 1;
    }
    format!("...{}", &one[start..])
}

/// A case report, read.
#[derive(Debug, PartialEq)]
struct Report {
    /// The report's own `status`, when it gives one.
    status: Option<String>,
    pub cases: Vec<ReportedCase>,
    /// The whole report, for `endpoints.<name>`.
    pub raw: serde_json::Value,
}

#[derive(Debug, PartialEq)]
struct ReportedCase {
    pub id: String,
    /// `pass`, `fail`, `skip` or `error`.
    pub status: String,
    pub message: String,
    pub millis: u128,
    pub details: serde_json::Value,
}

const STATUSES: &[&str] = &["pass", "fail", "skip", "error"];

/// Reads a case report: an object with `cases`, or one case object.
fn parse(text: &str) -> Result<Report, String> {
    let raw: serde_json::Value = serde_json::from_str(text.trim()).map_err(|e| {
        format!(
            "the answer is not JSON ({e}); it begins {:?}",
            text.trim().chars().take(80).collect::<String>()
        )
    })?;
    let Some(object) = raw.as_object() else {
        return Err("the answer is not a case report: expected a JSON object".to_owned());
    };
    let list: Vec<&serde_json::Value> = match object.get("cases") {
        Some(serde_json::Value::Array(items)) => items.iter().collect(),
        Some(_) => return Err("`cases` must be a list".to_owned()),
        None if object.contains_key("id") && object.contains_key("status") => vec![&raw],
        None => {
            return Err(
                "the answer is not a case report: it has no `cases`, and is not one case \
                 (`id` and `status`)"
                    .to_owned(),
            )
        }
    };
    let mut cases = Vec::new();
    for (i, item) in list.into_iter().enumerate() {
        let at = |field: &str| format!("cases[{i}].{field}");
        let id = item
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| format!("{} must be text that is not empty", at("id")))?;
        let status = item
            .get("status")
            .and_then(serde_json::Value::as_str)
            .filter(|s| STATUSES.contains(s))
            .ok_or_else(|| {
                format!(
                    "{} of case {id:?} must be one of {}",
                    at("status"),
                    STATUSES.join(", ")
                )
            })?;
        if cases.iter().any(|c: &ReportedCase| c.id == id) {
            return Err(format!("case {id:?} is reported twice"));
        }
        cases.push(ReportedCase {
            id: id.to_owned(),
            status: status.to_owned(),
            message: item
                .get("message")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            millis: item
                .get("durationMs")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(0) as u128,
            details: item
                .get("details")
                .cloned()
                .unwrap_or(serde_json::Value::Null),
        });
    }
    let status = object
        .get("cases")
        .and(object.get("status"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    Ok(Report { status, cases, raw })
}

/// Checks a report against the endpoint: every case reported, then each
/// required case the report left out.
fn judge(endpoint: &Endpoint, report: &Report) -> Reading {
    let name = &endpoint.name;
    let mut cases = Vec::new();
    let mut failures = Vec::new();
    for case in &report.cases {
        let required = endpoint.require.contains(&case.id);
        let (status, message) = match case.status.as_str() {
            "pass" => (Status::Passed, case.message.clone()),
            "fail" => (Status::Failed, case.message.clone()),
            "error" => (Status::Error, case.message.clone()),
            _ if required => (
                Status::Failed,
                format!("required, and skipped: {}", case.message),
            ),
            _ => (Status::Skipped, case.message.clone()),
        };
        match status {
            Status::Failed | Status::Error => failures.push(format!(
                "endpoint {name}: case {} {}{}",
                case.id,
                if case.status == "skip" {
                    "was skipped, and is required"
                } else if status == Status::Error {
                    "could not check"
                } else {
                    "failed"
                },
                if case.message.is_empty() {
                    String::new()
                } else {
                    format!(": {}", case.message)
                }
            )),
            _ => {}
        }
        cases.push(EndpointCase {
            endpoint: name.clone(),
            id: case.id.clone(),
            status,
            message,
            millis: case.millis,
        });
    }
    for id in &endpoint.require {
        if !report.cases.iter().any(|c| c.id == *id) {
            failures.push(format!(
                "endpoint {name}: case {id} is required, and the report does not hold it"
            ));
            cases.push(EndpointCase {
                endpoint: name.clone(),
                id: id.clone(),
                status: Status::Failed,
                message: "required, and not reported".to_owned(),
                millis: 0,
            });
        }
    }
    // A report that says it failed fails, even when no case it lists did.
    if failures.is_empty() {
        if let Some(word @ ("fail" | "error")) = report.status.as_deref() {
            failures.push(format!(
                "endpoint {name}: the report's status is {word}, though no case failed"
            ));
        }
    }
    let mut value = match Value::from(report.raw.clone()) {
        Value::Map(map) => map,
        _ => BTreeMap::new(),
    };
    // `cases` by id, so an assertion reads endpoints.api.cases.database.
    value.insert(
        "cases".to_owned(),
        Value::Map(
            report
                .cases
                .iter()
                .map(|c| {
                    let mut case = BTreeMap::new();
                    case.insert("status".to_owned(), Value::String(c.status.clone()));
                    case.insert("message".to_owned(), Value::String(c.message.clone()));
                    case.insert("durationMs".to_owned(), Value::Int(c.millis as i64));
                    case.insert("details".to_owned(), Value::from(c.details.clone()));
                    (c.id.clone(), Value::Map(case))
                })
                .collect(),
        ),
    );
    // Meridian's own verdict, beside the report's.
    value.insert(
        "reported".to_owned(),
        report
            .status
            .clone()
            .map(Value::String)
            .unwrap_or(Value::Null),
    );
    value.insert(
        "status".to_owned(),
        Value::String(if failures.is_empty() { "pass" } else { "fail" }.to_owned()),
    );
    Reading {
        cases,
        failures,
        value: Value::Map(value),
    }
}

fn shown(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 60 && s.is_multiple_of(60) {
        format!("{}m", s / 60)
    } else {
        format!("{s}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn endpoint(require: &[&str]) -> Endpoint {
        Endpoint {
            name: "api".to_owned(),
            from: Source::Url(Template::parse("http://127.0.0.1:1/v1/report").unwrap()),
            require: require.iter().map(|s| (*s).to_owned()).collect(),
            wait: None,
        }
    }

    const REPORT: &str = r#"{
      "schema": "meridian-probe/v1",
      "service": {"name": "probe-api", "platform": "kubernetes"},
      "status": "pass",
      "cases": [
        {"id": "process", "status": "pass", "message": "running", "durationMs": 0},
        {"id": "database", "status": "pass", "message": "a row was written", "durationMs": 32,
         "details": {"serverVersion": "17.12"}},
        {"id": "dependencies", "status": "skip", "message": "PROBE_DEPENDENCIES is not set"}
      ]
    }"#;

    #[test]
    fn every_case_is_a_row_and_a_skip_that_is_not_required_passes() {
        let reading = judge(&endpoint(&["database"]), &parse(REPORT).unwrap());
        assert!(reading.failures.is_empty(), "{:?}", reading.failures);
        let rows: Vec<(String, Status)> = reading
            .cases
            .iter()
            .map(|c| (c.label(), c.status))
            .collect();
        assert_eq!(
            rows,
            vec![
                ("api/process".to_owned(), Status::Passed),
                ("api/database".to_owned(), Status::Passed),
                ("api/dependencies".to_owned(), Status::Skipped),
            ]
        );
        assert_eq!(reading.cases[1].millis, 32);
        let Value::Map(value) = reading.value else {
            panic!()
        };
        assert_eq!(value["status"], Value::String("pass".to_owned()));
        let Value::Map(cases) = &value["cases"] else {
            panic!()
        };
        let Value::Map(database) = &cases["database"] else {
            panic!()
        };
        let Value::Map(details) = &database["details"] else {
            panic!()
        };
        assert_eq!(details["serverVersion"], Value::String("17.12".to_owned()));
    }

    #[test]
    fn a_required_case_that_is_skipped_or_missing_fails() {
        let reading = judge(&endpoint(&["dependencies", "dns"]), &parse(REPORT).unwrap());
        assert_eq!(
            reading.failures,
            vec![
                "endpoint api: case dependencies was skipped, and is required: PROBE_DEPENDENCIES is not set",
                "endpoint api: case dns is required, and the report does not hold it",
            ]
        );
        let failed: Vec<String> = reading
            .cases
            .iter()
            .filter(|c| c.status == Status::Failed)
            .map(EndpointCase::label)
            .collect();
        assert_eq!(failed, vec!["api/dependencies", "api/dns"]);
    }

    #[test]
    fn a_failed_or_errored_case_fails_with_its_message() {
        let report = parse(
            r#"{"cases": [
              {"id": "database", "status": "fail", "message": "connection refused"},
              {"id": "dns", "status": "error", "message": "no resolver"}
            ]}"#,
        )
        .unwrap();
        let reading = judge(&endpoint(&[]), &report);
        assert_eq!(
            reading.failures,
            vec![
                "endpoint api: case database failed: connection refused",
                "endpoint api: case dns could not check: no resolver",
            ]
        );
        assert_eq!(reading.cases[1].status, Status::Error);
    }

    #[test]
    fn a_report_that_says_it_failed_fails_even_when_its_cases_pass() {
        let report =
            parse(r#"{"status": "fail", "cases": [{"id": "a", "status": "pass"}]}"#).unwrap();
        let reading = judge(&endpoint(&[]), &report);
        assert_eq!(
            reading.failures,
            vec!["endpoint api: the report's status is fail, though no case failed"]
        );
    }

    #[test]
    fn one_case_on_its_own_is_a_report() {
        let report = parse(r#"{"id": "database", "status": "pass", "message": "ok"}"#).unwrap();
        assert_eq!(report.cases.len(), 1);
        assert_eq!(report.status, None);
        assert!(judge(&endpoint(&["database"]), &report).failures.is_empty());
    }

    #[test]
    fn what_is_not_a_report_is_said_plainly() {
        for (text, wanted) in [
            ("ok", "the answer is not JSON"),
            ("[]", "expected a JSON object"),
            ("{}", "it has no `cases`"),
            (r#"{"cases": {}}"#, "`cases` must be a list"),
            (r#"{"cases": [{"status": "pass"}]}"#, "cases[0].id"),
            (
                r#"{"cases": [{"id": "a", "status": "ok"}]}"#,
                "cases[0].status",
            ),
            (
                r#"{"cases": [{"id": "a", "status": "pass"}, {"id": "a", "status": "pass"}]}"#,
                "reported twice",
            ),
        ] {
            let err = parse(text).unwrap_err();
            assert!(err.contains(wanted), "{text}: {err}");
        }
    }

    #[test]
    fn a_command_prints_the_report_and_its_exit_code_does_not_decide() {
        let dir = std::env::temp_dir();
        #[cfg(unix)]
        {
            let argv: Vec<String> = [
                "sh",
                "-c",
                r#"printf '{"cases":[{"id":"a","status":"fail"}]}'; exit 1"#,
            ]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
            let text = run(&argv, &dir).unwrap();
            assert!(text.contains("\"fail\""));
            let quiet: Vec<String> = ["sh", "-c", "echo broken >&2; exit 3"]
                .iter()
                .map(|s| (*s).to_owned())
                .collect();
            let err = run(&quiet, &dir).unwrap_err();
            assert!(err.contains("printed no report (exit 3): broken"), "{err}");
        }
        let err = run(&["meridian-no-such-program".to_owned()], &dir).unwrap_err();
        assert!(err.contains("could not start"), "{err}");
    }

    #[test]
    fn an_endpoint_that_cannot_be_reached_is_one_error_row() {
        let scope = Scope::new();
        let readings = read_all(
            &[endpoint(&["database"])],
            &std::env::temp_dir(),
            &scope,
            &|| false,
        );
        assert_eq!(readings.cases.len(), 1);
        assert_eq!(readings.cases[0].label(), "api");
        assert_eq!(readings.cases[0].status, Status::Error);
        assert!(readings.failures[0].starts_with("endpoint api: GET http://127.0.0.1:1/v1/report"));
    }

    /// A scope whose `data.hostile` is `value`.
    fn hostile(value: &str) -> Scope {
        Scope::new().with(
            "data",
            Value::Map(
                [("hostile".to_owned(), Value::String(value.to_owned()))]
                    .into_iter()
                    .collect(),
            ),
        )
    }

    fn argv(pieces: &[&str]) -> Source {
        Source::Command(pieces.iter().map(|p| Template::parse(p).unwrap()).collect())
    }

    /// Every way a shell would run a second command. None may run: a
    /// `command` is an argument list, and a placed value is one argument.
    #[cfg(unix)]
    #[test]
    fn a_hostile_value_in_a_command_is_one_argument_and_never_runs() {
        let dir = std::env::temp_dir().join(format!("meridian-inject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("pwned");
        let m = marker.display().to_string();
        let payloads = [
            format!("x; touch {m}"),
            format!("x && touch {m}"),
            format!("x | touch {m}"),
            format!("$(touch {m})"),
            format!("`touch {m}`"),
            format!("x\ntouch {m}"),
            format!("x' ; touch {m} ; '"),
            format!("x\" ; touch {m} ; \""),
            format!("> {m}"),
            format!("--output={m}"),
        ];
        for payload in &payloads {
            // The author's fixed script prints how many arguments it got and
            // the first, as a case; the hostile value only ever arrives as $1.
            let source = argv(&[
                "sh",
                "-c",
                r#"printf '{"cases":[{"id":"args","status":"pass","message":"%s"}]}' "$#""#,
                "sh",
                "${{ data.hostile }}",
            ]);
            let Decided::Command(decided) = decide(&source, &hostile(payload)).unwrap() else {
                panic!()
            };
            assert_eq!(decided[4], *payload, "the value is placed as written");
            let text = run(&decided, &dir).unwrap();
            let report = parse(&text).unwrap();
            assert_eq!(
                report.cases[0].message, "1",
                "{payload:?} split into arguments"
            );
            assert!(!marker.exists(), "{payload:?} ran a command");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_hostile_program_name_is_a_name_and_never_a_command_line() {
        let dir = std::env::temp_dir().join(format!("meridian-inject-prog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let marker = dir.join("pwned");
        let payload = format!("sh -c 'touch {}'", marker.display());
        let Decided::Command(decided) =
            decide(&argv(&["${{ data.hostile }}"]), &hostile(&payload)).unwrap()
        else {
            panic!()
        };
        let err = run(&decided, &dir).unwrap_err();
        assert!(err.contains("could not start"), "{err}");
        assert!(!marker.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_placed_value_that_looks_like_an_interpolation_is_not_decided_again() {
        let source = argv(&["echo", "${{ data.hostile }}"]);
        let Decided::Command(decided) = decide(&source, &hostile("${{ env('HOME') }}")).unwrap()
        else {
            panic!()
        };
        assert_eq!(decided[1], "${{ env('HOME') }}");
        let url = Source::Url(Template::parse("http://127.0.0.1/${{ data.hostile }}").unwrap());
        let Decided::Url(decided) = decide(&url, &hostile("${{ env('HOME') }}")).unwrap() else {
            panic!()
        };
        assert_eq!(decided, "http://127.0.0.1/${{ env('HOME') }}");
    }

    /// A value that would add a header or a second request to the `GET` is
    /// refused before anything is sent.
    #[test]
    fn a_hostile_value_in_a_url_sends_nothing() {
        use std::io::Read as _;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        for payload in [
            "v1/report HTTP/1.1\r\nX-Injected: 1\r\n\r\nGET /admin",
            "v1/report\nX-Injected: 1",
            "v1/report HTTP/1.1",
        ] {
            let url = Source::Url(
                Template::parse(&format!("http://127.0.0.1:{port}/${{{{ data.hostile }}}}"))
                    .unwrap(),
            );
            let Decided::Url(decided) = decide(&url, &hostile(payload)).unwrap() else {
                panic!()
            };
            let err = get(&decided).unwrap_err();
            assert!(err.starts_with("GET "), "{payload:?}: {err}");
            // Nothing reached the listener.
            match listener.accept() {
                Ok((mut stream, _)) => {
                    let mut seen = String::new();
                    let _ = stream.read_to_string(&mut seen);
                    panic!("{payload:?} sent a request: {seen:?}");
                }
                Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock),
            }
        }
    }

    #[test]
    fn a_secret_is_never_placed_in_a_command() {
        let scope = Scope::new().with(
            "data",
            Value::Map(
                [(
                    "hostile".to_owned(),
                    Value::Secret(meridian_value::SecretRef::new(0)),
                )]
                .into_iter()
                .collect(),
            ),
        );
        let err = decide(&argv(&["echo", "${{ data.hostile }}"]), &scope).unwrap_err();
        assert!(err.contains("secret"), "{err}");
    }

    #[test]
    fn a_url_reads_the_stages_it_interpolates() {
        let mut e = endpoint(&[]);
        e.from = Source::Url(
            Template::parse("http://${{ stages.web.outputs.address }}:8080/v1/report").unwrap(),
        );
        let stages = Value::Map(
            [(
                "web".to_owned(),
                Value::Map(
                    [(
                        "outputs".to_owned(),
                        Value::Map(
                            [("address".to_owned(), Value::String("10.0.0.4".to_owned()))]
                                .into_iter()
                                .collect(),
                        ),
                    )]
                    .into_iter()
                    .collect(),
                ),
            )]
            .into_iter()
            .collect(),
        );
        let scope = Scope::new().with("stages", stages);
        match decide(&e.from, &scope).unwrap() {
            Decided::Url(url) => assert_eq!(url, "http://10.0.0.4:8080/v1/report"),
            Decided::Command(_) => panic!(),
        }
    }
}
