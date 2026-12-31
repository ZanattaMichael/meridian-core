//! A small, complete plugin, for tests and as a worked example.
//!
//! Its "tool" is a directory. Compiling turns each `file` resource into one
//! artifact file; applying copies the artifact into the work directory and
//! remembers what it wrote, so a plan is a real comparison against real
//! state. That is enough to exercise every part of the protocol without
//! installing anything.
//!
//! A few magic words in a file's content make it misbehave on purpose:
//! `FAIL` makes the tool fail at that file, `HANG` makes it run until the host
//! stops it (`HANG_TOOL` does the same with a real child process, where there
//! is a shell), `PANIC` panics the runner, and
//! `EXIT` kills the whole plugin process mid-run.
//!
//! `FAKE_FAIL_ONCE=<file>` fails the first apply that finds `<file>` missing,
//! and creates it; every later apply that sees the same variable passes,
//! whichever document it is. One marker serves the whole run, so use it with
//! one cell and one document. `meridian lab run` reruns a cell that failed
//! once, so this is how a test reaches a flaky cell through the real command
//! rather than a canned result.
//!
//! It takes secrets, as a real target does. A secret in a param is compiled
//! as the reference `<<secret NAME>>`, which its tool would resolve when it
//! runs; when it runs, the values are handed to the tool in a private file,
//! and `secrets-delivery.json` in the work directory says what was handed
//! over and how (never a value). A test that must see the bytes reach the
//! tool names a file in `FAKE_SECRET_SINK`, and the tool copies the private
//! file there. `FAKE_SECRETS=none` makes it a target that takes no secret.
//!
//! It destroys: each file the state holds is removed, and an applied file
//! holding `LOCKED` fails the destroy there. `FAKE_DESTROY=off` makes it a
//! target that cannot destroy.
//!
//! It inspects: a file's applied content is read from the state, with each
//! secret reference resolved as its tool would show it. `FAKE_INSPECT=off`
//! makes it a target that cannot.
//!
//! It reports the version of its tool, `1.0.0` unless `FAKE_TOOL_VERSION`
//! says otherwise, which lands in the run record as the tool version.
//!
//! It gathers facts: a fixed set (`facts.os.family`, `facts.kernel`,
//! `facts.hostname`, ...) for the endpoint. `FAKE_FACTS=off` makes it a target
//! that cannot; `extra` adds a `vars.*` and a `secret.*` key, and `hang`
//! blocks the gather, as an unreachable endpoint would.
//!
//! It acts: a notify with action `touch` on a `file` is Meridian-run, and
//! acting appends `touch <id>` to `acts.log` in the work directory. An
//! applied file holding `NOACT` fails it. `FAKE_CHANGES=ids` names each
//! change by its resource id instead of its file, so a change triggers one. `FAKE_ACTS=off` makes it a
//! target that acts on nothing.
//!
//! It imports as well. Its tool's "existing configuration" is a `*.fake`
//! file of `name = content` lines, each of which becomes a `file` resource.
//! A line that starts with `?` is something the importer does not
//! understand, which it reports instead of dropping, and a line that is only
//! `BROKEN` is a syntax error.
//!
//! It exports schemas too, for `meridian schema sync`: its "tool" describes
//! the `file` type with a nested `owner` mapping and a `size` the tool sets,
//! reports itself as `faketool 1.0` pinned to `fakelib 2.3`, and writes a
//! `schemas.log` line in the work directory each time, so a test can see
//! the sync happened. `FAKE_SCHEMAS=fail` makes the export fail as a tool
//! would; `FAKE_SCHEMAS=none` serves no schema source at all.
//!
//! It serves a data source named as the target (decision 0114): a `Data`
//! layer `from: fake` gets its `settings.values` back; `settings.fail` is an
//! error with that text. `FAKE_DATA=none` serves none.
//!
//! A call that hangs is one switch per call, set to `hang`: `FAKE_DATA`, `FAKE_EMIT`,
//! `FAKE_IMPORT`, `FAKE_SCHEMAS`, `FAKE_OUTPUTS`, `FAKE_IDENTIFIERS` and
//! `FAKE_INSPECT` (as `FAKE_CHECK`, `FAKE_PROBE` and `FAKE_FACTS` already
//! do). The call sleeps for [`HANG`] before it answers, which is longer
//! than a test's deadline and short enough that the plugin still exits
//! when the host closes it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

/// How long a call switched to `hang` sleeps before it answers.
pub const HANG: Duration = Duration::from_secs(3);

/// Sleeps for [`HANG`] when `var` is set to `hang`.
fn hang_if(var: &str) {
    if std::env::var(var).as_deref() == Ok("hang") {
        std::thread::sleep(HANG);
    }
}

use meridian_sdk::debug::DebugLevel;
use meridian_sdk::failure::{Cause, Failure};
use meridian_sdk::{
    canonical_map, decode_map, serve, Adoption, Applied, Artifact, Capabilities, Category, Change,
    ChangeAction, CompileError, Data, DocumentKind, Emitted, Emitter, ImportError, ImportFormat,
    ImportNote, ImportSource, Imported, ImportedDocument, ImportedResource, Importer, Log,
    NoteLevel, Operations, Output, ParamKind, ParamSchema, Plan, Plugin, ResourceGraph,
    ResourceSchema, RunContext, RunError, Runner, SchemaExport, SchemaRequest, SchemaSource,
    ServeError, Value, Warning,
};

/// The compiling half: each `file` resource becomes one artifact file.
pub struct Fake;

/// `fake`, or for a copy of the plugin installed as
/// `meridian-target-fake-<more>`, `fake-<more>`: a second target, for a test
/// that moves a document from one tool to another.
fn name() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        std::env::current_exe()
            .ok()
            .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
            .and_then(|stem| stem.strip_prefix("meridian-target-").map(str::to_owned))
            .filter(|name| name.starts_with("fake"))
            .unwrap_or_else(|| "fake".to_owned())
    })
}

impl Emitter for Fake {
    fn name(&self) -> &str {
        name()
    }

    /// `FAKE_TOOL_VERSION` is the version the stand-in tool says it is; the
    /// run record keeps it and `diagnose --against` compares two runs' values,
    /// so setting it differently between two runs stands in for a tool that
    /// was upgraded in between. It defaults to `1.0.0`.
    fn tool_version(&self) -> String {
        std::env::var("FAKE_TOOL_VERSION").unwrap_or_else(|_| "1.0.0".to_owned())
    }

    fn supported_resource_types(&self) -> Vec<String> {
        vec!["file".to_owned()]
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            native_notify: false,
            synthetic_notify: true,
            runtime_condition: false,
            secrets: std::env::var("FAKE_SECRETS").as_deref() != Ok("none"),
            credentials: std::env::var("FAKE_SECRETS").as_deref() != Ok("none"),
            // A cloud credential is handed over the same way as a host's:
            // the fake has no provider to tell, so it records the handover.
            cloud_credentials: std::env::var("FAKE_SECRETS").as_deref() != Ok("none"),
            // So is an on-premises one, and the endpoint's server.
            onprem_credentials: std::env::var("FAKE_SECRETS").as_deref() != Ok("none"),
            cluster_credentials: false,
            // FAKE_NARROW=on makes it a target whose runner can narrow its
            // tool to named endpoints and resources, as Terraform's -target
            // and Ansible's --limit do. Default: it cannot, so a narrowed
            // run of it is refused.
            narrow_endpoint: std::env::var("FAKE_NARROW").as_deref() == Ok("on"),
            narrow_resource: std::env::var("FAKE_NARROW").as_deref() == Ok("on"),
            // Adopts as a stateful tool does: the identifier is written
            // beside the file, and the first plan reports an adoption.
            // FAKE_ADOPT stands it in for a target that adopts by
            // converging, or for one that cannot adopt.
            adopt: match std::env::var("FAKE_ADOPT").as_deref() {
                Ok("none") => Adoption::None,
                Ok("converge") => Adoption::Converge,
                Ok("replace") => Adoption::Replace,
                _ => Adoption::Import,
            },
        }
    }

    // The fake stands in for a provisioning tool in one stage of a test and
    // for a configuration tool in the next. Containerization is the one
    // category that takes both kinds of document, so that is what it states.
    fn category(&self) -> Category {
        Category::Containerization
    }

    fn target_versions(&self) -> Vec<String> {
        vec!["1".to_owned(), "2.4".to_owned()]
    }

    /// One tool-wide setting, so a test can see `spec.settings` arrive and
    /// another key be refused before the plugin is asked.
    fn settings_keys(&self) -> Vec<String> {
        vec!["mode".to_owned()]
    }

    /// With FAKE_TAGS=on, `file` is described as taking a `tags` mapping,
    /// as a cloud resource is, and its tags are written beside it.
    fn resource_schemas(&self) -> Vec<ResourceSchema> {
        if std::env::var("FAKE_TAGS").as_deref() != Ok("on") {
            return Vec::new();
        }
        let mut file = ResourceSchema::open("file", "A file with the given content.");
        file.params = vec![
            ParamSchema::new("content", ParamKind::String, "What the file holds."),
            ParamSchema::new("tags", ParamKind::Map, "Labels on the file."),
        ];
        vec![file]
    }

    fn emit(&self, graph: &ResourceGraph, data: &Data) -> Result<Emitted, CompileError> {
        hang_if("FAKE_EMIT");
        let mut emitted = Emitted::default();
        // A secret is written as a reference its tool resolves when it runs,
        // never as a value: the emitter has none.
        let graph = graph.secrets_written_as(|name| format!("<<secret {name}>>"));
        // A value imported from another document is written the same way: as
        // the reference this stand-in's tool resolves when it runs, so a
        // document can read `${greeting}` on a target that takes inputs.
        // A sensitive one says so, so a test can see the host told it.
        let sensitive = graph.sensitive_imports.clone();
        let graph = graph.imports_written_as(|name| {
            if sensitive.iter().any(|s| s == name) {
                format!("<<sensitive input {name}>>")
            } else {
                format!("<<input {name}>>")
            }
        });
        for resource in &graph.resources {
            if resource.r#type != "file" {
                return Err(CompileError::for_resource(
                    resource,
                    &meridian_sdk::rules::UNSUPPORTED_RESOURCE_TYPE,
                    format!(
                        "the fake target has no mapping for type {:?}",
                        resource.r#type
                    ),
                ));
            }
            let content = match resource.params.get("content") {
                Some(Value::String(s)) => s.clone(),
                Some(other) => other.canonical(),
                None => String::new(),
            };
            if resource.state == "absent" {
                emitted.warnings.push(Warning {
                    target: String::new(),
                    resource: resource.id.clone(),
                    msg: "an absent file is simply left out".to_owned(),
                });
                continue;
            }
            emitted
                .artifact
                .files
                .insert(format!("files/{}", resource.id), content);
            if let Some(Value::Map(tags)) = resource.params.get("tags") {
                emitted
                    .artifact
                    .files
                    .insert(format!("tags/{}", resource.id), canonical_map(tags));
            }
            // The identifier a target that imports records, or, for one that
            // replaces, the mark that what the resource names is taken over:
            // either way the first plan reports an adoption, and after the
            // apply the thing is in place and nothing is left to adopt.
            if !resource.adopt.is_empty()
                && matches!(
                    self.capabilities().adopt,
                    Adoption::Import | Adoption::Replace
                )
            {
                emitted.artifact.files.insert(
                    format!("{ADOPT_DIR}{}", resource.id),
                    resource.adopt.clone(),
                );
            }
        }
        // The credential the host, or the cloud, is reached with: what a
        // compile knows of it, which is never a value.
        if let Some(credential) = &graph.credential {
            emitted.artifact.files.insert(
                "credential.txt".to_owned(),
                format!(
                    "{}\nsecret fields: {}\n",
                    credential.summary(),
                    credential.secret_fields.join(", ")
                ),
            );
        }
        // The document's settings, as they arrived.
        if !graph.settings.is_empty() {
            emitted.artifact.files.insert(
                "settings.txt".to_owned(),
                format!("{}\n", meridian_sdk::canonical_map(&graph.settings)),
            );
        }
        // A declared output is compiled into the artifact, as a real target
        // compiles one into its tool's own output block.
        for output in &graph.outputs {
            emitted
                .artifact
                .files
                .insert(format!("outputs/{}", output.name), output.value.clone());
        }
        // The resolved data is echoed so a test can see it arrive intact.
        if !data.is_empty() {
            emitted
                .artifact
                .files
                .insert("data.json".to_owned(), canonical_map(data));
        }
        Ok(emitted)
    }
}

/// The running half. Its state is `state.json` in the work directory.
pub struct FakeRunner {
    pub operations: Operations,
    /// Whether the tool takes inputs, which it then echoes when it applies.
    pub accepts_inputs: bool,
    /// Whether the tool saves a plan when asked and applies exactly a saved
    /// one; `FAKE_SAVES_PLANS=none` makes it a plugin that does not.
    pub saves_plans: bool,
}

/// The one setting the fake runner declares: a greeting the tool writes to
/// the work directory when it applies, so a host test can see which value
/// reached it. Read through `meridian_sdk::settings`, so the project's
/// `meridian.yaml` counts as it does for a real plugin.
pub fn settings() -> Vec<meridian_sdk::Setting> {
    vec![meridian_sdk::Setting::new(
        "greeting",
        "FAKE_GREETING",
        "hello",
        "What the tool writes to greeting.txt when it applies.",
    )]
}

/// The greeting as the environment and the project configure it.
pub fn greeting() -> String {
    meridian_sdk::settings::text(&settings()[0])
}

/// Hands the run's secrets to the tool the way a real plugin would, in a
/// file only the user can read, and records in the work directory what was
/// handed over and how, never a value. The file lives as long as the
/// returned value.
/// What `--tool-debug` does to the fake tool. At any level it prints what
/// a careless tool's trace would: every secret it was handed, in the clear,
/// for the host to mask.
pub const DEBUG: &[DebugLevel] = &[
    DebugLevel::env(&[("FAKE_DEBUG", "1")]),
    DebugLevel::env(&[("FAKE_DEBUG", "2")]),
    DebugLevel::env(&[("FAKE_DEBUG", "3")]),
];

fn debug_output(context: &RunContext, log: &dyn Log) {
    let Some(level) = meridian_sdk::debug::pick(DEBUG, context.debug_level) else {
        return;
    };
    log.err(&format!("fake-tool debug: {}", level.describe()));
    for (name, value) in context.secrets.iter() {
        let text = value.expose(|bytes| String::from_utf8_lossy(bytes).into_owned());
        log.err(&format!("fake-tool debug: secret {name} is {text}"));
    }
}

fn hand_over_secrets(
    context: &RunContext,
    log: &dyn Log,
) -> Result<Option<meridian_sdk::SecretFile>, RunError> {
    let record = context.work_dir.join("secrets-delivery.json");
    if context.secrets.is_empty() {
        let _ = fs::remove_file(&record);
        return Ok(None);
    }
    let file = context
        .secrets
        .json_file("secrets.json", str::to_owned)
        .map_err(|e| RunError::new(format!("writing the secrets file: {e}")))?;
    let names: Vec<Value> = context
        .secrets
        .names()
        .into_iter()
        .map(Value::from)
        .collect();
    let delivery = BTreeMap::from([
        ("names".to_owned(), Value::List(names)),
        ("channel".to_owned(), Value::from("file")),
        ("in_memory".to_owned(), Value::Bool(file.in_memory())),
        (
            "bytes".to_owned(),
            Value::Int(context.secrets.iter().map(|(_, v)| v.len() as i64).sum()),
        ),
    ]);
    fs::write(&record, canonical_map(&delivery))
        .map_err(|e| RunError::new(format!("recording the delivery: {e}")))?;
    log.err(&format!(
        "{} secret(s) handed over in a private file",
        context.secrets.len()
    ));
    if let Some(sink) = std::env::var_os("FAKE_SECRET_SINK") {
        fs::copy(file.path(), sink)
            .map_err(|e| RunError::new(format!("copying the secrets to the sink: {e}")))?;
    }
    Ok(Some(file))
}

/// Hands the credential's secret fields to the tool as a real plugin would,
/// in a file only the user can read, and records what was handed over and
/// how, never a value. The file lives as long as the returned value.
fn hand_over_credential(
    context: &RunContext,
    log: &dyn Log,
) -> Result<Option<meridian_sdk::SecretFile>, RunError> {
    let record = context.work_dir.join("credential-delivery.json");
    let Some(credential) = &context.credential else {
        let _ = fs::remove_file(&record);
        return Ok(None);
    };
    let fields: Vec<(String, &meridian_sdk::SecretValue)> = credential
        .secrets()
        .map(|(field, value)| (Value::String(field.to_owned()).canonical(), value))
        .collect();
    let mut parts = vec![meridian_sdk::Part::Text("{")];
    for (i, (key, value)) in fields.iter().enumerate() {
        if i > 0 {
            parts.push(meridian_sdk::Part::Text(","));
        }
        parts.push(meridian_sdk::Part::Text(key));
        parts.push(meridian_sdk::Part::Text(":\""));
        parts.push(meridian_sdk::Part::JsonString(value));
        parts.push(meridian_sdk::Part::Text("\""));
    }
    parts.push(meridian_sdk::Part::Text("}\n"));
    let file = meridian_sdk::SecretFile::create("credential.json", &parts)
        .map_err(|e| RunError::new(format!("writing the credential file: {e}")))?;
    let delivery = BTreeMap::from([
        ("name".to_owned(), Value::from(credential.name())),
        ("type".to_owned(), Value::from(credential.kind())),
        ("ambient".to_owned(), Value::Bool(credential.ambient())),
        (
            "text".to_owned(),
            Value::Map(
                credential
                    .declared
                    .text
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
                    .collect(),
            ),
        ),
        (
            "flags".to_owned(),
            Value::Map(
                credential
                    .declared
                    .flags
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::Bool(*v)))
                    .collect(),
            ),
        ),
        (
            "secretFields".to_owned(),
            Value::List(
                credential
                    .declared
                    .secret_fields
                    .iter()
                    .map(|f| Value::from(f.as_str()))
                    .collect(),
            ),
        ),
        ("channel".to_owned(), Value::from("file")),
    ]);
    fs::write(&record, canonical_map(&delivery))
        .map_err(|e| RunError::new(format!("recording the delivery: {e}")))?;
    log.err(&format!(
        "credential {} handed over in a private file",
        credential.summary()
    ));
    if let Some(sink) = std::env::var_os("FAKE_CREDENTIAL_SINK") {
        fs::copy(file.path(), sink)
            .map_err(|e| RunError::new(format!("copying the credential to the sink: {e}")))?;
    }
    Ok(Some(file))
}

/// What the last apply wrote, by artifact path.
/// The artifact's files as one value, which is what the fake's saved plan
/// is made of.
fn files_of(artifact: &Artifact) -> Value {
    Value::Map(
        artifact
            .files
            .iter()
            .map(|(path, content)| (path.clone(), Value::from(content.as_str())))
            .collect(),
    )
}

/// The artifact a narrowed run acts on: only the named resources' files, and
/// nothing at all when the stage's host is not one of the named endpoints.
/// The fake narrows the way a tool does, so a host can be tested end to end.
fn narrowed(context: &RunContext, artifact: &Artifact) -> Artifact {
    let Some(narrow) = context.narrow.as_ref() else {
        return artifact.clone();
    };
    if !narrow.endpoints.is_empty()
        && !context.host.is_empty()
        && !narrow.endpoints.iter().any(|e| e == &context.host)
    {
        return Artifact::default();
    }
    if narrow.resources.is_empty() {
        return artifact.clone();
    }
    // A resource's files are named `files/<id>`, `tags/<id>` or `adopt/<id>`;
    // anything with no path separator (the credential record) is kept.
    let keep = |path: &str| {
        !path.contains('/')
            || path
                .rsplit('/')
                .next()
                .is_some_and(|id| narrow.resources.iter().any(|r| r == id))
    };
    let files = artifact
        .files
        .iter()
        .filter(|(path, _)| keep(path))
        .map(|(path, content)| (path.clone(), content.clone()))
        .collect();
    Artifact { files }
}

fn read_state(work_dir: &Path) -> Result<BTreeMap<String, Value>, RunError> {
    match fs::read(work_dir.join("state.json")) {
        Ok(bytes) => decode_map(&bytes).map_err(RunError::new),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(RunError::new(format!("reading the state file: {e}"))),
    }
}

/// Where a compile writes the identifier a resource adopts. It is the
/// tool's import, not a file it manages, so a plan never reports it.
const ADOPT_DIR: &str = "adopt/";

/// What a change names: the file's path, or with `FAKE_CHANGES=ids` the id
/// of the resource it was compiled from, as a tool that traces its report
/// back to the document does.
fn traced(path: &str) -> String {
    match path.strip_prefix("files/") {
        Some(id) if std::env::var("FAKE_CHANGES").as_deref() == Ok("ids") => id.to_owned(),
        _ => path.to_owned(),
    }
}

/// A change as the tool reports it, named as [`traced`] says.
fn reported(change: Change) -> Change {
    Change {
        resource: traced(&change.resource),
        ..change
    }
}

fn diff(state: &BTreeMap<String, Value>, artifact: &Artifact) -> Vec<Change> {
    let mut changes = Vec::new();
    for (path, content) in &artifact.files {
        if path.starts_with(ADOPT_DIR) {
            continue;
        }
        let adopted = path
            .strip_prefix("files/")
            .is_some_and(|id| artifact.files.contains_key(&format!("{ADOPT_DIR}{id}")));
        let action = match state.get(path) {
            None if adopted => ChangeAction::Adopt,
            None => ChangeAction::Create,
            Some(Value::String(old)) if old == content => continue,
            Some(_) => ChangeAction::Update,
        };
        changes.push(Change {
            resource: path.clone(),
            action,
            summary: format!("{} bytes", content.len()),
        });
    }
    for path in state.keys() {
        if !path.starts_with(ADOPT_DIR) && !artifact.files.contains_key(path) {
            changes.push(Change {
                resource: path.clone(),
                action: ChangeAction::Delete,
                summary: String::new(),
            });
        }
    }
    changes
}

/// A delete for every file the state holds, as a destroy removes them.
fn removals(state: &BTreeMap<String, Value>) -> Vec<Change> {
    state
        .keys()
        .filter(|path| !path.starts_with(ADOPT_DIR))
        .map(|path| Change {
            resource: path.clone(),
            action: ChangeAction::Delete,
            summary: String::new(),
        })
        .collect()
}

fn outputs_of(state: &BTreeMap<String, Value>, context: &RunContext) -> Vec<Output> {
    let mut outputs = vec![
        Output {
            name: "file_count".to_owned(),
            value: Value::Int(state.len() as i64),
            sensitive: false,
        },
        Output {
            name: "token".to_owned(),
            value: Value::from("s3cret-for-the-next-stage"),
            sensitive: true,
        },
    ];
    // Declared outputs. `${id.content}` is the content of that file, which is
    // this tool's one attribute; anything else is taken as written. A name
    // starting `secret_` is reported as sensitive.
    for (path, expression) in state {
        let Some(name) = path.strip_prefix("outputs/") else {
            continue;
        };
        let Value::String(expression) = expression else {
            continue;
        };
        let value = expression
            .strip_prefix("${")
            .and_then(|e| e.strip_suffix(".content}"))
            .and_then(|id| state.get(&format!("files/{id}")))
            .cloned()
            .unwrap_or_else(|| Value::from(expression.as_str()));
        outputs.push(Output {
            name: name.to_owned(),
            value,
            sensitive: name.starts_with("secret_"),
        });
    }
    if let Some(greeting) = context.inputs.get("greeting") {
        outputs.push(Output {
            name: "greeting".to_owned(),
            value: greeting.clone(),
            sensitive: false,
        });
    }
    outputs
}

impl Runner for FakeRunner {
    fn operations(&self) -> Operations {
        self.operations
    }

    fn debug_levels(&self) -> &'static [DebugLevel] {
        DEBUG
    }

    fn settings(&self) -> Vec<meridian_sdk::Setting> {
        settings()
    }

    fn accepts_inputs(&self) -> bool {
        self.accepts_inputs
    }

    fn saves_plans(&self) -> bool {
        self.saves_plans
    }

    /// `FAKE_FACTS=off` stands it in for a plugin that cannot gather facts.
    fn gathers_facts(&self) -> bool {
        std::env::var("FAKE_FACTS").as_deref() != Ok("off")
    }

    fn facts(&self, context: &RunContext, endpoint: &str) -> Result<meridian_sdk::Facts, RunError> {
        let mode = std::env::var("FAKE_FACTS");
        let mode = mode.as_deref().unwrap_or("");
        if mode == "hang" {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
        let host = if endpoint.is_empty() {
            context.host.clone()
        } else {
            endpoint.to_owned()
        };
        let mut values = Data::new();
        values.insert("facts.os.family".to_owned(), Value::from("Linux"));
        values.insert("facts.os.name".to_owned(), Value::from("fake"));
        values.insert("facts.os.version".to_owned(), Value::from("1.0"));
        values.insert("facts.kernel".to_owned(), Value::from("6.0.0-fake"));
        values.insert("facts.hostname".to_owned(), Value::String(host.clone()));
        values.insert("facts.fqdn".to_owned(), Value::String(host));
        values.insert("facts.cpu.count".to_owned(), Value::Int(2));
        values.insert("facts.memory.totalMb".to_owned(), Value::Int(1024));
        if mode == "extra" {
            values.insert("vars.x".to_owned(), Value::from("not a fact"));
            values.insert("secret.y".to_owned(), Value::from("not a fact"));
        }
        // `FAKE_FACTS=context` reports what the gather was handed rather than
        // a hostname, so a test can see the context that reached the plugin.
        if mode == "context" {
            values.insert(
                "facts.hostname".to_owned(),
                Value::String(format!(
                    "secrets={} credential={}",
                    context.secrets.len(),
                    context
                        .credential
                        .as_ref()
                        .map(|c| c.name().to_owned())
                        .unwrap_or_else(|| "none".to_owned())
                )),
            );
        }
        Ok(meridian_sdk::Facts::new(values))
    }

    fn plan(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Plan, RunError> {
        let state = read_state(&context.work_dir)?;
        let _secrets = hand_over_secrets(context, log)?;
        let _credential = hand_over_credential(context, log)?;
        debug_output(context, log);
        let narrowed_artifact = narrowed(context, artifact);
        let artifact = &narrowed_artifact;
        log.out(&format!(
            "comparing {} files for {} on {}",
            artifact.files.len(),
            context.document,
            context.host
        ));
        if artifact.files.values().any(|c| c.contains("HANG")) {
            hang(log)?;
        }
        let changes = diff(&state, artifact);
        log.err(&format!("{} to change", changes.len()));
        // The saved plan is the files the plan was taken for, so that an
        // apply handed it can tell a stale one. As Terraform's would, it
        // holds every value, so it is not saved when the run handed over a
        // secret: that is the host's fallback being exercised, not a fault.
        let saved = if context.save_plan && self.saves_plans && context.secrets.is_empty() {
            let mut plan: BTreeMap<String, Value> = BTreeMap::new();
            plan.insert("files".to_owned(), files_of(artifact));
            plan.insert("planned".to_owned(), Value::Int(changes.len() as i64));
            log.err("plan saved");
            Some(meridian_sdk::SavedPlan::new(canonical_map(&plan)))
        } else {
            None
        };
        Ok(Plan {
            changes: changes.into_iter().map(reported).collect(),
            unknown: artifact.files.values().any(|c| c.contains("UNKNOWN")),
            saved,
        })
    }

    fn apply(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Applied, RunError> {
        // The first apply that finds the marker missing fails and creates it,
        // so the next apply (of any document) passes.
        if let Some(marker) = std::env::var_os("FAKE_FAIL_ONCE") {
            let marker = PathBuf::from(marker);
            if !marker.exists() {
                fs::write(&marker, b"the first apply failed\n")
                    .map_err(|e| RunError::new(format!("writing {}: {e}", marker.display())))?;
                return Err(RunError::new(format!(
                    "the first apply was told to fail, and wrote {}",
                    marker.display()
                )));
            }
        }
        let mut state = read_state(&context.work_dir)?;
        let _secrets = hand_over_secrets(context, log)?;
        let _credential = hand_over_credential(context, log)?;
        debug_output(context, log);
        let narrowed_artifact = narrowed(context, artifact);
        let artifact = &narrowed_artifact;
        // A saved plan is applied as the tool would apply its own: for the
        // files it was taken for and no others, and what was handed over is
        // recorded where a host test can read it. The record holds no value.
        let from_plan = context.work_dir.join("applied-from-plan.json");
        match &context.saved_plan {
            None => {
                let _ = fs::remove_file(&from_plan);
            }
            Some(saved) => {
                let plan = decode_map(&saved.data)
                    .map_err(|e| RunError::new(format!("the saved plan is unreadable: {e}")))?;
                if plan.get("files") != Some(&files_of(artifact)) {
                    return Err(RunError::new(
                        "the saved plan is stale: it was taken for other files than these",
                    ));
                }
                let mut record: BTreeMap<String, Value> = BTreeMap::new();
                record.insert("bytes".to_owned(), Value::Int(saved.data.len() as i64));
                record.insert(
                    "changes".to_owned(),
                    Value::List(
                        saved
                            .changes
                            .iter()
                            .map(|c| Value::from(c.to_string().as_str()))
                            .collect(),
                    ),
                );
                fs::write(&from_plan, canonical_map(&record))
                    .map_err(|e| RunError::new(format!("recording the saved plan: {e}")))?;
                log.err(&format!(
                    "applying the saved plan of {} changes",
                    saved.changes.len()
                ));
            }
        }
        // The one setting, written where a host test can read which value
        // reached the tool.
        fs::write(context.work_dir.join("greeting.txt"), greeting())
            .map_err(|e| RunError::new(format!("writing the greeting: {e}")))?;
        // Tools echo their variables more often than anyone would like. This
        // one does it on purpose, so a host's masking has something to catch.
        if !context.inputs.is_empty() {
            log.err(&format!("inputs: {}", canonical_map(&context.inputs)));
        }
        let planned = diff(&state, artifact);
        let mut done = Vec::new();
        let save = |state: &BTreeMap<String, Value>| {
            fs::write(context.work_dir.join("state.json"), canonical_map(state))
                .map_err(|e| RunError::new(format!("writing the state file: {e}")))
        };

        for change in planned {
            let path = context.work_dir.join("current").join(&change.resource);
            log.out(&format!("{} {}", change.action, change.resource));
            if change.action == ChangeAction::Delete {
                let _ = fs::remove_file(&path);
                state.remove(&change.resource);
                done.push(reported(change));
                continue;
            }
            let content = &artifact.files[&change.resource];
            if content.contains("PANIC") {
                panic!("the fake runner was told to panic");
            }
            if content.contains("EXIT") {
                eprintln!("the fake plugin was told to die");
                std::process::exit(7);
            }
            if content.contains("FAIL") {
                save(&state)?;
                // A failure the way a real tool's structured report gives
                // one. Its detail echoes the inputs, so a host's masking
                // has something to catch there too.
                let failure = Failure::new(
                    Cause::ResourceFailed,
                    change
                        .resource
                        .strip_prefix("files/")
                        .unwrap_or(&change.resource),
                    format!("could not write {}: disk on fire", change.resource),
                )
                .endpoint(context.host.as_str())
                .code("EFIRE")
                .detail(format!("inputs: {}", canonical_map(&context.inputs)));
                return Err(RunError {
                    msg: format!("could not write {}", change.resource),
                    command: "fake-tool apply --password=***".to_owned(),
                    exit_code: Some(3),
                    output: "disk on fire\n".to_owned(),
                    changes: done,
                    failures: vec![failure],
                });
            }
            if content.contains("HANG") {
                // What was done so far is kept, as a real tool's state is.
                save(&state)?;
                if let Err(mut stopped) = hang(log) {
                    stopped.changes = done;
                    return Err(stopped);
                }
            }
            let written = path
                .parent()
                .map(fs::create_dir_all)
                .unwrap_or(Ok(()))
                .and_then(|()| fs::write(&path, content));
            if let Err(e) = written {
                save(&state)?;
                return Err(RunError {
                    msg: format!("writing {}: {e}", path.display()),
                    changes: done,
                    ..RunError::default()
                });
            }
            state.insert(change.resource.clone(), Value::from(content.as_str()));
            done.push(reported(change));
        }
        save(&state)?;
        Ok(Applied {
            changes: done,
            outputs: outputs_of(&state, context),
        })
    }

    fn outputs(&self, context: &RunContext) -> Result<Vec<Output>, RunError> {
        hang_if("FAKE_OUTPUTS");
        let state = read_state(&context.work_dir)?;
        if state.is_empty() {
            return Err(RunError::new("nothing has been applied yet"));
        }
        Ok(outputs_of(&state, context))
    }

    /// `FAKE_DESTROY=off` stands it in for a plugin that cannot destroy.
    fn destroys(&self) -> bool {
        std::env::var("FAKE_DESTROY").as_deref() != Ok("off")
    }

    /// A delete for each file the state holds.
    fn plan_destroy(
        &self,
        context: &RunContext,
        _artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Plan, RunError> {
        let state = read_state(&context.work_dir)?;
        log.out(&format!("{} files to remove", state.len()));
        Ok(Plan {
            changes: removals(&state),
            unknown: false,
            saved: None,
        })
    }

    /// Removes each file the state holds and empties the state. A file whose
    /// applied content holds `LOCKED` fails the destroy there, and `HANG`
    /// waits to be stopped, each with what was removed before it.
    fn destroy(
        &self,
        context: &RunContext,
        _artifact: &Artifact,
        log: &dyn Log,
    ) -> Result<Vec<Change>, RunError> {
        let mut state = read_state(&context.work_dir)?;
        let save = |state: &BTreeMap<String, Value>| {
            fs::write(context.work_dir.join("state.json"), canonical_map(state))
                .map_err(|e| RunError::new(format!("writing the state file: {e}")))
        };
        let mut done = Vec::new();
        for change in removals(&state) {
            let applied = match state.get(&change.resource) {
                Some(Value::String(text)) => text.clone(),
                _ => String::new(),
            };
            log.out(&format!("delete {}", change.resource));
            if applied.contains("LOCKED") {
                save(&state)?;
                return Err(RunError {
                    msg: format!("could not remove {}", change.resource),
                    command: "fake-tool destroy".to_owned(),
                    exit_code: Some(4),
                    output: "file is locked\n".to_owned(),
                    changes: done,
                    failures: Vec::new(),
                });
            }
            if applied.contains("HANG") {
                save(&state)?;
                if let Err(mut stopped) = hang(log) {
                    stopped.changes = done;
                    return Err(stopped);
                }
            }
            let _ = fs::remove_file(context.work_dir.join("current").join(&change.resource));
            state.remove(&change.resource);
            done.push(change);
        }
        save(&state)?;
        Ok(done)
    }

    /// `FAKE_IDENTIFIERS=off` stands it in for a plugin that cannot report
    /// what it manages.
    fn reads_identifiers(&self) -> bool {
        std::env::var("FAKE_IDENTIFIERS").as_deref() != Ok("off")
    }

    /// Each file the state holds, by its resource id; its identifier is
    /// `fake-<id>`, as a cloud's would be some id of its own.
    fn identifiers(&self, context: &RunContext) -> Result<BTreeMap<String, String>, RunError> {
        hang_if("FAKE_IDENTIFIERS");
        let state = read_state(&context.work_dir)?;
        if state.is_empty() {
            return Err(RunError::new("nothing has been applied yet"));
        }
        Ok(state
            .keys()
            .filter_map(|path| path.strip_prefix("files/"))
            .map(|id| (id.to_owned(), format!("fake-{id}")))
            .collect())
    }

    /// `FAKE_INSPECT=off` stands it in for a plugin that cannot read one
    /// resource.
    fn inspects(&self) -> bool {
        std::env::var("FAKE_INSPECT").as_deref() != Ok("off")
    }

    /// A file's applied content, with each secret reference resolved as its
    /// tool would show it, and whether it is the content the artifact
    /// declares. Reads the state; writes nothing.
    fn inspect(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        resource: &str,
        endpoint: &str,
    ) -> Result<meridian_sdk::Inspection, RunError> {
        hang_if("FAKE_INSPECT");
        let path = format!("files/{resource}");
        let command = format!("fake-tool show {path} --on {endpoint}");
        if artifact.files.values().any(|c| c.contains("FAIL")) {
            let mut e = RunError::new(format!("fake-tool cannot read {path}"));
            e.command = command;
            return Err(e);
        }
        let state = read_state(&context.work_dir)?;
        let Some(Value::String(applied)) = state.get(&path) else {
            return Ok(meridian_sdk::Inspection {
                found: false,
                in_desired_state: Some(!artifact.files.contains_key(&path)),
                command,
                ..Default::default()
            });
        };
        let mut shown = applied.clone();
        for (name, value) in context.secrets.iter() {
            let text = value.expose(|bytes| String::from_utf8_lossy(bytes).into_owned());
            shown = shown.replace(&format!("<<secret {name}>>"), &text);
        }
        Ok(meridian_sdk::Inspection {
            found: true,
            actual: Data::from([("content".to_owned(), Value::String(shown))]),
            in_desired_state: Some(artifact.files.get(&path) == Some(applied)),
            command,
        })
    }

    /// `FAKE_CHECK=off` stands it in for a plugin that cannot check.
    fn checks(&self) -> bool {
        std::env::var("FAKE_CHECK").as_deref() != Ok("off")
    }

    /// Reports a `tool` and an `endpoint` check about this step, changing
    /// nothing. A document whose applied content holds `UNREACHABLE` fails
    /// the endpoint check. `collect` adds the engine's own evidence.
    ///
    /// `FAKE_CHECK` also selects what a host that does not trust its plugin
    /// is tested against: `hang` stops until a deadline passes, `report-secrets`
    /// says what it was handed, `leak` echoes [`CHECK_LEAK`] in every field,
    /// `flood` returns more evidence than a host keeps, and `unstated` sends a
    /// status it never gave.
    fn check(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        endpoint: &str,
        collect: bool,
    ) -> Result<meridian_sdk::Checked, RunError> {
        match std::env::var("FAKE_CHECK").as_deref() {
            Ok("hang") => {
                for _ in 0..30 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            Ok("report-secrets") => {
                let names = context.secrets.names();
                let detail = if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                };
                let credential = match &context.credential {
                    None => "none".to_owned(),
                    Some(held) => {
                        let mut fields: Vec<&str> =
                            held.secrets().map(|(field, _)| field).collect();
                        fields.sort_unstable();
                        if fields.is_empty() {
                            held.name().to_owned()
                        } else {
                            format!("{} {}", held.name(), fields.join(", "))
                        }
                    }
                };
                return Ok(meridian_sdk::Checked {
                    checks: vec![
                        meridian_sdk::Check::ok("secrets", detail),
                        meridian_sdk::Check::ok("credential", credential),
                    ],
                    evidence: Vec::new(),
                });
            }
            Ok("leak") => {
                return Ok(meridian_sdk::Checked {
                    checks: vec![
                        meridian_sdk::Check::ok("tool", format!("fake-tool read {CHECK_LEAK}")),
                        meridian_sdk::Check::warn(
                            "credential",
                            format!("{CHECK_LEAK} was refused"),
                            format!("rotate {CHECK_LEAK}"),
                        ),
                    ],
                    evidence: format!("last_run_report.yaml: password={CHECK_LEAK}\n").into_bytes(),
                });
            }
            Ok("flood") => {
                return Ok(meridian_sdk::Checked {
                    checks: vec![meridian_sdk::Check::ok("tool", "fake-tool is on PATH")],
                    evidence: vec![b'x'; 2 << 20],
                });
            }
            Ok("unstated") => {
                return Ok(meridian_sdk::Checked {
                    checks: vec![meridian_sdk::Check {
                        name: "tool".to_owned(),
                        status: meridian_sdk::CheckStatus::Unspecified,
                        detail: String::new(),
                        fix: String::new(),
                    }],
                    evidence: Vec::new(),
                });
            }
            _ => {}
        }
        let mut checks = vec![
            meridian_sdk::Check::ok("tool", "fake-tool is on PATH"),
            if artifact.files.values().any(|c| c.contains("UNREACHABLE")) {
                meridian_sdk::Check::fail(
                    "endpoint",
                    format!("{endpoint} did not answer"),
                    "check the host and the connection",
                )
            } else {
                meridian_sdk::Check::ok("endpoint", format!("{endpoint} answered"))
            },
        ];
        let evidence = if collect {
            checks.push(meridian_sdk::Check::ok(
                "evidence",
                "fake-tool status collected",
            ));
            format!("fake-tool status on {endpoint}\n").into_bytes()
        } else {
            Vec::new()
        };
        Ok(meridian_sdk::Checked { checks, evidence })
    }

    /// The probes the fake offers, so a host's probe path can be tested end to
    /// end. `FAKE_PROBE=off` stands it in for a plugin that offers none.
    fn probes(&self) -> Vec<meridian_sdk::ProbeDecl> {
        if std::env::var("FAKE_PROBE").as_deref() == Ok("off") {
            return Vec::new();
        }
        vec![
            meridian_sdk::ProbeDecl::new("status", "whether fake-tool is present and answers"),
            meridian_sdk::ProbeDecl::on_request("evidence", "fake-tool's own status, collected"),
        ]
    }

    /// Runs the probes named, or the default set when none is named, changing
    /// nothing. A document whose applied content holds `UNREACHABLE` fails the
    /// `status` probe. `collect` gathers the engine's own evidence.
    ///
    /// `FAKE_PROBE` also selects what a host that does not trust its plugin is
    /// tested against: `hang` stops until a deadline passes, `report-secrets`
    /// says what it was handed, `leak` echoes [`CHECK_LEAK`] in every field,
    /// `flood` returns more evidence than a host keeps, and `unstated` sends a
    /// status it never gave.
    fn probe(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        endpoint: &str,
        names: &[String],
        collect: bool,
    ) -> Result<meridian_sdk::Checked, RunError> {
        match std::env::var("FAKE_PROBE").as_deref() {
            Ok("hang") => {
                for _ in 0..30 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            }
            Ok("report-secrets") => {
                let names = context.secrets.names();
                let detail = if names.is_empty() {
                    "none".to_owned()
                } else {
                    names.join(", ")
                };
                let credential = match &context.credential {
                    None => "none".to_owned(),
                    Some(held) => {
                        let mut fields: Vec<&str> =
                            held.secrets().map(|(field, _)| field).collect();
                        fields.sort_unstable();
                        if fields.is_empty() {
                            held.name().to_owned()
                        } else {
                            format!("{} {}", held.name(), fields.join(", "))
                        }
                    }
                };
                return Ok(meridian_sdk::Checked {
                    checks: vec![
                        meridian_sdk::Check::ok("secrets", detail),
                        meridian_sdk::Check::ok("credential", credential),
                    ],
                    evidence: Vec::new(),
                });
            }
            Ok("leak") => {
                return Ok(meridian_sdk::Checked {
                    checks: vec![
                        meridian_sdk::Check::ok("status", format!("fake-tool read {CHECK_LEAK}")),
                        meridian_sdk::Check::warn(
                            "evidence",
                            format!("{CHECK_LEAK} was refused"),
                            format!("rotate {CHECK_LEAK}"),
                        ),
                    ],
                    evidence: format!("last_run_report.yaml: password={CHECK_LEAK}\n").into_bytes(),
                });
            }
            Ok("flood") => {
                return Ok(meridian_sdk::Checked {
                    checks: vec![meridian_sdk::Check::ok("status", "fake-tool is present")],
                    evidence: vec![b'x'; 2 << 20],
                });
            }
            Ok("unstated") => {
                return Ok(meridian_sdk::Checked {
                    checks: vec![meridian_sdk::Check {
                        name: "status".to_owned(),
                        status: meridian_sdk::CheckStatus::Unspecified,
                        detail: String::new(),
                        fix: String::new(),
                    }],
                    evidence: Vec::new(),
                });
            }
            _ => {}
        }
        // No name is the default set, not every probe: a probe marked
        // `on_request` runs only when it is asked for.
        let wanted = |probe: &str, in_default_set: bool| {
            if names.is_empty() {
                in_default_set
            } else {
                names.iter().any(|n| n == probe)
            }
        };
        let mut checks = Vec::new();
        if wanted("status", true) {
            checks.push(
                if artifact.files.values().any(|c| c.contains("UNREACHABLE")) {
                    meridian_sdk::Check::fail(
                        "status",
                        format!("{endpoint} did not answer"),
                        "check the host and the connection",
                    )
                } else {
                    meridian_sdk::Check::ok("status", "fake-tool is present")
                },
            );
        }
        if wanted("evidence", false) {
            checks.push(meridian_sdk::Check::ok(
                "evidence",
                format!("fake-tool status read on {endpoint}"),
            ));
        }
        let evidence = if collect {
            format!("fake-tool status on {endpoint}\n").into_bytes()
        } else {
            Vec::new()
        };
        Ok(meridian_sdk::Checked { checks, evidence })
    }

    /// `FAKE_ACTS=off` stands it in for a plugin that acts on nothing.
    fn acts(&self) -> Vec<meridian_sdk::ActSchema> {
        if std::env::var("FAKE_ACTS").as_deref() == Ok("off") {
            return Vec::new();
        }
        vec![meridian_sdk::ActSchema::new("file", &["touch"])]
    }

    /// Appends `<action> <resource>` to `acts.log`; an applied file holding
    /// `NOACT` fails instead.
    fn act(
        &self,
        context: &RunContext,
        _artifact: &Artifact,
        resource: &str,
        action: &str,
        log: &dyn Log,
    ) -> Result<meridian_sdk::Acted, RunError> {
        let path = format!("files/{resource}");
        let command = format!("fake-tool {action} {path}");
        log.out(&command);
        let state = read_state(&context.work_dir)?;
        if matches!(state.get(&path), Some(Value::String(c)) if c.contains("NOACT")) {
            let mut e = RunError::new(format!("fake-tool could not {action} {path}"));
            e.command = command;
            e.failures = vec![Failure::new(
                Cause::ResourceFailed,
                resource,
                format!("{action} failed"),
            )];
            return Err(e);
        }
        let mut file = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(context.work_dir.join("acts.log"))
            .map_err(|e| RunError::new(format!("writing acts.log: {e}")))?;
        use std::io::Write as _;
        writeln!(file, "{action} {resource}")
            .map_err(|e| RunError::new(format!("writing acts.log: {e}")))?;
        Ok(meridian_sdk::Acted { command })
    }
}

/// Runs until the host stops the run, as a tool waiting on a prompt or a dead
/// connection would, and reports the stop the way [`meridian_sdk::Tool`]
/// does. Gives up after ten minutes, so a test that forgets to stop it does
/// not hold a build forever.
fn hang(log: &dyn Log) -> Result<(), RunError> {
    log.err("fake-tool is waiting for something that will never happen");
    let started = std::time::Instant::now();
    #[cfg(unix)]
    if std::env::var_os("FAKE_HANG_TOOL").is_some() {
        // A real child process, stopped the way the SDK stops any tool.
        return meridian_sdk::tool::Tool::new("sh")
            .args(["-c", "sleep 600"])
            .run(log)
            .map(|_| ());
    }
    while !log.cancelled() {
        if started.elapsed() > std::time::Duration::from_secs(600) {
            return Err(RunError::new("fake-tool gave up waiting"));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    Err(RunError {
        msg: "fake-tool was stopped before it finished, because the run was cancelled".to_owned(),
        command: "fake-tool apply --password=***".to_owned(),
        exit_code: None,
        output: "stopped while waiting\n".to_owned(),
        changes: Vec::new(),
        failures: Vec::new(),
    })
}

/// The importing half: each `name = content` line of a `*.fake` file becomes
/// a `file` resource.
pub struct FakeImporter;

impl Importer for FakeImporter {
    fn formats(&self) -> Vec<ImportFormat> {
        vec![ImportFormat::new("fake", "Fake files", &["*.fake"])]
    }

    fn import(&self, source: &ImportSource) -> Result<Imported, ImportError> {
        hang_if("FAKE_IMPORT");
        let name = if source.name.is_empty() {
            "imported".to_owned()
        } else {
            source.name.clone()
        };
        let mut resources = Vec::new();
        let mut notes = Vec::new();
        for (file, text) in &source.files {
            for (index, line) in text.lines().enumerate() {
                let origin = format!("{file}:{}", index + 1);
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                if line == "BROKEN" {
                    return Err(ImportError::at(file, index + 1, "this line is broken"));
                }
                if let Some(what) = line.strip_prefix('?') {
                    notes.push(ImportNote {
                        level: NoteLevel::Untranslated,
                        origin,
                        subject: what.trim().to_owned(),
                        msg: "the fake tool has nothing like this, so it was left out".to_owned(),
                        document: name.clone(),
                        resource: String::new(),
                    });
                    continue;
                }
                let Some((id, content)) = line.split_once('=') else {
                    return Err(ImportError::at(
                        file,
                        index + 1,
                        "expected `name = content`",
                    ));
                };
                resources.push(ImportedResource {
                    id: id.trim().to_owned(),
                    r#type: "file".to_owned(),
                    params: BTreeMap::from([(
                        "content".to_owned(),
                        Value::String(content.trim().to_owned()),
                    )]),
                    origin,
                    ..ImportedResource::default()
                });
            }
        }
        Ok(Imported {
            documents: vec![ImportedDocument {
                kind: DocumentKind::Infrastructure,
                name,
                resources,
                ..ImportedDocument::default()
            }],
            notes,
        })
    }
}

/// Serves the fake plugin, offering the operations `FAKE_OPERATIONS` names
/// (`none`, `plan`, or anything else for all of them), so a host can be
/// checked against a plugin that offers only some. `FAKE_INPUTS=none` makes
/// it a plugin that does not take inputs, and `FAKE_SAVES_PLANS=none` one
/// that does not save plans.
pub fn serve_from_env() -> Result<(), ServeError> {
    let operations = match std::env::var("FAKE_OPERATIONS").as_deref() {
        Ok("none") => None,
        Ok("plan") => Some(Operations {
            plan: true,
            apply: false,
            outputs: false,
        }),
        _ => Some(Operations::ALL),
    };
    let mut plugin = Plugin::new(Fake);
    if std::env::var("FAKE_IMPORT").as_deref() != Ok("none") {
        plugin = plugin.with_importer(FakeImporter);
    }
    if std::env::var("FAKE_DATA").as_deref() != Ok("none") {
        plugin = plugin.with_data_source(FakeData);
    }
    match std::env::var("FAKE_SCHEMAS").as_deref() {
        Ok("none") => {}
        Ok("fail") => plugin = plugin.with_schema_source(FakeSchemas { fail: true }),
        _ => plugin = plugin.with_schema_source(FakeSchemas { fail: false }),
    }
    match operations {
        Some(operations) => serve(plugin.with_runner(FakeRunner {
            operations,
            accepts_inputs: std::env::var("FAKE_INPUTS").as_deref() != Ok("none"),
            saves_plans: std::env::var("FAKE_SAVES_PLANS").as_deref() != Ok("none"),
        })),
        None => serve(plugin),
    }
}

/// The data source half (decision 0114): `from: fake` gives the layer's
/// `settings.values` back, and `settings.fail` is an error with that text.
/// `FAKE_DATA=none` serves no data source; `FAKE_DATA=hang` hangs the read.
pub struct FakeData;

impl meridian_sdk::DataSource for FakeData {
    fn sources(&self) -> Vec<String> {
        vec![name().to_owned()]
    }

    fn read(&self, request: &meridian_sdk::DataSourceRequest) -> Result<Data, String> {
        hang_if("FAKE_DATA");
        if let Some(Value::String(why)) = request.settings.get("fail") {
            return Err(why.clone());
        }
        match request.settings.get("values") {
            Some(Value::Map(values)) => Ok(values.clone()),
            None => Ok(Data::new()),
            Some(other) => Err(format!(
                "settings.values: expected a mapping, found {}",
                other.describe()
            )),
        }
    }
}

/// The schema-exporting half: what the fake tool says its `file` type takes.
pub struct FakeSchemas {
    /// Whether the "tool" fails instead of answering.
    pub fail: bool,
}

/// The schemas the fake tool describes, the same whether served in-process
/// or over the protocol.
pub fn fake_schemas() -> Vec<ResourceSchema> {
    vec![
        ResourceSchema::closed("file", "A file the fake tool writes.")
            .states(&["present", "absent"], "present")
            .param(
                ParamSchema::new("content", ParamKind::String, "What the file holds.").required(),
            )
            .param(
                ParamSchema::new("owner", ParamKind::Map, "Who owns the file.").with_params(vec![
                    ParamSchema::new("name", ParamKind::String, "The owner's login name.")
                        .required(),
                    ParamSchema::new("group", ParamKind::String, "The owning group.")
                        .values(&["staff", "wheel"]),
                ]),
            )
            .param(
                ParamSchema::new("size", ParamKind::Integer, "How many bytes were written.")
                    .computed(),
            )
            .from_source("fakelib 2.3"),
    ]
}

impl SchemaSource for FakeSchemas {
    fn export(&self, request: &SchemaRequest, log: &dyn Log) -> Result<SchemaExport, RunError> {
        log.out("faketool: describing types");
        hang_if("FAKE_SCHEMAS");
        if self.fail {
            return Err(RunError {
                msg: "faketool could not describe its types".to_owned(),
                command: "faketool schema".to_owned(),
                exit_code: Some(3),
                output: "no such library".to_owned(),
                changes: Vec::new(),
                failures: Vec::new(),
            });
        }
        // What was asked for, left where a test can read it.
        let line = format!("types: {}\n", request.types.join(", "));
        let _ = fs::create_dir_all(&request.work_dir);
        let _ = fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(request.work_dir.join("schemas.log"))
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
        let mut export = SchemaExport::new("faketool", "1.0");
        export.pin("fakelib", "2.3");
        export.schemas = fake_schemas();
        for t in &request.types {
            if t != "file" {
                export.note(format!("faketool knows nothing about type {t:?}"));
            }
        }
        Ok(export)
    }
}

/// Builds the plugin binary and returns the directory holding it, for a test
/// that needs the real process. The build is a no-op when it is up to date.
///
/// A test cannot ask Cargo for another package's binary through an
/// environment variable, so it is built here, and Cargo is asked where it put
/// the result: the layout of a target directory is Cargo's business and has
/// changed between releases.
pub fn plugin_dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let name = "meridian-target-fake";
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut build = Command::new(cargo);
        build.args([
            "build",
            "--locked",
            "--message-format=json",
            "-p",
            name,
            "--bin",
            name,
        ]);
        // Built the way the test itself was, so a release test run does not
        // also compile a debug plugin.
        if !cfg!(debug_assertions) {
            build.arg("--release");
        }
        let output = build
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .expect("cargo runs");
        assert!(
            output.status.success(),
            "building the fake plugin:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let messages = String::from_utf8_lossy(&output.stdout);
        let built = messages
            .lines()
            .filter(|line| line.contains("\"reason\":\"compiler-artifact\""))
            .filter_map(executable_in)
            .rfind(|path| path.file_stem().is_some_and(|n| n == name))
            .unwrap_or_else(|| panic!("cargo did not report where it built {name}:\n{messages}"));

        // Discovery loads everything named like a plugin, so the binary gets
        // a directory to itself.
        let dir = built
            .parent()
            .expect("the binary is in a directory")
            .join("fake-plugin");
        std::fs::create_dir_all(&dir).expect("creating the plugin directory");
        // Copied under another name and renamed, so a test process running in
        // parallel never executes a half-written file.
        let staged = dir.join(format!("{name}.{}", std::process::id()));
        std::fs::copy(&built, &staged).expect("copying the plugin binary");
        let placed = dir.join(built.file_name().expect("the binary has a name"));
        if let Err(err) = std::fs::rename(&staged, &placed) {
            // Windows will not replace a program that is running. One that is
            // already in place was built from the same sources moments ago.
            let _ = std::fs::remove_file(&staged);
            assert!(placed.is_file(), "placing {}: {err}", placed.display());
        }
        dir
    })
    .clone()
}

/// The `executable` path in one of Cargo's JSON build messages.
fn executable_in(message: &str) -> Option<PathBuf> {
    let marker = "\"executable\":\"";
    let start = message.find(marker)? + marker.len();
    let rest = &message[start..];
    let mut path = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(PathBuf::from(path)),
            // JSON escapes a backslash or a quote in a path with a backslash.
            '\\' => path.push(chars.next()?),
            c => path.push(c),
        }
    }
    None
}

/// A value that stands in for one a tool prints: what `FAKE_CHECK=leak`
/// returns in every string and in its evidence, so a host that masks what a
/// plugin says can be tested for it. It is long enough to be maskable.
pub const CHECK_LEAK: &str = "correct-horse-battery-staple";

/// The plugin binary itself.
pub fn plugin_path() -> PathBuf {
    plugin_dir().join(format!(
        "meridian-target-fake{}",
        std::env::consts::EXE_SUFFIX
    ))
}

#[cfg(test)]
mod tests {
    use meridian_sdk::{Artifact, CheckStatus, Operations, RunContext, Runner};

    use super::FakeRunner;

    fn runner() -> FakeRunner {
        FakeRunner {
            operations: Operations::COMPILE_ONLY,
            accepts_inputs: false,
            saves_plans: false,
        }
    }

    #[test]
    fn check_reports_a_tool_and_a_reachable_endpoint() {
        let context = RunContext::default();
        let artifact = Artifact::default();
        let checked = runner()
            .check(&context, &artifact, "web-1", false)
            .expect("the fake checks");
        let names: Vec<&str> = checked.checks.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["tool", "endpoint"]);
        assert!(checked.checks.iter().all(|c| c.status == CheckStatus::Ok));
        assert!(checked.evidence.is_empty());
    }

    #[test]
    fn check_fails_an_unreachable_endpoint_and_collects_evidence() {
        let context = RunContext::default();
        let mut artifact = Artifact::default();
        artifact
            .files
            .insert("files/web".to_owned(), "UNREACHABLE".to_owned());
        let checked = runner()
            .check(&context, &artifact, "web-1", true)
            .expect("the fake checks");
        let endpoint = checked
            .checks
            .iter()
            .find(|c| c.name == "endpoint")
            .expect("an endpoint check");
        assert_eq!(endpoint.status, CheckStatus::Fail);
        assert!(!endpoint.fix.is_empty());
        assert!(!checked.evidence.is_empty());
        assert!(checked.checks.iter().any(|c| c.name == "evidence"));
    }
}
