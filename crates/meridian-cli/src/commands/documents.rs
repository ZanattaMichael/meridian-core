//! Reading documents: `validate`, `migrate`, `version`, and the data and
//! backend the other commands share.

use crate::*;

/// Reads and validates the documents. Every problem is reported, each at its
/// own line, before anything else happens.
///
/// A document carrying the teardown label is not a document to run: it is
/// stored beside a source and reached through it. Naming one on the command
/// line — by a glob such as `*.yaml`, or the `imported/*.yaml` a guide
/// suggests — would otherwise run a teardown as an ordinary document and
/// remove what the source just made (decision 0062). Such a document is
/// skipped, with a warning, unless `destroy` is the mode, which alone runs a
/// teardown.
pub(crate) fn load(
    files: &[PathBuf],
    state_dir: &Path,
    allow_teardown: bool,
) -> Result<Bundle, Failure> {
    let problems = |errors: meridian_ir::ErrorList| {
        eprintln!("error: {errors}");
        // A document that does not read is this command's whole result,
        // whichever command it is.
        if json_output() {
            emit(
                false,
                body([
                    ("documents", 0.into()),
                    (
                        "diagnostics",
                        errors.iter().map(output::document_error).collect(),
                    ),
                ]),
            );
        }
        // And the pipeline engine, where there is one: each at its line.
        report_problems(&document_problems(&errors));
        Failure::Reported
    };
    let files = in_modules(files, state_dir)?;
    let mut bundle = meridian_ir::load(&files).map_err(problems)?;
    if !allow_teardown {
        let before = bundle.documents.len();
        bundle.documents.retain(|doc| {
            !doc.as_resource_set().is_some_and(|set| {
                set.metadata
                    .labels
                    .contains_key(meridian_ir::TEARDOWN_LABEL)
            })
        });
        let skipped = before - bundle.documents.len();
        if skipped > 0 {
            eprintln!(
                "warning: skipped {}, named on the command line: a teardown runs only through \
                 `meridian destroy` on its source document",
                count(skipped, "teardown document")
            );
        }
    }
    bundle.validate().map_err(problems)?;
    // Once per run, however many documents: see the versioning policy.
    if let Some(warning) = bundle.deprecation_warning() {
        eprintln!("warning: {warning}");
    }
    Ok(bundle)
}

/// Every path that names a configuration management source document gets a
/// teardown document stored beside it, and that document is attached to the
/// bundle for `destroy` to run (decision 0062).
///
/// The teardown document is written once, when the document is first read. A
/// file that is already there — one the user wrote or adjusted by hand — is
/// never overwritten, and it is what is loaded; a delete leaves Meridian to
/// write a fresh inverse next time.
pub(crate) fn attach_teardowns(bundle: &mut Bundle, files: &[PathBuf]) -> Result<(), Failure> {
    for file in files {
        if is_teardown_file(file) {
            continue;
        }
        let documents = match meridian_ir::parse_file(file) {
            Ok(documents) => documents,
            // A document that does not read was already reported by `load`.
            Err(_) => continue,
        };
        let inverses: Vec<String> = documents
            .iter()
            .filter_map(meridian_ir::Document::as_resource_set)
            .filter_map(|set| meridian_ir::teardown_document(set).map(|(text, _kept)| text))
            .collect();
        if inverses.is_empty() {
            continue;
        }
        let path = teardown_path(file);
        if !path.exists() {
            // A write that fails does not fail the run: `plan` on a read-only
            // checkout changes nothing, and a destroy still has the inverse
            // Meridian computes from the source. The line goes to standard
            // error under `--output json`, so the one JSON object on standard
            // output still parses.
            match std::fs::write(&path, inverses.concat()) {
                Ok(()) if json_output() => eprintln!("meridian: wrote {}", path.display()),
                Ok(()) => outln!("wrote {}", path.display()),
                Err(e) => eprintln!(
                    "warning: cannot write {}: {e}; the teardown is not stored, so destroy will \
                     compute the inverse",
                    path.display()
                ),
            }
        }
        // A file that is not there — the write above failed, or the user
        // deleted it — leaves `destroy` to compute the inverse from the
        // source.
        if !path.exists() {
            continue;
        }
        let stored = meridian_ir::parse_file(&path)
            .map_err(|e| Failure::Message(format!("reading {}: {e}", path.display())))?;
        for set in stored
            .into_iter()
            .filter_map(|d| d.as_resource_set().cloned())
        {
            if let Some(source) = set.metadata.labels.get(meridian_ir::TEARDOWN_LABEL) {
                bundle.set_teardown(source.clone(), set);
            }
        }
    }
    Ok(())
}

/// Whether `path` is a teardown document, by the name Meridian gives one.
fn is_teardown_file(path: &Path) -> bool {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.ends_with(".teardown"))
}

/// The file a source document's teardown is stored in, beside it:
/// `site.yaml` holds its teardown in `site.teardown.yaml`.
fn teardown_path(source: &Path) -> PathBuf {
    let stem = source
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("document");
    let name = match source.extension().and_then(|ext| ext.to_str()) {
        Some(ext) => format!("{stem}.teardown.{ext}"),
        None => format!("{stem}.teardown"),
    };
    match source.parent() {
        Some(dir) => dir.join(name),
        None => PathBuf::from(name),
    }
}

/// Prints every version stream of this build.
pub(crate) fn version() {
    if json_output() {
        use meridian_ir::Status;
        use meridian_sdk::version::{describe_protocols, supported_protocols};
        let languages: Vec<serde_json::Value> = meridian_ir::VersionTable::builtin()
            .versions()
            .iter()
            .map(|v| {
                let (status, release) = match &v.status {
                    Status::Supported => ("supported", None),
                    Status::Deprecated { since } => ("deprecated", Some(since.to_string())),
                    Status::Removed { in_release } => ("removed", Some(in_release.to_string())),
                };
                serde_json::json!({
                    "name": v.name(),
                    "status": status,
                    "release": release,
                })
            })
            .collect();
        emit(
            true,
            body([
                ("meridian", env!("CARGO_PKG_VERSION").into()),
                ("languages", languages.into()),
                ("pluginSdk", meridian_sdk::VERSION.into()),
                (
                    "pluginProtocol",
                    describe_protocols(&supported_protocols()).into(),
                ),
                ("lockfileFormat", meridian_module::LOCK_VERSION.into()),
            ]),
        );
    } else {
        out!("{}", versions());
    }
}

/// Every version stream of this build, one per line.
pub(crate) fn versions() -> String {
    use meridian_ir::Status;
    use meridian_sdk::version::{describe_protocols, supported_protocols};
    let mut out = format!("meridian {}\n", env!("CARGO_PKG_VERSION"));
    for v in meridian_ir::VersionTable::builtin().versions() {
        let status = match v.status {
            Status::Supported => "supported".to_owned(),
            Status::Deprecated { since } => format!("deprecated since meridian {since}"),
            Status::Removed { in_release } => format!("removed in meridian {in_release}"),
        };
        out.push_str(&format!("  language         {}  {status}\n", v.name()));
    }
    out.push_str(&format!("  plugin sdk       {}\n", meridian_sdk::VERSION));
    out.push_str(&format!(
        "  plugin protocol  {}\n",
        describe_protocols(&supported_protocols())
    ));
    out.push_str(&format!(
        "  lockfile format  {}\n",
        meridian_module::LOCK_VERSION
    ));
    out
}

/// Rewrites each file into the language version asked for. A file is either
/// rewritten whole or left exactly as it was.
pub(crate) fn migrate(files: &[PathBuf], to: Option<&str>, check: bool) -> Result<(), Failure> {
    use meridian_ir::{MigrateError, Migrated, VersionTable};
    let table = VersionTable::builtin();
    let target = match to {
        Some(text) => table
            .check(text)
            .map_err(|e| Failure::Message(format!("--to: {e}")))?,
        None => table
            .current()
            .ok_or_else(|| Failure::Message("this build supports no language version".into()))?,
    };
    let mut failed = false;
    let mut would_change = 0usize;
    // One row per file, for the JSON result: the status word and, when
    // there is one, the message or the decisions.
    let mut rows = Vec::new();
    let mut row = |file: &Path, status: &str, message: Option<String>, decisions: &[String]| {
        rows.push(serde_json::json!({
            "file": file.display().to_string(),
            "status": status,
            "message": message,
            "decisions": decisions,
        }));
    };
    for file in files {
        let name = file.display();
        let text = match std::fs::read_to_string(file) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("error: {name}: cannot read file: {e}");
                row(
                    file,
                    "unreadable",
                    Some(format!("cannot read file: {e}")),
                    &[],
                );
                failed = true;
                continue;
            }
        };
        match meridian_ir::migrate(&table, meridian_ir::STEPS, &text, target.number) {
            Ok(Migrated::Unchanged) => {
                row(file, "current", None, &[]);
                if !json_output() {
                    outln!("{name}: already at {}", target.name());
                }
            }
            Ok(Migrated::Rewritten(_)) if check => {
                would_change += 1;
                row(file, "would-migrate", None, &[]);
                if !json_output() {
                    outln!("{name}: would be migrated to {}", target.name());
                }
            }
            Ok(Migrated::Rewritten(new)) => match replace_file(file, &new) {
                Ok(()) => {
                    row(file, "migrated", None, &[]);
                    if !json_output() {
                        outln!("{name}: migrated to {}", target.name());
                    }
                }
                Err(e) => {
                    eprintln!("error: {name}: cannot write file: {e}");
                    row(
                        file,
                        "unwritable",
                        Some(format!("cannot write file: {e}")),
                        &[],
                    );
                    failed = true;
                }
            },
            Err(MigrateError::Refused(why)) => {
                eprintln!("error: {name}: {why}");
                row(file, "refused", Some(why.to_string()), &[]);
                failed = true;
            }
            Err(MigrateError::NeedsDecisions(decisions)) => {
                eprintln!(
                    "error: {name}: not migrated, because it needs {} only you can make:",
                    count(decisions.len(), "decision")
                );
                for decision in &decisions {
                    eprintln!("  {decision}");
                }
                let decisions: Vec<String> = decisions.iter().map(ToString::to_string).collect();
                row(file, "needs-decisions", None, &decisions);
                failed = true;
            }
        }
    }
    if json_output() {
        emit(
            !failed && would_change == 0,
            body([
                ("to", target.name().into()),
                ("check", check.into()),
                ("files", rows.into()),
            ]),
        );
    }
    if failed {
        return Err(Failure::Reported);
    }
    if would_change > 0 {
        let message = format!(
            "{} would change; run without --check to migrate",
            count(would_change, "file")
        );
        if json_output() {
            eprintln!("error: {message}");
            return Err(Failure::Reported);
        }
        return Err(Failure::Message(message));
    }
    Ok(())
}

/// Replaces a file's content by writing beside it and renaming, so a crash
/// leaves the old file or the new one and never half of either.
pub(crate) fn replace_file(path: &Path, content: &str) -> std::io::Result<()> {
    let mut staged = path.as_os_str().to_owned();
    staged.push(".meridian-tmp");
    let staged = PathBuf::from(staged);
    std::fs::write(&staged, content)?;
    std::fs::rename(&staged, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}

/// Reads the `--data` files into one map. Each file is a mapping; a key in a
/// later file replaces the same key from an earlier one, whole.
pub(crate) fn read_data(files: &[PathBuf], state_dir: &Path) -> Result<Data, Failure> {
    let mut data = Data::new();
    for file in &in_modules(files, state_dir)? {
        let name = file.to_string_lossy();
        let raw = std::fs::read(file)
            .map_err(|e| Failure::Message(format!("reading the data file {name}: {e}")))?;
        match meridian_ir::parse_value(&name, &raw) {
            Ok(meridian_ir::Value::Map(map)) => data.extend(map),
            Ok(meridian_ir::Value::Null) => {}
            Ok(other) => {
                return Err(Failure::Message(format!(
                    "the data file {name} must hold a mapping of names to values, and it \
                     holds {}",
                    other.describe()
                )))
            }
            Err(e) => return Err(Failure::Message(e.to_string())),
        }
    }
    Ok(data)
}

/// Applies the `--set key=value` options to the data, in the order given.
/// A dotted key sets a value inside a mapping, creating the mappings on the
/// way; the other keys of those mappings are kept.
pub(crate) fn apply_sets(data: &mut Data, sets: &[String]) -> Result<(), Failure> {
    use meridian_ir::Value;
    for set in sets {
        let refuse = |why: &str| Failure::Message(format!("--set {set}: {why}"));
        let Some((key, raw)) = set.split_once('=') else {
            return Err(refuse("expected KEY=VALUE, as in --set env=prod"));
        };
        let path: Vec<&str> = key.split('.').collect();
        if path.iter().any(|part| part.trim().is_empty()) {
            return Err(refuse(
                "the key is empty, or has an empty part between dots",
            ));
        }
        // The value is one YAML scalar, list or mapping. Text that YAML
        // cannot read as a value is taken as the text it is.
        let value = match meridian_ir::parse_value("--set", raw.as_bytes()) {
            Ok(value) => value,
            Err(_) => Value::String(raw.to_owned()),
        };
        let mut holder = &mut *data;
        for (i, part) in path[..path.len() - 1].iter().enumerate() {
            let entry = holder
                .entry((*part).to_owned())
                .or_insert_with(|| Value::Map(Data::new()));
            holder = match entry {
                Value::Map(inner) => inner,
                other => {
                    return Err(refuse(&format!(
                        "{} is already set to {}, so it cannot hold the key {:?}",
                        path[..=i].join("."),
                        other.describe(),
                        path[i + 1]
                    )))
                }
            };
        }
        holder.insert(path[path.len() - 1].to_owned(), value);
    }
    Ok(())
}

/// Where Meridian's record is kept, as the command line chose it.
pub(crate) fn backend(state: &State) -> Result<Arc<dyn Backend>, Failure> {
    let mut settings = BTreeMap::new();
    for setting in &state.backend_config {
        let Some((key, value)) = setting.split_once('=').filter(|(key, _)| !key.is_empty()) else {
            return Err(Failure::Message(format!(
                "--backend-config takes key=value, and was given {setting:?}"
            )));
        };
        settings.insert(key.to_owned(), value.to_owned());
    }
    if state.backend == "local" {
        if let Some(key) = settings.keys().next() {
            return Err(Failure::Message(format!(
                "the local backend takes no settings, and was given {key:?}; it keeps the \
                 record in --state-dir"
            )));
        }
        return Ok(Arc::new(LocalBackend::new(&state.state_dir)));
    }
    ExecBackend::find(&state.backend, &plugin_dirs(&state.plugins), settings)
        .map(|found| Arc::new(found) as Arc<dyn Backend>)
        .map_err(Failure::Message)
}

#[cfg(test)]
mod teardown_tests {
    use super::*;

    const SOURCE: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: nginx_pkg
      type: package
      params:
        name: nginx
";

    /// A teardown document a user wrote and adjusted by hand.
    const OURS: &str = "apiVersion: meridian/v1
kind: ResourceSet
metadata:
  name: web_teardown
  labels:
    meridian.io/teardown: web
spec:
  target: ansible
  targetHost:
    from: inline
    host: web01.example.com
  resources:
    - id: keep_this
      type: package
      params:
        name: keep
";

    fn scratch(test: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("meridian-teardown-{test}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_teardown_document_is_stored_beside_the_source() {
        let dir = scratch("stored");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        let mut bundle = meridian_ir::load([&source]).unwrap();
        assert!(attach_teardowns(&mut bundle, std::slice::from_ref(&source)).is_ok());
        let teardown = dir.join("web.teardown.yaml");
        let text = std::fs::read_to_string(&teardown).expect("the teardown is written");
        assert!(text.contains("state: absent"), "{text}");
        assert!(bundle.teardown("web").is_some());
        // The next run leaves the file it wrote alone.
        let before = std::fs::metadata(&teardown).unwrap().len();
        assert!(attach_teardowns(&mut bundle, std::slice::from_ref(&source)).is_ok());
        assert_eq!(std::fs::metadata(&teardown).unwrap().len(), before);
    }

    #[test]
    fn a_user_written_teardown_document_takes_precedence() {
        let dir = scratch("override");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        std::fs::write(&teardown, OURS).unwrap();
        let mut bundle = meridian_ir::load([&source]).unwrap();
        assert!(attach_teardowns(&mut bundle, std::slice::from_ref(&source)).is_ok());
        // The user's file is what runs, and it is not overwritten.
        assert_eq!(std::fs::read_to_string(&teardown).unwrap(), OURS);
        let stored = bundle.teardown("web").expect("the user's document");
        assert_eq!(stored.spec.resources.len(), 1);
        assert_eq!(stored.spec.resources[0].id, "keep_this");
    }

    #[test]
    fn a_teardown_document_named_on_the_command_line_is_not_run() {
        let dir = scratch("labelled");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        std::fs::write(&teardown, OURS).unwrap();
        // `meridian apply *.yaml` names both files; the labelled one is not a
        // document to run, so it is skipped.
        let bundle = match load(&[source.clone(), teardown.clone()], &dir, false) {
            Ok(bundle) => bundle,
            Err(_) => panic!("the documents load"),
        };
        assert!(bundle.resource_set("web").is_some());
        assert!(bundle.resource_set("web_teardown").is_none());
        // `destroy` is the one mode that reads it.
        let bundle = match load(&[source, teardown], &dir, true) {
            Ok(bundle) => bundle,
            Err(_) => panic!("the documents load"),
        };
        assert!(bundle.resource_set("web_teardown").is_some());
    }
}
