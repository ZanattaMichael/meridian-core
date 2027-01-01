//! The `Data` document (decision 0096): the layers of a hierarchy, in order,
//! and how each key merges across them, written as a Meridian document. It
//! does for Meridian what `Datum.yml` does for Datum: `spec.layers` is
//! `ResolutionPrecedence` (least specific first here), `spec.merge` is
//! `default_lookup_options` and `lookup_options`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use meridian_ir::Value;

use crate::hierarchy::{
    fields, string, Effective, Hierarchy, KeyRule, Scope, Strategy, Strictness,
};
use crate::resolve::{Data, Error, FsLoader, Kind, LoadError, Loader};

pub use meridian_ir::DATA_KIND;

/// Where a layer's values come from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    /// A YAML or JSON file, relative to the document's directory. It may
    /// read `--set` values as `%{KEY}`.
    Path(String),
    /// Values written in the document itself.
    Values(Data),
    /// Several files, in order: each entry a path or a glob, whose matches
    /// are taken in name order (issue 448 part 6).
    Paths(Vec<String>),
    /// Values a data source gives: `env`, built in, or a plugin's
    /// (decision 0114). Read by [`DataDocument::read_sources`] before the
    /// layers load.
    From { source: String, settings: Data },
}

/// The data source Meridian reads itself: environment variables.
pub const ENV_SOURCE: &str = "env";

/// The most values one `from:` layer may give.
pub const MAX_SOURCE_KEYS: usize = 10_000;

/// The most files one layer's `paths` may take in.
pub const MAX_LAYER_FILES: usize = 1_000;

/// One entry of `spec.layers`.
#[derive(Clone, Debug, PartialEq)]
pub struct DataLayer {
    pub name: String,
    pub source: Source,
    /// A missing file is an empty layer. Otherwise it is an error.
    pub optional: bool,
    /// `when`: a condition over the command line's values, read as
    /// `input.<key>`; a false one leaves the layer out. Empty for always.
    pub when: String,
}

/// A parsed `kind: Data` document.
#[derive(Clone, Debug, PartialEq)]
pub struct DataDocument {
    /// `metadata.name`.
    pub name: String,
    /// `spec.layers`, least specific first.
    pub layers: Vec<DataLayer>,
    /// The merge rules, and one hierarchy path per layer.
    pub hierarchy: Hierarchy,
    /// `spec.rules`: the compile rules file, relative to the document.
    pub rules: Option<String>,
}

/// The hierarchy path an inline `values` layer is served under. A `:` keeps
/// it apart from any file path a layer can name.
fn values_path(name: &str) -> String {
    format!("values:{name}")
}

/// Whether a parsed value is a `kind: Data` document.
pub fn is_data_document(value: &Value) -> bool {
    value
        .as_map()
        .and_then(|map| map.get("kind"))
        .and_then(Value::as_str)
        == Some(DATA_KIND)
}

impl DataDocument {
    /// Parses a data document. `name` is used only in diagnostics.
    pub fn parse(name: &str, data: &[u8]) -> Result<Self, Error> {
        let value = meridian_ir::parse_value(name, data)
            .map_err(|e| Error::new(Kind::Hierarchy, e.to_string()))?;
        Self::from_value(&value).map_err(|e| Error::new(Kind::Hierarchy, format!("{name}: {e}")))
    }

    pub fn from_value(value: &Value) -> Result<Self, String> {
        let top = fields(
            value,
            "the document",
            &["apiVersion", "kind", "metadata", "spec"],
        )?;
        match top.get("apiVersion").and_then(Value::as_str) {
            Some(v) if v.starts_with("meridian/") => {}
            _ => return Err("apiVersion: expected meridian/v1".to_owned()),
        }
        if !is_data_document(value) {
            return Err(format!("kind: expected {DATA_KIND}"));
        }
        let metadata = fields(
            top.get("metadata").unwrap_or(&Value::Null),
            "metadata",
            &["name", "labels", "description"],
        )?;
        let name = match metadata.get("name") {
            Some(v) => string(v, "metadata.name")?,
            None => return Err("metadata.name: missing required field".to_owned()),
        };
        let spec = fields(
            top.get("spec").unwrap_or(&Value::Null),
            "spec",
            &["layers", "merge", "rules"],
        )?;
        let items = match spec.get("layers") {
            Some(Value::List(items)) if !items.is_empty() => items,
            Some(Value::List(_)) | None | Some(Value::Null) => {
                return Err("spec.layers: give at least one layer".to_owned())
            }
            Some(other) => {
                return Err(format!(
                    "spec.layers: expected a list, found {}",
                    other.describe()
                ))
            }
        };
        let mut layers = Vec::new();
        let mut names = BTreeSet::new();
        for (i, item) in items.iter().enumerate() {
            let at = format!("spec.layers[{i}]");
            let map = fields(
                item,
                &at,
                &[
                    "name", "path", "paths", "values", "from", "settings", "optional", "when",
                ],
            )?;
            let layer_name = match map.get("name") {
                Some(v) => string(v, &format!("{at}.name"))?,
                None => return Err(format!("{at}.name: missing required field")),
            };
            if layer_name.is_empty()
                || !layer_name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return Err(format!(
                    "{at}.name: {layer_name:?} must be letters, digits, - and _"
                ));
            }
            if !names.insert(layer_name.clone()) {
                return Err(format!(
                    "{at}.name: {layer_name:?} names two layers; each name is one layer"
                ));
            }
            let source = match (
                map.get("path"),
                map.get("paths"),
                map.get("values"),
                map.get("from"),
            ) {
                (Some(path), None, None, None) => {
                    Source::Path(string(path, &format!("{at}.path"))?)
                }
                (None, Some(paths), None, None) => Source::Paths(paths_of(paths, &at)?),
                (None, None, Some(Value::Map(values)), None) => Source::Values(values.clone()),
                (None, None, Some(other), None) => {
                    return Err(format!(
                        "{at}.values: expected a mapping, found {}",
                        other.describe()
                    ))
                }
                (None, None, None, Some(from)) => {
                    let source = string(from, &format!("{at}.from"))?;
                    source_name_ok(&source).map_err(|why| format!("{at}.from: {why}"))?;
                    let settings = match map.get("settings") {
                        None | Some(Value::Null) => Data::new(),
                        Some(Value::Map(m)) => m.clone(),
                        Some(other) => {
                            return Err(format!(
                                "{at}.settings: expected a mapping, found {}",
                                other.describe()
                            ))
                        }
                    };
                    Source::From { source, settings }
                }
                _ => return Err(format!("{at}: give one of path, paths, values and from")),
            };
            if map.get("settings").is_some() && !matches!(source, Source::From { .. }) {
                return Err(format!(
                    "{at}.settings: settings are a from layer's; give from, or leave settings out"
                ));
            }
            let when = match map.get("when") {
                None | Some(Value::Null) => String::new(),
                Some(v) => {
                    let text = string(v, &format!("{at}.when"))?;
                    check_when(&text).map_err(|why| format!("{at}.when: {why}"))?;
                    text
                }
            };
            let optional = match map.get("optional") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(other) => {
                    return Err(format!(
                        "{at}.optional: expected true or false, found {}",
                        other.describe()
                    ))
                }
            };
            if optional && matches!(source, Source::Values(_) | Source::From { .. }) {
                return Err(format!(
                    "{at}.optional: a values or from layer is always there; optional is for a path"
                ));
            }
            layers.push(DataLayer {
                name: layer_name,
                source,
                optional,
                when,
            });
        }
        let mut hierarchy = Hierarchy::new(layers.iter().map(hierarchy_path));
        // Whether a missing file is an error is the layer's to say; the
        // loader answers for it.
        hierarchy.strictness = Strictness::Lenient;
        let merge = fields(
            spec.get("merge").unwrap_or(&Value::Null),
            "spec.merge",
            &["default", "keys"],
        )?;
        if let Some(v) = merge.get("default").filter(|v| **v != Value::Null) {
            let text = string(v, "spec.merge.default")?;
            if text == "mergeByKey" {
                return Err(
                    "spec.merge.default: mergeByKey needs a key, so it is given per key".to_owned(),
                );
            }
            hierarchy.default = rule(
                &Value::Map(BTreeMap::from([(
                    "strategy".to_owned(),
                    Value::String(text),
                )])),
                "spec.merge.default",
            )?;
        }
        if let Some(keys) = merge.get("keys").filter(|v| **v != Value::Null) {
            let map = keys.as_map().ok_or_else(|| {
                format!(
                    "spec.merge.keys: expected a mapping, found {}",
                    keys.describe()
                )
            })?;
            for (key, value) in map {
                let at = format!("spec.merge.keys.{key}");
                let path: Vec<String> = key.split('.').map(str::to_owned).collect();
                if path.iter().any(String::is_empty) {
                    return Err(format!("{at}: a key path has an empty part between dots"));
                }
                let rule = rule(value, &at)?;
                match path.as_slice() {
                    [one] if one != "*" => {
                        hierarchy.keys.insert(one.clone(), rule);
                    }
                    _ => hierarchy.patterns.push((path, rule)),
                }
            }
        }
        // A merge rule below a key that is replaced whole is never reached.
        // `final` and `forbid` are checked on the result, so they still hold.
        for (path, rule) in &hierarchy.patterns {
            let merges = rule.strategy.is_some_and(|s| s != Strategy::Forbid);
            if !merges {
                continue;
            }
            for end in 1..path.len() {
                let above = hierarchy.effective(&path[..end]).strategy;
                if matches!(above, Strategy::FirstFound | Strategy::Forbid) {
                    return Err(format!(
                        "spec.merge.keys.{}: this rule never applies: {} merges with {}, so a \
                         nearer layer replaces it whole; give {} a strategy that merges mappings \
                         (deep, append, prepend or mergeByKey)",
                        path.join("."),
                        path[..end].join("."),
                        strategy_name(above),
                        path[..end].join(".")
                    ));
                }
            }
        }
        let rules = match spec.get("rules") {
            None | Some(Value::Null) => None,
            Some(v) => Some(string(v, "spec.rules")?),
        };
        Ok(DataDocument {
            name,
            layers,
            hierarchy,
            rules,
        })
    }

    /// This document for one run: each layer whose `when` is false left
    /// out, and each `paths` layer made one layer per file it takes in, in
    /// order, under the same name. A document with neither is returned as
    /// it is.
    pub fn concrete(&self, root: &Path, scope: &Scope) -> Result<DataDocument, Error> {
        self.concrete_for(root, scope, None)
    }

    /// This document with every `from:` layer read into a `values` layer
    /// (decision 0114). `read` is given the layer's name, its source and
    /// its settings, and answers with the values; `env` is read here. What
    /// a source gives is data: a value is literal, and Meridian's own key
    /// is refused.
    pub fn read_sources(
        &self,
        mut read: impl FnMut(&str, &str, &Data) -> Result<Data, String>,
    ) -> Result<DataDocument, Error> {
        let mut out = self.clone();
        for (i, layer) in out.layers.iter_mut().enumerate() {
            let Source::From { source, settings } = &layer.source else {
                continue;
            };
            let fail = |why: String| {
                Error::new(
                    Kind::Hierarchy,
                    format!("spec.layers[{i}] ({}): from: {source}: {why}", layer.name),
                )
            };
            let values = if source == ENV_SOURCE {
                read_env(settings, std::env::vars())
            } else {
                read(&layer.name, source, settings)
            }
            .map_err(fail)?;
            if values.len() > MAX_SOURCE_KEYS {
                return Err(fail(format!(
                    "gives {} keys; a layer takes at most {MAX_SOURCE_KEYS}",
                    values.len()
                )));
            }
            if values.contains_key(meridian_ir::RESERVED_DATA_KEY) {
                return Err(fail(format!(
                    "gives {}, which is Meridian's own key",
                    meridian_ir::RESERVED_DATA_KEY
                )));
            }
            layer.source = Source::Values(values);
        }
        Ok(out)
    }

    /// Whether any layer reads a data source a plugin serves.
    pub fn plugin_sources(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .layers
            .iter()
            .filter_map(|l| match &l.source {
                Source::From { source, .. } if source != ENV_SOURCE => Some(source.clone()),
                _ => None,
            })
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// This document without the layers that read `endpoint.*`, in their
    /// `when` or their paths: the data of a run's documents that are not
    /// on endpoints, when others are (decision 0108).
    pub fn without_endpoint_layers(&self) -> DataDocument {
        let marker = format!("%{{{ENDPOINT_PREFIX}");
        let reads = |l: &DataLayer| {
            (!l.when.is_empty() && reads_endpoint(&l.when))
                || match &l.source {
                    Source::Path(p) => p.replace(' ', "").contains(&marker),
                    Source::Paths(ps) => ps.iter().any(|p| p.replace(' ', "").contains(&marker)),
                    Source::Values(_) | Source::From { .. } => false,
                }
        };
        let mut layers: Vec<DataLayer> =
            self.layers.iter().filter(|l| !reads(l)).cloned().collect();
        if layers.is_empty() {
            // Every layer is an endpoint's: the run's data is the command
            // line's alone.
            layers.push(DataLayer {
                name: "run".to_owned(),
                source: Source::Values(Data::new()),
                optional: false,
                when: String::new(),
            });
        }
        let mut hierarchy = self.hierarchy.clone();
        hierarchy.paths = layers.iter().map(hierarchy_path).collect();
        DataDocument {
            name: self.name.clone(),
            layers,
            hierarchy,
            rules: self.rules.clone(),
        }
    }

    /// [`DataDocument::concrete`] for one endpoint of an inventory
    /// (decision 0108): a layer's `when` reads it as `endpoint.*`. Its
    /// paths read it through `scope`, made with [`endpoint_scope`].
    pub fn concrete_for(
        &self,
        root: &Path,
        scope: &Scope,
        endpoint: Option<&Value>,
    ) -> Result<DataDocument, Error> {
        let plain = self
            .layers
            .iter()
            .all(|l| l.when.is_empty() && !matches!(l.source, Source::Paths(_)));
        if plain {
            return Ok(self.clone());
        }
        let fail = |i: usize, layer: &DataLayer, why: String| {
            Error::new(
                Kind::Hierarchy,
                format!("spec.layers[{i}] ({}): {why}", layer.name),
            )
        };
        let input = meridian_expr::Scope::new().with(
            "input",
            Value::Map(
                scope
                    .iter()
                    .filter(|(k, _)| !k.starts_with(ENDPOINT_PREFIX))
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect(),
            ),
        );
        let input = match endpoint {
            Some(e) => input.with("endpoint", e.clone()),
            None => input,
        };
        let mut layers = Vec::new();
        for (i, layer) in self.layers.iter().enumerate() {
            if !layer.when.is_empty() {
                if endpoint.is_none() && reads_endpoint(&layer.when) {
                    return Err(fail(
                        i,
                        layer,
                        "when reads endpoint.*, and this run resolves the data for no endpoint: \
                         a document with spec.endpoints and a kind: Inventory gives one \
                         (meridian explain takes it as --endpoint NAME)"
                            .to_owned(),
                    ));
                }
                let keep = meridian_expr::Expr::parse_condition(&layer.when)
                    .and_then(|e| e.eval(&input))
                    .map_err(|e| fail(i, layer, format!("when: {e}")))?;
                match keep {
                    Value::Bool(true) => {}
                    Value::Bool(false) => continue,
                    other => {
                        return Err(fail(
                            i,
                            layer,
                            format!("when gives {}, not true or false", other.describe()),
                        ))
                    }
                }
            }
            let Source::Paths(entries) = &layer.source else {
                layers.push(DataLayer {
                    when: String::new(),
                    ..layer.clone()
                });
                continue;
            };
            let mut files: Vec<String> = Vec::new();
            for entry in entries {
                let expanded = crate::hierarchy::interpolate_path(entry, scope)
                    .map_err(|why| fail(i, layer, format!("{entry:?}: {why}")))?;
                if is_glob(&expanded) {
                    let found = glob(root, &expanded).map_err(|why| fail(i, layer, why))?;
                    if found.is_empty() && !layer.optional {
                        return Err(fail(
                            i,
                            layer,
                            format!(
                                "{expanded:?} matches no file; mark the layer `optional: true` \
                                 if it may match none"
                            ),
                        ));
                    }
                    files.extend(found);
                } else {
                    files.push(expanded);
                }
                if files.len() > MAX_LAYER_FILES {
                    return Err(fail(
                        i,
                        layer,
                        format!("paths take in more than {MAX_LAYER_FILES} files"),
                    ));
                }
            }
            let mut seen = BTreeSet::new();
            for file in files {
                if seen.insert(file.clone()) {
                    layers.push(DataLayer {
                        name: layer.name.clone(),
                        source: Source::Path(file),
                        optional: layer.optional,
                        when: String::new(),
                    });
                }
            }
        }
        let mut hierarchy = self.hierarchy.clone();
        hierarchy.paths = layers.iter().map(hierarchy_path).collect();
        Ok(DataDocument {
            name: self.name.clone(),
            layers,
            hierarchy,
            rules: self.rules.clone(),
        })
    }

    /// The loader for this document's layers, with file paths relative to
    /// `root`. `scope` expands the paths, so the loader knows which expanded
    /// path belongs to a layer that must exist.
    pub fn loader(&self, root: &Path, scope: &Scope) -> Result<DataLoader, Error> {
        let paths = self.expand(scope)?;
        let mut values = BTreeMap::new();
        let mut required = BTreeSet::new();
        let mut names = BTreeMap::new();
        for (layer, path) in self.layers.iter().zip(&paths) {
            names.insert(path.clone(), layer.name.clone());
            match &layer.source {
                Source::Values(data) => {
                    values.insert(path.clone(), data.clone());
                }
                Source::Path(_) if !layer.optional => {
                    required.insert(path.clone());
                }
                Source::Path(_) => {}
                Source::From { .. } => {
                    return Err(Error::new(
                        Kind::Hierarchy,
                        format!(
                            "spec.layers ({}): a from layer is read through read_sources()",
                            layer.name
                        ),
                    ))
                }
                Source::Paths(_) => {
                    return Err(Error::new(
                        Kind::Hierarchy,
                        format!(
                            "spec.layers ({}): a paths layer is read through concrete()",
                            layer.name
                        ),
                    ))
                }
            }
        }
        Ok(DataLoader {
            fs: FsLoader::new(root),
            values,
            required,
            names,
        })
    }

    /// The layer paths with `scope` filled in, least specific first. An
    /// error names the layer, as `spec.layers[i]` and its name.
    fn expand(&self, scope: &Scope) -> Result<Vec<String>, Error> {
        self.hierarchy.expand_paths(scope).map_err(|e| {
            let mut text = e.to_string();
            for (i, layer) in self.layers.iter().enumerate() {
                text = text.replace(
                    &format!("hierarchy[{i}]"),
                    &format!("spec.layers[{i}] ({})", layer.name),
                );
            }
            if text.contains("undefined variable") {
                text.push_str("; give it with --set KEY=VALUE or in a --data file");
            }
            Error::new(e.kind(), text)
        })
    }

    /// Each layer's expanded path with its name, least specific first.
    pub fn names(&self, scope: &Scope) -> Result<Vec<(String, String)>, Error> {
        let paths = self.expand(scope)?;
        Ok(paths
            .into_iter()
            .zip(&self.layers)
            .map(|(path, layer)| (path, layer.name.clone()))
            .collect())
    }
}

/// The hierarchy path a layer is served under.
fn hierarchy_path(layer: &DataLayer) -> String {
    match &layer.source {
        Source::Path(path) => path.clone(),
        Source::Values(_) => values_path(&layer.name),
        // Expanded per run by `concrete`; the name keeps it apart.
        Source::Paths(_) => format!("paths:{}", layer.name),
        // Read before the layers load, then served as values.
        Source::From { .. } => values_path(&layer.name),
    }
}

/// A `from:` names `env` or a plugin: letters, digits, `-` and `_`.
fn source_name_ok(name: &str) -> Result<(), String> {
    if !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        Ok(())
    } else {
        Err(format!(
            "{name:?}: from names env or a plugin's data source: letters, digits, - and _"
        ))
    }
}

/// What `from: env` gives: each environment variable whose name starts
/// with `settings.prefix`, under the rest of its name, as text. The prefix
/// is required, so a layer never takes in the whole environment.
pub fn read_env(
    settings: &Data,
    vars: impl IntoIterator<Item = (String, String)>,
) -> Result<Data, String> {
    if let Some(other) = settings.keys().find(|k| *k != "prefix") {
        return Err(format!("settings.{other}: from: env takes only prefix"));
    }
    let prefix =
        match settings.get("prefix") {
            Some(Value::String(p)) => p.clone(),
            Some(other) => {
                return Err(format!(
                    "settings.prefix: expected text, found {}",
                    other.describe()
                ))
            }
            None => return Err(
                "settings.prefix: from: env needs a prefix, such as APP_, so a layer never takes \
                 in the whole environment"
                    .to_owned(),
            ),
        };
    if prefix.is_empty()
        || !prefix
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Err(format!(
            "settings.prefix: {prefix:?} must be letters, digits and _"
        ));
    }
    let mut out = Data::new();
    for (name, value) in vars {
        if let Some(key) = name.strip_prefix(&prefix) {
            if !key.is_empty() {
                out.insert(key.to_owned(), Value::String(value));
            }
        }
    }
    Ok(out)
}

/// `paths`: one text, or a list of texts.
fn paths_of(value: &Value, at: &str) -> Result<Vec<String>, String> {
    let entries = match value {
        Value::String(s) => vec![s.clone()],
        Value::List(items) if !items.is_empty() => items
            .iter()
            .enumerate()
            .map(|(j, v)| string(v, &format!("{at}.paths[{j}]")))
            .collect::<Result<_, _>>()?,
        Value::List(_) => return Err(format!("{at}.paths: give at least one path")),
        other => {
            return Err(format!(
                "{at}.paths: expected a path or a list of paths, found {}",
                other.describe()
            ))
        }
    };
    for (j, entry) in entries.iter().enumerate() {
        if entry.contains("**") {
            return Err(format!(
                "{at}.paths[{j}]: ** is not taken; * matches within one directory"
            ));
        }
    }
    Ok(entries)
}

/// A layer's `when` reads only `input`, `endpoint` and what every
/// expression may.
fn check_when(text: &str) -> Result<(), String> {
    let expr = meridian_expr::Expr::parse_condition(text).map_err(|e| e.to_string())?;
    match expr
        .roots()
        .into_iter()
        .find(|r| r != "input" && r != "endpoint")
    {
        Some(root) => Err(format!(
            "a layer's when reads the command line's values as input.<key> and the endpoint as \
             endpoint.<field>, not {root}: the data is what the layers make"
        )),
        None => Ok(()),
    }
}

fn reads_endpoint(text: &str) -> bool {
    meridian_expr::Expr::parse_condition(text)
        .map(|e| e.roots().into_iter().any(|r| r == "endpoint"))
        .unwrap_or(false)
}

/// What a layer path reads of an endpoint: `%{endpoint.name}`.
pub const ENDPOINT_PREFIX: &str = "endpoint.";

/// `scope` with what a layer path reads of `endpoint` (decision 0108):
/// `endpoint.name`, `endpoint.address`, `endpoint.labels.<key>` and
/// `endpoint.vars.<key>` for a text, number or true/false var. A value
/// that could leave the directory or hold another `%{` is left out, so a
/// path that reads it is an error. Values the command line gave under
/// `endpoint.` are replaced.
pub fn endpoint_scope(scope: &Scope, endpoint: &Value) -> Scope {
    let mut out: Scope = scope
        .iter()
        .filter(|(k, _)| !k.starts_with(ENDPOINT_PREFIX))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let safe = |v: &str| {
        !v.is_empty()
            && !v.starts_with('.')
            && v.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let text = |v: &Value| match v {
        Value::String(s) => Some(s.clone()),
        Value::Int(i) => Some(i.to_string()),
        Value::Uint(u) => Some(u.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    };
    let Value::Map(e) = endpoint else {
        return out;
    };
    for key in ["name", "address"] {
        if let Some(v) = e.get(key).and_then(text).filter(|v| safe(v)) {
            out.insert(format!("{ENDPOINT_PREFIX}{key}"), v);
        }
    }
    for part in ["labels", "vars"] {
        if let Some(Value::Map(m)) = e.get(part) {
            for (k, v) in m {
                if let Some(v) = text(v).filter(|v| safe(v)) {
                    out.insert(format!("{ENDPOINT_PREFIX}{part}.{k}"), v);
                }
            }
        }
    }
    out
}

fn is_glob(path: &str) -> bool {
    path.contains(['*', '?'])
}

/// Whether `name` matches one path segment of a glob: `*` any run of
/// characters, `?` one.
fn matches(pattern: &[char], name: &[char]) -> bool {
    match (pattern.first(), name.first()) {
        (None, None) => true,
        (Some('*'), _) => {
            matches(&pattern[1..], name) || (!name.is_empty() && matches(pattern, &name[1..]))
        }
        (Some('?'), Some(_)) => matches(&pattern[1..], &name[1..]),
        (Some(p), Some(n)) if p == n => matches(&pattern[1..], &name[1..]),
        _ => false,
    }
}

/// The files under `root` a glob matches, as paths relative to it, in name
/// order. Hidden entries and links are passed over; the path may not leave
/// `root`.
fn glob(root: &Path, pattern: &str) -> Result<Vec<String>, String> {
    let parts: Vec<&str> = pattern.split('/').collect();
    if pattern.starts_with('/') || parts.iter().any(|p| *p == ".." || p.is_empty()) {
        return Err(format!(
            "{pattern:?}: a glob is relative to the document's directory and stays in it"
        ));
    }
    let mut found = vec![String::new()];
    for (depth, part) in parts.iter().enumerate() {
        let last = depth + 1 == parts.len();
        let mut next = Vec::new();
        for prefix in &found {
            let dir = if prefix.is_empty() {
                root.to_path_buf()
            } else {
                root.join(prefix)
            };
            if !is_glob(part) {
                let candidate = dir.join(part);
                let ok = std::fs::symlink_metadata(&candidate).is_ok_and(|m| {
                    if last {
                        m.is_file()
                    } else {
                        m.is_dir()
                    }
                });
                if ok {
                    next.push(join(prefix, part));
                }
                continue;
            }
            let pattern: Vec<char> = part.chars().collect();
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            let mut names: Vec<String> = entries
                .flatten()
                .filter(|e| {
                    e.file_type()
                        .is_ok_and(|t| if last { t.is_file() } else { t.is_dir() })
                })
                .filter_map(|e| e.file_name().into_string().ok())
                .filter(|n| !n.starts_with('.'))
                .filter(|n| matches(&pattern, &n.chars().collect::<Vec<_>>()))
                .collect();
            names.sort();
            next.extend(names.iter().map(|n| join(prefix, n)));
            if next.len() > MAX_LAYER_FILES {
                return Err(format!(
                    "{pattern:?} matches more than {MAX_LAYER_FILES} entries",
                    pattern = parts.join("/")
                ));
            }
        }
        found = next;
    }
    Ok(found)
}

fn join(prefix: &str, name: &str) -> String {
    if prefix.is_empty() {
        name.to_owned()
    } else {
        format!("{prefix}/{name}")
    }
}

/// One `spec.merge` rule: `strategy` (`replace`, `deep`, `append`,
/// `prepend`, `mergeByKey` or `forbid`), with `unique`, `key`, `sortBy`,
/// `nulls` and `final`.
fn rule(value: &Value, at: &str) -> Result<KeyRule, String> {
    let map = fields(
        value,
        at,
        &["strategy", "unique", "key", "sortBy", "nulls", "final"],
    )?;
    let flag = |name: &str| -> Result<bool, String> {
        match map.get(name) {
            None | Some(Value::Null) => Ok(false),
            Some(Value::Bool(b)) => Ok(*b),
            Some(other) => Err(format!(
                "{at}.{name}: expected true or false, found {}",
                other.describe()
            )),
        }
    };
    let text = |name: &str| -> Result<String, String> {
        match map.get(name) {
            None | Some(Value::Null) => Ok(String::new()),
            Some(v) => string(v, &format!("{at}.{name}")),
        }
    };
    let strategy = text("strategy")?;
    let unique = flag("unique")?;
    let key = text("key")?;
    let sort_by = text("sortBy")?;
    let is_final = flag("final")?;
    let nulls_remove = match text("nulls")?.as_str() {
        "" | "keep" => false,
        "remove" => true,
        other => return Err(format!("{at}.nulls: {other:?} (expected keep or remove)")),
    };
    if strategy.is_empty() && !is_final {
        return Err(format!("{at}.strategy: missing required field"));
    }
    if strategy.is_empty() && nulls_remove {
        return Err(format!("{at}: nulls goes with a strategy"));
    }
    let lists = ["append", "prepend", "mergeByKey"];
    if (unique || !sort_by.is_empty()) && !lists.contains(&strategy.as_str()) {
        return Err(format!(
            "{at}: unique and sortBy go with strategy append, prepend or mergeByKey"
        ));
    }
    if strategy == "mergeByKey" && key.is_empty() {
        return Err(format!(
            "{at}.key: mergeByKey needs the field that makes two items one"
        ));
    }
    if !key.is_empty() && strategy != "mergeByKey" && !unique {
        return Err(format!(
            "{at}.key: names what makes two items one, so it goes with unique: true or \
             mergeByKey"
        ));
    }
    let strategy = match strategy.as_str() {
        "" => None,
        "replace" => Some(Strategy::FirstFound),
        "deep" => Some(Strategy::DeepMerge),
        "append" => Some(Strategy::Append),
        "prepend" => Some(Strategy::Prepend),
        "mergeByKey" => Some(Strategy::MergeByKey),
        "forbid" => Some(Strategy::Forbid),
        other => {
            return Err(format!(
                "{at}.strategy: unknown strategy {other:?} (expected replace, deep, append, \
                 prepend, mergeByKey or forbid)"
            ))
        }
    };
    Ok(KeyRule {
        strategy,
        dedup_key: key,
        unique,
        sort_by,
        nulls_remove,
        is_final,
    })
}

/// A strategy as a `Data` document writes it.
pub fn strategy_name(strategy: Strategy) -> &'static str {
    match strategy {
        Strategy::FirstFound => "replace",
        Strategy::DeepMerge => "deep",
        Strategy::UniqueArrayMerge => "append, unique",
        Strategy::Append => "append",
        Strategy::Prepend => "prepend",
        Strategy::MergeByKey => "mergeByKey",
        Strategy::Forbid => "forbid",
    }
}

/// The rule a key path merges by, as `meridian explain` shows it:
/// `append, unique, sortBy: priority, final`.
pub fn describe(rule: &Effective) -> String {
    let mut parts = vec![strategy_name(rule.strategy).to_owned()];
    if rule.unique && rule.strategy != Strategy::UniqueArrayMerge {
        parts.push("unique".to_owned());
    }
    if !rule.key.is_empty() {
        parts.push(format!("key: {}", rule.key));
    }
    if !rule.sort_by.is_empty() {
        parts.push(format!("sortBy: {}", rule.sort_by));
    }
    if rule.nulls_remove {
        parts.push("nulls: remove".to_owned());
    }
    if rule.is_final {
        parts.push("final".to_owned());
    }
    parts.join(", ")
}

/// Serves a data document's layers: inline values from memory, files from
/// disk. A file that a layer not marked `optional` names must exist.
#[derive(Clone, Debug)]
pub struct DataLoader {
    fs: FsLoader,
    values: BTreeMap<String, Data>,
    required: BTreeSet<String>,
    names: BTreeMap<String, String>,
}

impl Loader for DataLoader {
    fn load(&self, path: &str) -> Result<Data, LoadError> {
        if let Some(data) = self.values.get(path) {
            return Ok(data.clone());
        }
        match self.fs.load(path) {
            Err(LoadError::NotFound) if self.required.contains(path) => {
                Err(LoadError::Failed(format!(
                    "the file of the layer {} does not exist; mark the layer `optional: true` if \
                     it may be missing",
                    self.names.get(path).map_or("", String::as_str)
                )))
            }
            Err(LoadError::Failed(why)) => Err(LoadError::Failed(format!(
                "the layer {}: {why}",
                self.names.get(path).map_or("", String::as_str)
            ))),
            other => other,
        }
    }

    fn label(&self, path: &str) -> String {
        self.names
            .get(path)
            .cloned()
            .unwrap_or_else(|| format!("{path:?}"))
    }
}
