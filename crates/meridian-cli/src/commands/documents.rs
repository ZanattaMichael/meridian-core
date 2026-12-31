//! Reading documents: `validate`, `migrate`, `version`, and the data and
//! backend the other commands share.

use crate::*;

/// The files a command's paths name (decision 0085). A file is taken as
/// given. A directory gives the Meridian documents directly in it, in file
/// name order: `*.yaml`, `*.yml` and `*.json` files (any case, links
/// followed) whose text carries a `meridian/` apiVersion, other than a module
/// manifest, a test or a lab. A file with no `apiVersion` key, such as a data
/// file, is not taken; one with an apiVersion that is not Meridian's, or that
/// is not text, is an error, so a misspelt stage never drops out of a run
/// unseen. A teardown stored beside its source is reached through the source,
/// so it is not taken. Directories inside it are not searched: a directory is
/// one workflow.
pub(crate) fn document_files(paths: &[PathBuf]) -> Result<Vec<PathBuf>, Failure> {
    let mut files = Vec::new();
    for path in paths {
        if !path.is_dir() {
            files.push(path.clone());
            continue;
        }
        let shown = path.display();
        let reading = |e: std::io::Error| Failure::Message(format!("reading {shown}: {e}"));
        let mut found: Vec<PathBuf> = Vec::new();
        let mut refused: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(path).map_err(reading)? {
            let file = entry.map_err(reading)?.path();
            let named_as_document = file.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                ["yaml", "yml", "json"]
                    .iter()
                    .any(|x| e.eq_ignore_ascii_case(x))
            });
            // `is_file` follows a link, so a stage shared between workflows
            // by a symbolic link is taken.
            if !file.is_file() || !named_as_document || is_teardown_file(&file) {
                continue;
            }
            match std::fs::read_to_string(&file) {
                Ok(text) if meridian_tooling::check::is_meridian(&text) => found.push(file),
                Ok(text) => match api_version_of(&text) {
                    // A data file.
                    None => {}
                    // Written right but not taken: a module manifest, a
                    // test or a lab.
                    Some((key, version))
                        if key == "apiVersion" && version.starts_with("meridian/") => {}
                    Some((key, version)) => refused.push(format!(
                        "{}: `{key}: {version}` is not a Meridian document's \
                         `apiVersion: meridian/v1`; correct it, or move the file out of {shown}",
                        file.display()
                    )),
                },
                Err(e) => refused.push(format!("{}: {e}", file.display())),
            }
        }
        if !refused.is_empty() {
            refused.sort();
            return Err(Failure::Message(format!(
                "{shown} holds {} that cannot be read as a Meridian document:\n  {}",
                count(refused.len(), "file"),
                refused.join("\n  ")
            )));
        }
        if found.is_empty() {
            return Err(Failure::Message(format!(
                "{shown} is a directory holding no Meridian document; name the files, or a \
                 directory with *.yaml, *.yml or *.json documents in it"
            )));
        }
        found.sort();
        files.extend(found);
    }
    Ok(files)
}

/// The first `apiVersion` key in the text, matched in any case and at any
/// indent, as it is written, with its value; `None` when no line names one.
fn api_version_of(text: &str) -> Option<(String, String)> {
    text.lines().find_map(|line| {
        let line = line.trim_start_matches(['{', ' ', '\t', '"', '\'', '-']);
        let key = line.get(..10)?;
        key.eq_ignore_ascii_case("apiversion").then(|| {
            let value = line[10..]
                .trim_start_matches(['"', '\'', ' ', ':', '\t'])
                .trim_end_matches([',', ' ', '"', '\'']);
            (key.to_owned(), value.to_owned())
        })
    })
}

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
    // A `Data` document is read on its own (decision 0096); one that does
    // not read stops every command, as a document that does not read does.
    find_data_document(files, state_dir)?;
    let files = in_modules(&document_files(files)?, state_dir)?;
    // A module's composites and functions, named `<module>::<name>`; the
    // modules are opened only when a document names one.
    let roots = || -> Result<Vec<(String, PathBuf)>, String> {
        let modules =
            meridian_module::Modules::load(&project(state_dir)).map_err(|e| e.to_string())?;
        warn_about_modules(modules.warnings());
        let mut roots: Vec<(String, PathBuf)> = modules
            .roots()
            .map(|(name, root)| (name.to_owned(), root.to_path_buf()))
            .collect();
        // A module's own documents and tests use what it ships.
        let here = Path::new(".");
        if here.join("composites").is_dir() || here.join("functions").is_dir() {
            if let Ok(manifest) = meridian_module::Manifest::load(here) {
                roots.push((manifest.name, here.to_path_buf()));
            }
        }
        Ok(roots)
    };
    let mut bundle = meridian_ir::load_with(&files, &roots).map_err(problems)?;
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
    for note in &bundle.notes {
        eprintln!("note: {note}");
    }
    // Once per run, however many documents: see the versioning policy.
    if let Some(warning) = bundle.deprecation_warning() {
        eprintln!("warning: {warning}");
    }
    Ok(bundle)
}

/// `meridian validate`: what the documents are, and with `--portable` every
/// resource that would compile for some targets only.
///
/// A `runtimeWhen` is text in the tool's own language: four targets read one
/// and fourteen refuse the document, so a document that carries one can be
/// applied to some tools and not others. `meridian lint` warns about it;
/// `--portable` is how a project that moves between tools asks `validate` to
/// refuse it outright. A native type on a target that takes the shared types
/// is refused the same way (the `native-type` rule).
pub(crate) fn validate(bundle: &Bundle, portable: bool) -> Result<(), Failure> {
    let refusals = if portable {
        portable_refusals(bundle)
    } else {
        Vec::new()
    };
    if !refusals.is_empty() {
        let problems: Vec<Problem> = refusals.iter().map(|(p, _)| p.clone()).collect();
        for problem in &problems {
            eprintln!(
                "error: {}:{}:{}: {}",
                problem.file, problem.line, problem.column, problem.message
            );
        }
        if json_output() {
            emit(
                false,
                body([
                    ("documents", 0.into()),
                    (
                        "diagnostics",
                        refusals
                            .iter()
                            .map(|(p, path)| diagnostic(p, path))
                            .collect(),
                    ),
                ]),
            );
        }
        report_problems(&problems);
        return Err(Failure::Reported);
    }
    if json_output() {
        emit(
            true,
            body([
                ("documents", bundle.documents.len().into()),
                ("diagnostics", serde_json::json!([])),
            ]),
        );
    } else {
        outln!("{} valid", count(bundle.documents.len(), "document"));
    }
    Ok(())
}

/// One diagnostic of the `validate` JSON object: the shape
/// `schemas/output/validate.schema.json` declares.
fn diagnostic(problem: &Problem, path: &str) -> serde_json::Value {
    serde_json::json!({
        "file": problem.file,
        "line": problem.line,
        "column": problem.column,
        "path": path,
        "message": problem.message,
    })
}

/// Whether the target `name` takes every shared configuration management
/// type, which is when a native type ties a document to it.
fn takes_shared_types(name: &str) -> bool {
    meridian_tooling::lint::SHARED_TYPE_TARGETS.contains(&name)
}

/// Every resource of `bundle` that compiles for some targets only, as a
/// problem at its own line and the field's path, in document order: one with
/// a `runtimeWhen`, and one of a tool's own type on a target that takes the
/// shared types.
fn portable_refusals(bundle: &Bundle) -> Vec<(Problem, String)> {
    let mut refusals = Vec::new();
    for document in &bundle.documents {
        let shares = takes_shared_types(document.target());
        for (i, resource) in document.resources().iter().enumerate() {
            if shares
                && meridian_sdk::TypeName::read(&resource.r#type).is_native()
                && !resource.r#type.contains("${")
            {
                refusals.push((
                    Problem {
                        level: Level::Error,
                        title: command_name().to_owned(),
                        message: format!(
                            "resource {:?} [{}]: {}",
                            resource.id,
                            meridian_tooling::lint::NATIVE_TYPE,
                            meridian_tooling::lint::native_type_message(
                                &resource.r#type,
                                document.target()
                            )
                        ),
                        file: resource.pos.file.clone(),
                        line: resource.pos.line,
                        column: resource.pos.column,
                    },
                    format!("spec.resources[{i}].type"),
                ));
            }
            let condition = resource.runtime_when.trim();
            if condition.is_empty() {
                continue;
            }
            refusals.push((
                Problem {
                    level: Level::Error,
                    title: command_name().to_owned(),
                    message: format!(
                        "resource {:?} [{}]: {}",
                        resource.id,
                        meridian_tooling::lint::NON_PORTABLE_RUNTIME_CONDITION,
                        meridian_tooling::lint::non_portable_runtime_condition_message(condition)
                    ),
                    file: resource.pos.file.clone(),
                    line: resource.pos.line,
                    column: resource.pos.column,
                },
                format!("spec.resources[{i}].runtimeWhen"),
            ));
        }
    }
    refusals
}

/// What a run does with the teardown documents stored beside its sources
/// (decision 0062).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TeardownUse {
    /// `apply`: write the teardown beside its source, or rewrite one the
    /// source has moved past and nobody edited. Nothing is attached.
    Write,
    /// `plan --destroy`: attach what a destroy would run. Nothing is written,
    /// and an edited, stale teardown is a warning.
    Preview,
    /// `destroy`: attach what runs. An edited, stale teardown is refused
    /// unless `--yes` was given.
    Destroy { confirmed: bool },
}

/// The first line of a teardown Meridian writes: `source=<hash>` of the source
/// file it was computed from, `data=<hash>` of the data the apply decided its
/// conditions with (decision 0074), and `body=<hash>` of what was written
/// below the line. A later run tells a changed source by the first, an apply
/// given other data by the second, and an edited file by the third, so a
/// Meridian upgrade that changes the inverse's text is not taken for a change
/// of the source.
const TEARDOWN_HASH: &str = "# meridian.io/teardown-hash: ";

/// The hash of text as it reads, whatever its line endings: a teardown
/// committed to a repository that checks out CRLF still matches.
fn text_hash(text: &str) -> String {
    file_hash(text.replace("\r\n", "\n").as_bytes())
}

/// The hash of the data a run decides its conditions with: every `--data` and
/// `--set` value, without Meridian's own key, whose run id differs on every
/// run. A secret is never in it: a [`meridian_ir::Value`] holds only which
/// secret it is, and writes as `(sensitive)`.
fn data_hash(data: &meridian_ir::Data) -> String {
    let mut data = data.clone();
    data.remove(meridian_ir::RESERVED_DATA_KEY);
    text_hash(&meridian_ir::canonical_map(&data))
}

/// The hashes a stored teardown is checked against: the source file's, and
/// the data's (see [`TEARDOWN_HASH`]).
#[derive(Clone, Copy, Debug)]
struct Key<'a> {
    source: &'a str,
    data: &'a str,
}

/// A teardown as Meridian writes it: the hash line, then the inverse.
fn generated(key: Key<'_>, inverse: &str) -> String {
    format!(
        "{TEARDOWN_HASH}source={} data={} body={}\n{inverse}",
        key.source,
        key.data,
        text_hash(inverse)
    )
}

/// Where a stored teardown stands against its source as it is now.
#[derive(Debug, PartialEq, Eq)]
enum Standing {
    /// The source has not changed since the teardown was written, edited or
    /// not: the stored file is what runs.
    Current,
    /// The source changed and the file is Meridian's unedited output: it is
    /// written again from the source.
    Regenerate,
    /// `apply` only: the source has not changed, the data has, and the file
    /// was edited. It is kept, and a destroy runs it.
    EditedForOtherData,
    /// The source changed (or a hand-written file cannot say) and the file was
    /// edited: each line names a resource the file and the source's inverse
    /// disagree on.
    Edited(Vec<String>),
}

/// Compares a stored teardown with its source: `key` holds the source file's
/// hash now and that of the run's data, and `fresh` is the inverse Meridian
/// computes from them. The data is compared only when `by_data`: an `apply`
/// rewrites a teardown stored for other data, while a `destroy` runs the one
/// the last apply stored, whatever data the destroy was given (decision 0074).
fn standing(stored: &str, key: Key<'_>, by_data: bool, fresh: &str) -> Standing {
    let stored_lf = stored.replace("\r\n", "\n");
    let (recorded, body) = match stored_lf.split_once('\n') {
        Some((first, rest)) if first.starts_with(TEARDOWN_HASH) => {
            let mut source = None;
            let mut data = None;
            let mut written = None;
            for field in first[TEARDOWN_HASH.len()..].split_whitespace() {
                if let Some(hash) = field.strip_prefix("source=") {
                    source = Some(hash);
                } else if let Some(hash) = field.strip_prefix("data=") {
                    data = Some(hash);
                } else if let Some(hash) = field.strip_prefix("body=") {
                    written = Some(hash);
                }
            }
            (source.zip(written).map(|(s, w)| (s, data, w)), rest)
        }
        _ => (None, stored_lf.as_str()),
    };
    let unedited = |written: &str| written == text_hash(body);
    match recorded {
        Some((source, data, written)) if source == key.source => {
            if !by_data || data == Some(key.data) {
                Standing::Current
            } else if unedited(written) {
                // Other data, or written before the data was recorded:
                // `apply` writes it again.
                Standing::Regenerate
            } else if data.is_none() {
                // Edited before the data was recorded: nothing says it was
                // stored for other data.
                Standing::Current
            } else {
                Standing::EditedForOtherData
            }
        }
        Some((_, _, written)) if unedited(written) => Standing::Regenerate,
        // No hash line (or not one this version reads), still exactly the
        // inverse: Meridian's own output.
        None if body == fresh.replace("\r\n", "\n") => Standing::Regenerate,
        _ => Standing::Edited(differences(body, fresh)),
    }
}

/// The resources a stored teardown and the fresh inverse disagree on, by
/// `document/resource`.
fn differences(stored: &str, fresh: &str) -> Vec<String> {
    let ids = |text: &str| -> std::collections::BTreeSet<String> {
        meridian_ir::parse("teardown", text.as_bytes())
            .unwrap_or_default()
            .iter()
            .filter_map(meridian_ir::Document::as_resource_set)
            .flat_map(|set| {
                set.spec
                    .resources
                    .iter()
                    .map(|r| format!("{}/{}", set.metadata.name, r.id))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let (stored, fresh) = (ids(stored), ids(fresh));
    let mut lines: Vec<String> = fresh
        .difference(&stored)
        .map(|id| format!("{id}: in the source's inverse, not in the teardown"))
        .collect();
    lines.extend(
        stored
            .difference(&fresh)
            .map(|id| format!("{id}: in the teardown, not in the source's inverse")),
    );
    if lines.is_empty() {
        lines.push("the same resources, with different settings".to_owned());
    }
    lines
}

/// Every configuration management source document's teardown, stored beside
/// it as `<stem>.teardown.<ext>` (decision 0062).
///
/// The teardown is the inverse of what a run given `data` compiles: a
/// resource whose `when` was false is not in it (decision 0074). `apply`
/// writes it, and rewrites one the source or the data has moved past when the
/// file is still Meridian's own output. A file that was edited is never
/// overwritten. `plan --destroy` and `destroy` attach the stored file to the
/// bundle; a source with none destroys through its target's own inverse
/// (decision 0061). A destroy refuses a teardown that was edited and whose
/// source changed since, naming what differs, unless `--yes` was given.
pub(crate) fn attach_teardowns(
    bundle: &mut Bundle,
    files: &[PathBuf],
    data: &meridian_ir::Data,
    use_: TeardownUse,
) -> Result<(), Failure> {
    let data_hash = data_hash(data);
    let mut refused = Vec::new();
    // Written only once nothing is refused, so a refused destroy leaves every
    // file as it was.
    let mut writes: Vec<(PathBuf, String, &str)> = Vec::new();
    for file in files {
        if is_teardown_file(file) {
            continue;
        }
        // Read as `load` read it: with the run's shared declarations.
        let documents = match meridian_ir::parse_file(file).map(|mut documents| {
            let _ = meridian_ir::definitions::apply(&bundle.definitions, &mut documents);
            let _ = meridian_ir::composites::attach(&bundle.composites, &mut documents);
            // An overlay is torn down as the run merged it (decision 0106);
            // a base it extends is not run on its own, so it has none.
            documents
                .into_iter()
                .flat_map(|d| {
                    // A document on endpoints is torn down as each of its
                    // instances, with the instance's own data (decision 0108).
                    let instances: Vec<meridian_ir::Document> = bundle
                        .documents
                        .iter()
                        .filter(|b| {
                            meridian_ir::inventory::instance_of(b)
                                .is_some_and(|i| i.document == d.name())
                        })
                        .cloned()
                        .collect();
                    if !instances.is_empty() {
                        return instances;
                    }
                    let run = bundle.documents.iter().find(|b| b.name() == d.name());
                    let one = if meridian_ir::extends::extends_of(&d).is_empty() {
                        run.map(|_| d)
                    } else {
                        run.cloned()
                    };
                    one.into_iter().collect()
                })
                .collect::<Vec<_>>()
        }) {
            Ok(documents) => documents,
            // A document that does not read was already reported by `load`.
            Err(_) => continue,
        };
        // A condition that cannot be decided from the data alone (one that
        // reads a secret, which is fetched only when the stage runs) leaves
        // the document's whole inverse, as before decision 0074.
        let fresh: String = documents
            .iter()
            .filter_map(meridian_ir::Document::as_resource_set)
            .filter_map(|set| {
                let doc = meridian_ir::Document::ResourceSet(set.clone());
                let data = &*meridian_ir::inventory::data_for(&doc, data);
                meridian_ir::applied_teardown_document(set, data)
                    .unwrap_or_else(|e| {
                        eprintln!(
                            "warning: {}: the teardown of {} names every resource the source \
                             declares, because a condition cannot be decided before secrets are \
                             fetched: {e}",
                            file.display(),
                            set.metadata.name
                        );
                        meridian_ir::teardown_document(set)
                    })
                    .map(|(text, _kept)| text)
            })
            .collect();
        if fresh.is_empty() {
            continue;
        }
        let source_hash = match std::fs::read_to_string(file) {
            Ok(text) => text_hash(&text),
            Err(e) => return Err(Failure::Message(format!("reading {}: {e}", file.display()))),
        };
        let key = Key {
            source: &source_hash,
            data: &data_hash,
        };
        let path = teardown_path(file);
        let shown = path.display().to_string();
        let stored = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(Failure::Message(format!("reading {shown}: {e}"))),
        };
        let attach = match (stored, use_) {
            (None, TeardownUse::Write) => {
                writes.push((path.clone(), generated(key, &fresh), "wrote"));
                None
            }
            // No stored teardown: the target's own inverse runs.
            (None, _) => None,
            (Some(text), use_) => match standing(&text, key, use_ == TeardownUse::Write, &fresh) {
                Standing::Current => Some(text),
                Standing::Regenerate => {
                    let text = generated(key, &fresh);
                    if use_ != TeardownUse::Preview {
                        writes.push((
                            path.clone(),
                            text.clone(),
                            "rewrote (the source or its data changed)",
                        ));
                    }
                    Some(text)
                }
                Standing::EditedForOtherData => {
                    eprintln!(
                        "warning: {shown} was edited and was stored for other data; it is not \
                         overwritten, and `meridian destroy` runs it as it is"
                    );
                    Some(text)
                }
                Standing::Edited(differs) => {
                    let list = differs.join("\n  ");
                    match use_ {
                        TeardownUse::Destroy { confirmed: false } => {
                            refused.push(format!("{shown}:\n  {list}"));
                            None
                        }
                        _ => {
                            eprintln!(
                                "warning: {shown} was edited and no longer matches its source; it \
                                 is not overwritten, and `meridian destroy` runs it only with \
                                 --yes:\n  {list}"
                            );
                            Some(text)
                        }
                    }
                }
            },
        };
        if use_ == TeardownUse::Write {
            continue;
        }
        let Some(text) = attach else { continue };
        attach_stored(bundle, &shown, &text)?;
    }
    if !refused.is_empty() {
        return Err(Failure::Message(format!(
            "nothing was destroyed: {} was edited and its source changed since, so it \
             may remove what the source no longer declares or leave what it now does:\n{}\n\
             Update the teardown, delete it to destroy through the target's own inverse, or run \
             `meridian destroy --yes` to run it as it is",
            count(refused.len(), "teardown"),
            refused.join("\n")
        )));
    }
    for (path, text, did) in writes {
        write_teardown(&path, &text, did);
    }
    Ok(())
}

/// Attaches each teardown document in `text`, read from `shown`, to the
/// source document its label names.
fn attach_stored(bundle: &mut Bundle, shown: &str, text: &str) -> Result<(), Failure> {
    let stored = meridian_ir::parse(shown, text.as_bytes())
        .map_err(|e| Failure::Message(format!("reading {shown}: {e}")))?;
    for set in stored
        .into_iter()
        .filter_map(|d| d.as_resource_set().cloned())
    {
        if let Some(source) = set.metadata.labels.get(meridian_ir::TEARDOWN_LABEL) {
            bundle.set_teardown(source.clone(), set);
        }
    }
    Ok(())
}

/// Writes a teardown as Meridian's own output. A write that fails is a
/// warning, not a failure: a destroy then runs the target's own inverse. The
/// line goes to standard error under `--output json`, so the one JSON object
/// on standard output still parses.
fn write_teardown(path: &Path, text: &str, did: &str) {
    match std::fs::write(path, text) {
        Ok(()) if json_output() => eprintln!("meridian: {did} {}", path.display()),
        Ok(()) => outln!("{did} {}", path.display()),
        Err(e) => eprintln!(
            "warning: cannot write {}: {e}; no teardown is stored, so a destroy runs the \
             target's own inverse",
            path.display()
        ),
    }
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
    let files = &document_files(files)?;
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
    let found = ExecBackend::find(&state.backend, &plugin_dirs(&state.plugins), settings)
        .map_err(Failure::Message)?;
    check_helper(&state.plugins, "the state backend", found.program())?;
    Ok(Arc::new(found) as Arc<dyn Backend>)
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

    /// The source with one more resource: what a later edit of it looks like.
    fn grown() -> String {
        format!(
            "{SOURCE}    - id: curl_pkg\n      type: package\n      params:\n        name: curl\n"
        )
    }

    fn attach(source: &Path, use_: TeardownUse) -> Result<Bundle, String> {
        attach_with(source, &meridian_ir::Data::new(), use_)
    }

    fn attach_with(
        source: &Path,
        data: &meridian_ir::Data,
        use_: TeardownUse,
    ) -> Result<Bundle, String> {
        let mut bundle = meridian_ir::load([source]).unwrap();
        match attach_teardowns(&mut bundle, &[source.to_path_buf()], data, use_) {
            Ok(()) => Ok(bundle),
            Err(Failure::Message(m)) => Err(m),
            Err(_) => Err("another failure".to_owned()),
        }
    }

    const DESTROY: TeardownUse = TeardownUse::Destroy { confirmed: false };
    const DESTROY_YES: TeardownUse = TeardownUse::Destroy { confirmed: true };

    #[test]
    fn apply_stores_the_teardown_and_plan_writes_nothing() {
        let dir = scratch("stored");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        let teardown = dir.join("web.teardown.yaml");

        // `plan --destroy` with nothing stored writes nothing and attaches
        // nothing: the target's own inverse is what would run.
        let bundle = attach(&source, TeardownUse::Preview).unwrap();
        assert!(!teardown.exists());
        assert!(bundle.teardown("web").is_none());

        let bundle = attach(&source, TeardownUse::Write).unwrap();
        let text = std::fs::read_to_string(&teardown).expect("apply writes the teardown");
        assert!(text.starts_with(TEARDOWN_HASH), "{text}");
        assert!(text.contains("state: absent"), "{text}");
        assert!(bundle.teardown("web").is_none(), "apply runs no teardown");

        // A destroy runs the stored file.
        let bundle = attach(&source, DESTROY).unwrap();
        assert!(bundle.teardown("web").is_some());
    }

    #[test]
    fn a_destroy_with_no_stored_teardown_attaches_none() {
        let dir = scratch("none");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        let bundle = attach(&source, DESTROY).unwrap();
        assert!(bundle.teardown("web").is_none());
        assert!(!dir.join("web.teardown.yaml").exists());
    }

    #[test]
    fn an_unedited_teardown_is_rewritten_when_the_source_changes() {
        let dir = scratch("regenerate");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        attach(&source, TeardownUse::Write).unwrap();
        std::fs::write(&source, grown()).unwrap();
        let teardown = dir.join("web.teardown.yaml");

        // A preview uses the fresh inverse but leaves the file alone.
        let bundle = attach(&source, TeardownUse::Preview).unwrap();
        assert_eq!(bundle.teardown("web").unwrap().spec.resources.len(), 2);
        assert!(!std::fs::read_to_string(&teardown).unwrap().contains("curl"));

        let bundle = attach(&source, DESTROY).unwrap();
        assert_eq!(bundle.teardown("web").unwrap().spec.resources.len(), 2);
        assert!(std::fs::read_to_string(&teardown).unwrap().contains("curl"));
    }

    #[test]
    fn an_edited_teardown_runs_while_its_source_is_unchanged() {
        let dir = scratch("edited-current");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        attach(&source, TeardownUse::Write).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        let edited = std::fs::read_to_string(&teardown)
            .unwrap()
            .replace("name: nginx", "name: nginx-full");
        std::fs::write(&teardown, &edited).unwrap();

        let bundle = attach(&source, DESTROY).unwrap();
        let stored = bundle.teardown("web").unwrap();
        assert!(format!("{:?}", stored.spec.resources[0]).contains("nginx-full"));
        // Apply never overwrites it.
        attach(&source, TeardownUse::Write).unwrap();
        assert_eq!(std::fs::read_to_string(&teardown).unwrap(), edited);
    }

    #[test]
    fn an_edited_teardown_whose_source_changed_is_refused_unless_confirmed() {
        let dir = scratch("edited-stale");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        attach(&source, TeardownUse::Write).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        let edited = std::fs::read_to_string(&teardown)
            .unwrap()
            .replace("name: nginx", "name: nginx-full");
        std::fs::write(&teardown, &edited).unwrap();
        std::fs::write(&source, grown()).unwrap();

        let refused = attach(&source, DESTROY).unwrap_err();
        assert!(refused.starts_with("nothing was destroyed"), "{refused}");
        assert!(
            refused.contains("web_teardown/curl_pkg: in the source's inverse, not in the teardown"),
            "{refused}"
        );
        assert!(refused.contains("--yes"), "{refused}");

        // A preview warns; apply leaves the file; `--yes` runs it as it is.
        assert!(attach(&source, TeardownUse::Preview).is_ok());
        attach(&source, TeardownUse::Write).unwrap();
        assert_eq!(std::fs::read_to_string(&teardown).unwrap(), edited);
        let bundle = attach(&source, DESTROY_YES).unwrap();
        assert_eq!(bundle.teardown("web").unwrap().spec.resources.len(), 1);
    }

    #[test]
    fn an_edited_teardown_whose_inverse_changed_but_not_its_source_still_runs() {
        let dir = scratch("upgrade");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        // An edited file written by an older Meridian, whose inverse text
        // differed from today's: only the source hash decides staleness.
        let key = Key {
            source: &text_hash(SOURCE),
            data: &data_hash(&meridian_ir::Data::new()),
        };
        let older = generated(key, "# an older header\n");
        std::fs::write(&teardown, older.replace("older header", "edited header")).unwrap();
        assert_eq!(
            standing(
                &std::fs::read_to_string(&teardown).unwrap(),
                key,
                true,
                "# today's header\n"
            ),
            Standing::Current
        );
    }

    /// [`SOURCE`] with a second package, kept only when `data.debug` is true.
    fn guarded() -> String {
        format!(
            "{SOURCE}    - id: strace_pkg\n      type: package\n      when: data.debug == true\n      \
             params:\n        name: strace\n"
        )
    }

    fn debug(on: bool) -> meridian_ir::Data {
        meridian_ir::Data::from([("debug".to_owned(), meridian_ir::Value::Bool(on))])
    }

    #[test]
    fn the_stored_teardown_is_the_inverse_of_what_the_apply_compiled() {
        let dir = scratch("when");
        let source = dir.join("web.yaml");
        std::fs::write(&source, guarded()).unwrap();
        let teardown = dir.join("web.teardown.yaml");

        // `when` false at apply: the guarded package was never made.
        attach_with(&source, &debug(false), TeardownUse::Write).unwrap();
        let text = std::fs::read_to_string(&teardown).unwrap();
        assert!(text.contains("id: nginx_pkg"), "{text}");
        assert!(!text.contains("strace_pkg"), "{text}");
        // A destroy runs that file, whatever data it is given.
        let bundle = attach_with(&source, &debug(true), DESTROY).unwrap();
        let ids: Vec<_> = bundle
            .teardown("web")
            .unwrap()
            .spec
            .resources
            .iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(ids, ["nginx_pkg"]);
        let bundle = attach(&source, DESTROY).unwrap();
        assert_eq!(bundle.teardown("web").unwrap().spec.resources.len(), 1);

        // An apply with data that makes the `when` true rewrites it.
        attach_with(&source, &debug(true), TeardownUse::Write).unwrap();
        let text = std::fs::read_to_string(&teardown).unwrap();
        assert!(text.contains("id: strace_pkg"), "{text}");
        let bundle = attach_with(&source, &debug(false), DESTROY).unwrap();
        assert_eq!(bundle.teardown("web").unwrap().spec.resources.len(), 2);
    }

    #[test]
    fn an_edited_teardown_is_not_rewritten_for_other_data() {
        let dir = scratch("when-edited");
        let source = dir.join("web.yaml");
        std::fs::write(&source, guarded()).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        attach_with(&source, &debug(true), TeardownUse::Write).unwrap();
        let edited = std::fs::read_to_string(&teardown)
            .unwrap()
            .replace("name: nginx", "name: nginx-full");
        std::fs::write(&teardown, &edited).unwrap();
        attach_with(&source, &debug(false), TeardownUse::Write).unwrap();
        assert_eq!(std::fs::read_to_string(&teardown).unwrap(), edited);
    }

    #[test]
    fn a_when_on_a_secret_keeps_the_whole_inverse() {
        let dir = scratch("when-secret");
        let source = dir.join("web.yaml");
        let text = SOURCE.replace("spec:\n", "spec:\n  secrets:\n    - name: x\n      from: env\n      key: MERIDIAN_TEST_X\n")
            + "    - id: strace_pkg\n      type: package\n      when: secret.x == 'on'\n      params:\n        name: strace\n";
        std::fs::write(&source, text).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        // apply: the condition waits on the secret, so the inverse is whole.
        attach(&source, TeardownUse::Write).unwrap();
        let stored = std::fs::read_to_string(&teardown).unwrap();
        assert!(stored.contains("id: strace_pkg"), "{stored}");
        assert!(stored.contains("id: nginx_pkg"), "{stored}");
        // destroy: an edited file whose source changed is refused, not dropped.
        std::fs::write(&teardown, stored.replace("name: nginx", "name: nginx-full")).unwrap();
        std::fs::write(
            &source,
            std::fs::read_to_string(&source).unwrap()
                + "    - id: curl_pkg\n      type: package\n      params:\n        name: curl\n",
        )
        .unwrap();
        let refused = attach(&source, DESTROY).unwrap_err();
        assert!(refused.starts_with("nothing was destroyed"), "{refused}");
    }

    #[test]
    fn an_edited_teardown_stored_for_other_data_is_kept_and_runs() {
        fn key(data: &str) -> Key<'_> {
            Key {
                source: "s",
                data: if data.is_empty() { "d" } else { data },
            }
        }
        let stored = generated(key(""), "# ours\n").replace("# ours", "# edited");
        assert_eq!(
            standing(&stored, key("other"), true, "# fresh\n"),
            Standing::EditedForOtherData
        );
        assert_eq!(
            standing(&stored, key("other"), false, "# fresh\n"),
            Standing::Current
        );
        // Edited before `data=` was recorded: current, with no warning.
        let old = "# meridian.io/teardown-hash: source=s body=x\n# edited\n";
        assert_eq!(
            standing(old, key("other"), true, "# fresh\n"),
            Standing::Current
        );
        // Unedited and written before `data=`: rewritten by apply.
        let unedited = format!(
            "# meridian.io/teardown-hash: source=s body={}\n# ours\n",
            text_hash("# ours\n")
        );
        assert_eq!(
            standing(&unedited, key("other"), true, "# fresh\n"),
            Standing::Regenerate
        );
    }

    #[test]
    fn the_run_id_does_not_make_a_teardown_stale() {
        let mut one = debug(true);
        meridian_ir::set_run_id(&mut one, "run-1");
        let mut two = debug(true);
        meridian_ir::set_run_id(&mut two, "run-2");
        assert_eq!(data_hash(&one), data_hash(&two));
        assert_ne!(data_hash(&one), data_hash(&debug(false)));
    }

    #[test]
    fn crlf_line_endings_do_not_make_an_unedited_teardown_look_edited() {
        let dir = scratch("crlf");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        attach(&source, TeardownUse::Write).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        // A checkout with core.autocrlf=true.
        let crlf = std::fs::read_to_string(&teardown)
            .unwrap()
            .replace('\n', "\r\n");
        std::fs::write(&teardown, crlf).unwrap();
        std::fs::write(&source, grown().replace('\n', "\r\n")).unwrap();
        let bundle = attach(&source, DESTROY).unwrap();
        assert_eq!(bundle.teardown("web").unwrap().spec.resources.len(), 2);
    }

    #[test]
    fn a_refused_destroy_rewrites_no_other_teardown() {
        let dir = scratch("refused-writes");
        let (one, two) = (dir.join("one.yaml"), dir.join("two.yaml"));
        std::fs::write(&one, SOURCE).unwrap();
        std::fs::write(&two, SOURCE.replace("name: web", "name: api")).unwrap();
        let files = [one.clone(), two.clone()];
        let mut bundle = meridian_ir::load(&files).unwrap();
        assert!(attach_teardowns(
            &mut bundle,
            &files,
            &meridian_ir::Data::new(),
            TeardownUse::Write
        )
        .is_ok());
        // one: unedited, source changed. two: edited, source changed.
        std::fs::write(&one, grown()).unwrap();
        let two_teardown = dir.join("two.teardown.yaml");
        let edited = std::fs::read_to_string(&two_teardown)
            .unwrap()
            .replace("name: nginx", "name: nginx-full");
        std::fs::write(&two_teardown, edited).unwrap();
        std::fs::write(&two, grown().replace("name: web", "name: api")).unwrap();
        let one_before = std::fs::read_to_string(dir.join("one.teardown.yaml")).unwrap();

        let mut bundle = meridian_ir::load(&files).unwrap();
        assert!(attach_teardowns(&mut bundle, &files, &meridian_ir::Data::new(), DESTROY).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.join("one.teardown.yaml")).unwrap(),
            one_before
        );
    }

    #[test]
    fn a_hand_written_teardown_runs_only_with_yes() {
        let dir = scratch("override");
        let source = dir.join("web.yaml");
        std::fs::write(&source, SOURCE).unwrap();
        let teardown = dir.join("web.teardown.yaml");
        std::fs::write(&teardown, OURS).unwrap();
        // With no hash line, Meridian cannot tell whether the source changed
        // since it was written.
        let refused = attach(&source, DESTROY).unwrap_err();
        assert!(
            refused.contains("web_teardown/keep_this: in the teardown"),
            "{refused}"
        );
        let bundle = attach(&source, DESTROY_YES).unwrap();
        assert_eq!(std::fs::read_to_string(&teardown).unwrap(), OURS);
        let stored = bundle.teardown("web").expect("the user's document");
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
