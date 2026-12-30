//! `meridian rules check`, and the hierarchy `--hierarchy` gives compile,
//! plan, apply and `explain` (decision 0096).

use crate::*;

/// `meridian rules check`: loads the layers, checks every rule, and says
/// which layer belongs to whom. Every violation is printed, not only the
/// first, and none of them shows a value.
pub(crate) fn check_rules(
    files: meridian_rules::Files,
    set: &[String],
    data_files: &[PathBuf],
    state_dir: &Path,
) -> Result<(), Failure> {
    let (command_line, scope) = command_line_layers(data_files, set, state_dir)?;
    let checked = match meridian_rules::check_files(&files, &scope, &command_line) {
        Ok(checked) => checked,
        Err(refusal) => {
            if json_output() {
                // The violations are the result, each as data; a hierarchy
                // that does not load is an error like any other.
                let violations = match &refusal {
                    meridian_rules::Refusal::Violations(found) => {
                        found.iter().map(output::violation).collect()
                    }
                    meridian_rules::Refusal::Error(_) => {
                        return Err(Failure::Message(refusal.to_string()))
                    }
                };
                emit(
                    false,
                    body([
                        ("rulesFile", serde_json::Value::Null),
                        ("rules", serde_json::Value::Null),
                        ("layers", serde_json::json!([])),
                        ("violations", violations),
                    ]),
                );
                eprintln!("error: {refusal}");
                return Err(Failure::Reported);
            }
            return Err(Failure::Message(refusal.to_string()));
        }
    };
    if json_output() {
        let layers: Vec<serde_json::Value> = checked
            .groups
            .iter()
            .map(|(layer, group)| serde_json::json!({ "path": layer, "group": group }))
            .collect();
        emit(
            true,
            body([
                (
                    "rulesFile",
                    checked
                        .rules
                        .as_ref()
                        .map_or(serde_json::Value::Null, |(path, _)| {
                            path.display().to_string().into()
                        }),
                ),
                (
                    "rules",
                    checked
                        .rules
                        .as_ref()
                        .map_or(serde_json::Value::Null, |(_, rules)| {
                            rules.rules.len().into()
                        }),
                ),
                ("layers", layers.into()),
                ("violations", serde_json::json!([])),
            ]),
        );
        return Ok(());
    }
    let Some((path, rules)) = &checked.rules else {
        outln!(
            "no rules file ({} beside {}): nothing was checked",
            meridian_rules::RULES_FILE,
            files.hierarchy.display()
        );
        return Ok(());
    };
    outln!(
        "rules: {} ({})",
        path.display(),
        count(rules.rules.len(), "rule")
    );
    outln!("layers, least specific first:");
    let width = checked
        .groups
        .iter()
        .map(|(p, _)| p.len())
        .max()
        .unwrap_or(0);
    for (layer, group) in &checked.groups {
        if rules.groups.is_empty() {
            outln!("  {layer}");
        } else {
            outln!("  {layer:width$}  {group}");
        }
    }
    outln!("no violations");
    Ok(())
}

/// The layers the command line adds over a hierarchy, most specific last:
/// each `--data` file on its own, so a refusal can say which, then the
/// `--set` values as one layer. Also the scope a layer path's `%{KEY}` reads:
/// the --data files' top-level values, then the `--set` values as typed.
pub(crate) fn command_line_layers(
    data_files: &[PathBuf],
    set: &[String],
    state_dir: &Path,
) -> Result<(Vec<meridian_rules::Layer>, meridian_resolve::Scope), Failure> {
    let mut command_line = Vec::new();
    // A layer path reads a top-level text, number or true/false value of a
    // --data file, and a --set value over it.
    let mut scope = meridian_resolve::Scope::new();
    for file in data_files {
        let data = read_data(std::slice::from_ref(file), state_dir)?;
        for (key, value) in &data {
            if let Some(text) = scope_text(value) {
                scope.insert(key.clone(), text);
            }
        }
        command_line.push(meridian_rules::Layer::command_line(
            format!("--data {}", file.display()),
            data,
        ));
    }
    // The --set values are what they are on compile: data, merged last.
    let mut values = Data::new();
    apply_sets(&mut values, set)?;
    scope.extend(
        set.iter()
            .filter_map(|pair| pair.split_once('='))
            .map(|(key, value)| (key.to_owned(), value.to_owned())),
    );
    if !values.is_empty() {
        command_line.push(meridian_rules::Layer::set("--set", values));
    }
    Ok((command_line, scope))
}

/// A data value as a layer path reads it: text as it is, a number or
/// true/false as written; anything else is not readable there.
fn scope_text(value: &meridian_ir::Value) -> Option<String> {
    use meridian_ir::Value;
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Int(_) | Value::Float(_) | Value::Bool(_) => Some(value.canonical()),
        _ => None,
    }
}

/// The `Data` document among the documents a command was given, with the
/// file it is in (decision 0096). A directory is searched as a workflow is.
/// More than one is an error: one document lays out the data.
pub(crate) fn find_data_document(
    paths: &[PathBuf],
    state_dir: &Path,
) -> Result<Option<(PathBuf, meridian_resolve::DataDocument)>, Failure> {
    let mut found = Vec::new();
    for file in in_modules(&document_files(paths)?, state_dir)? {
        let name = file.to_string_lossy().into_owned();
        let Ok(raw) = std::fs::read(&file) else {
            // Loading the documents reports a file that does not read.
            continue;
        };
        for document in meridian_rules::data_documents(&name, &raw)
            .map_err(|e| Failure::Message(e.to_string()))?
        {
            found.push((file.clone(), document));
        }
    }
    match found.len() {
        0 | 1 => Ok(found.pop()),
        _ => Err(Failure::Message(format!(
            "the documents hold {} Data documents ({}); give one, which lists every layer",
            found.len(),
            found
                .iter()
                .map(|(file, doc)| format!("{} in {}", doc.name, file.display()))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Loads a `Data` document's layers with the command line's layers over
/// them and checks the compile rules, as `rules check` does. What a run
/// reads as `data.*` is the result's `loaded.resolved.data`.
pub(crate) fn layered_for(
    (file, document): &(PathBuf, meridian_resolve::DataDocument),
    data_files: &[PathBuf],
    set: &[String],
    state_dir: &Path,
    endpoint: Option<&meridian_ir::Value>,
) -> Result<meridian_rules::Checked, Failure> {
    let (command_line, scope) = command_line_layers(data_files, set, state_dir)?;
    let root = match file.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let files = meridian_rules::Files {
        hierarchy: file.clone(),
        ..meridian_rules::Files::default()
    };
    meridian_rules::check_data_for(&files, document, &root, &scope, &command_line, endpoint)
        .map_err(
            |refusal| match endpoint.and_then(|e| e.as_map()?.get("name")?.as_str()) {
                Some(name) => {
                    Failure::Message(format!("the data for the endpoint {name}: {refusal}"))
                }
                None => Failure::Message(refusal.to_string()),
            },
        )
}

/// The data a run reads as `data.*`: with a `Data` document, its layers
/// merged by its strategies and checked by its rules, then the `--data`
/// files and the `--set` values; without one, the `--data` files and the
/// `--set` values alone, as before (decision 0096). No layer but `--set`
/// may set Meridian's own key when `what` names what gives it instead.
pub(crate) fn run_data(
    document: Option<&(PathBuf, meridian_resolve::DataDocument)>,
    data_files: &[PathBuf],
    set: &[String],
    state_dir: &Path,
    what: Option<&str>,
) -> Result<Data, Failure> {
    run_data_for(document, data_files, set, state_dir, what, None)
}

/// Gives each instance of the bundle (decision 0108) the data its own
/// endpoint resolves, when the run has a `Data` document; without one,
/// every instance reads the run's data.
pub(crate) fn instance_data(
    bundle: &mut meridian_ir::Bundle,
    document: Option<&(PathBuf, meridian_resolve::DataDocument)>,
    data_files: &[PathBuf],
    set: &[String],
    state_dir: &Path,
    what: Option<&str>,
) -> Result<(), Failure> {
    if document.is_none() {
        return Ok(());
    }
    for doc in &mut bundle.documents {
        if let meridian_ir::Document::ResourceSet(rs) = doc {
            if let Some(inst) = rs.spec.instance.as_mut() {
                let data = run_data_for(
                    document,
                    data_files,
                    set,
                    state_dir,
                    what,
                    Some(&inst.value),
                )?;
                inst.data = Some(data);
            }
        }
    }
    Ok(())
}

/// Drops each instance whose document asks `spec.endpoints.assign` and
/// whose endpoint's data does not list the document there (decision
/// 0110). The list is of document names; a value there that is not a
/// list of text is an error.
pub(crate) fn assigned(bundle: &mut meridian_ir::Bundle, run: &Data) -> Result<(), Failure> {
    let mut problems = Vec::new();
    let before = bundle.documents.len();
    bundle.documents.retain(|doc| {
        let meridian_ir::Document::ResourceSet(rs) = doc else {
            return true;
        };
        let Some(inst) = rs.spec.instance.as_deref() else {
            return true;
        };
        if inst.assign.is_empty() {
            return true;
        }
        let data = inst.data.as_ref().unwrap_or(run);
        let shown = format!("data.{}", inst.assign.join("."));
        let path: Vec<&str> = inst.assign.iter().map(String::as_str).collect();
        match value_at(data, &path) {
            None | Some(meridian_ir::Value::Null) => false,
            Some(meridian_ir::Value::List(items)) => {
                let mut names = Vec::new();
                for item in items {
                    match item.as_str() {
                        Some(name) => names.push(name),
                        None => {
                            problems.push(format!(
                                "{}: {shown} for the endpoint {} holds {}; it lists document \
                                 names",
                                inst.document,
                                inst.endpoint,
                                item.describe()
                            ));
                            return false;
                        }
                    }
                }
                names.contains(&inst.document.as_str())
            }
            Some(other) => {
                problems.push(format!(
                    "{}: {shown} for the endpoint {} is {}, not a list of document names",
                    inst.document,
                    inst.endpoint,
                    other.describe()
                ));
                false
            }
        }
    });
    if !problems.is_empty() {
        return Err(Failure::Message(problems.join("\n")));
    }
    if before > 0 && bundle.documents.is_empty() {
        return Err(Failure::Message(
            "no endpoint's data assigns any document of the run (spec.endpoints.assign)".to_owned(),
        ));
    }
    Ok(())
}

/// [`run_data`] for one endpoint of the run's inventory (decision 0108).
pub(crate) fn run_data_for(
    document: Option<&(PathBuf, meridian_resolve::DataDocument)>,
    data_files: &[PathBuf],
    set: &[String],
    state_dir: &Path,
    what: Option<&str>,
    endpoint: Option<&meridian_ir::Value>,
) -> Result<Data, Failure> {
    let reserved = meridian_ir::RESERVED_DATA_KEY;
    let refuse = |layer: &str| {
        Failure::Message(format!(
            "{layer} sets {reserved}, which is Meridian's own key; {}",
            what.unwrap_or_default()
        ))
    };
    let Some(document) = document else {
        let mut data = read_data(data_files, state_dir)?;
        if what.is_some() && data.contains_key(reserved) {
            return Err(refuse("a --data file"));
        }
        apply_sets(&mut data, set)?;
        return Ok(data);
    };
    let checked = layered_for(document, data_files, set, state_dir, endpoint)?;
    if let Some(layer) = checked.loaded.layers.iter().find(|layer| {
        what.is_some()
            && layer.origin != meridian_rules::Origin::Set
            && layer.data.contains_key(reserved)
    }) {
        return Err(refuse(&match layer.origin {
            meridian_rules::Origin::Hierarchy => format!("the data layer {:?}", layer.path),
            _ => "a --data file".to_owned(),
        }));
    }
    Ok(checked.loaded.resolved.data)
}

/// What `meridian explain` was asked.
pub(crate) struct ExplainQuery<'a> {
    pub(crate) key: &'a str,
    pub(crate) files: &'a [PathBuf],
    pub(crate) data: &'a [PathBuf],
    pub(crate) set: &'a [String],
    pub(crate) endpoint: Option<&'a str>,
    pub(crate) state_dir: &'a Path,
}

/// The `endpoint` value of the instances that run on `name`.
fn endpoint_value(query: &ExplainQuery<'_>, name: &str) -> Result<meridian_ir::Value, Failure> {
    let bundle = load(query.files, query.state_dir, false)?;
    bundle
        .documents
        .iter()
        .find_map(|d| match d {
            meridian_ir::Document::ResourceSet(rs) => rs
                .spec
                .instance
                .as_ref()
                .filter(|i| i.endpoint == name)
                .map(|i| i.value.clone()),
            _ => None,
        })
        .ok_or_else(|| {
            Failure::Message(format!(
                "--endpoint {name}: no document of these files runs on an endpoint of that name"
            ))
        })
}

/// The value at `path` inside `data`, when every step is there.
fn value_at<'v>(data: &'v Data, path: &[&str]) -> Option<&'v meridian_ir::Value> {
    let (first, rest) = path.split_first()?;
    let mut value = data.get(*first)?;
    for part in rest {
        value = value.as_map()?.get(*part)?;
    }
    Some(value)
}

/// `meridian explain KEY`: the value the data gives a key, and what each
/// layer that sets it holds, least specific first (decision 0096).
pub(crate) fn explain(query: &ExplainQuery<'_>) -> Result<(), Failure> {
    let path: Vec<&str> = query
        .key
        .strip_prefix("data.")
        .unwrap_or(query.key)
        .split('.')
        .collect();
    if path.iter().any(|part| part.trim().is_empty()) {
        return Err(Failure::Usage(format!(
            "{}: the key is empty, or has an empty part between dots",
            query.key
        )));
    }
    let shown = format!("data.{}", path.join("."));
    let document = find_data_document(query.files, query.state_dir)?;
    let endpoint = match query.endpoint {
        Some(name) => Some(endpoint_value(query, name)?),
        None => None,
    };
    // (name, path, value) per layer that sets the key, and the result.
    let (rows, resolved, strategy) = match &document {
        Some(found) => {
            let checked = layered_for(
                found,
                query.data,
                query.set,
                query.state_dir,
                endpoint.as_ref(),
            )?;
            let names: BTreeMap<&str, &str> = checked
                .names
                .iter()
                .map(|(path, name)| (path.as_str(), name.as_str()))
                .collect();
            let hierarchy = &found.1.hierarchy;
            let owned: Vec<String> = path.iter().map(|p| (*p).to_owned()).collect();
            let strategy = meridian_resolve::describe(&hierarchy.effective(&owned));
            let rows: Vec<(String, String, meridian_ir::Value)> = checked
                .loaded
                .layers
                .iter()
                .filter_map(|layer| {
                    let value = value_at(&layer.data, &path)?.clone();
                    let (name, source) = match layer.origin {
                        meridian_rules::Origin::Hierarchy => (
                            names
                                .get(layer.path.as_str())
                                .copied()
                                .unwrap_or("")
                                .to_owned(),
                            if layer.path.starts_with("values:") {
                                format!("{} (values)", found.0.display())
                            } else {
                                layer.path.clone()
                            },
                        ),
                        _ => (layer.path.clone(), String::new()),
                    };
                    Some((name, source, value))
                })
                .collect();
            (rows, checked.loaded.resolved.data, strategy)
        }
        None => {
            let (layers, _) = command_line_layers(query.data, query.set, query.state_dir)?;
            let data = run_data(None, query.data, query.set, query.state_dir, None)?;
            let rows = layers
                .iter()
                .filter_map(|layer| {
                    let value = value_at(&layer.data, &path)?.clone();
                    Some((layer.path.clone(), String::new(), value))
                })
                .collect();
            (rows, data, "replace".to_owned())
        }
    };
    let Some(value) = value_at(&resolved, &path) else {
        return Err(Failure::Message(format!(
            "{shown} is not set by any layer{}",
            if document.is_none() {
                " (no Data document was found among the documents, so only --data and --set \
                 were read)"
            } else {
                ""
            }
        )));
    };
    if json_output() {
        let layers: Vec<serde_json::Value> = rows
            .iter()
            .map(|(name, source, value)| {
                serde_json::json!({
                    "layer": name,
                    "path": source,
                    "value": output::value(value),
                })
            })
            .collect();
        emit(
            true,
            body([
                ("key", shown.into()),
                ("value", output::value(value)),
                ("merge", strategy.into()),
                (
                    "document",
                    document
                        .as_ref()
                        .map_or(serde_json::Value::Null, |(file, doc)| {
                            serde_json::json!({ "name": doc.name, "file": file.display().to_string() })
                        }),
                ),
                ("layers", layers.into()),
            ]),
        );
        return Ok(());
    }
    outln!("{shown} = {}    merge: {strategy}", value.canonical());
    let name_width = rows.iter().map(|(n, _, _)| n.len()).max().unwrap_or(0);
    let path_width = rows.iter().map(|(_, p, _)| p.len()).max().unwrap_or(0);
    for (name, source, value) in &rows {
        outln!(
            "  {name:name_width$}  {source:path_width$}  {}",
            value.canonical()
        );
    }
    Ok(())
}
