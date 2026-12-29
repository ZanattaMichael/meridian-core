//! The `Data` document (decision 0096): the layers of a hierarchy, in order,
//! and how each key merges across them, written as a Meridian document. It
//! does for Meridian what `Datum.yml` does for Datum: `spec.layers` is
//! `ResolutionPrecedence` (least specific first here), `spec.merge` is
//! `default_lookup_options` and `lookup_options`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use meridian_ir::Value;

use crate::hierarchy::{fields, string, Hierarchy, KeyRule, Scope, Strategy, Strictness};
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
}

/// One entry of `spec.layers`.
#[derive(Clone, Debug, PartialEq)]
pub struct DataLayer {
    pub name: String,
    pub source: Source,
    /// A missing file is an empty layer. Otherwise it is an error.
    pub optional: bool,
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
            let map = fields(item, &at, &["name", "path", "values", "optional"])?;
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
            let source = match (map.get("path"), map.get("values")) {
                (Some(path), None) => Source::Path(string(path, &format!("{at}.path"))?),
                (None, Some(Value::Map(values))) => Source::Values(values.clone()),
                (None, Some(other)) => {
                    return Err(format!(
                        "{at}.values: expected a mapping, found {}",
                        other.describe()
                    ))
                }
                _ => return Err(format!("{at}: give one of path and values")),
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
            if optional && matches!(source, Source::Values(_)) {
                return Err(format!(
                    "{at}.optional: a values layer is always there; optional is for a path"
                ));
            }
            layers.push(DataLayer {
                name: layer_name,
                source,
                optional,
            });
        }
        let mut hierarchy = Hierarchy::new(layers.iter().map(|layer| match &layer.source {
            Source::Path(path) => path.clone(),
            Source::Values(_) => values_path(&layer.name),
        }));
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
                if key.contains(['.', '*']) {
                    return Err(format!(
                        "{at}: a rule for a key inside a mapping is not supported yet; give a \
                         top-level key, and `deep` to merge what is beneath it"
                    ));
                }
                hierarchy.keys.insert(key.clone(), rule(value, &at)?);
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

/// One `spec.merge` rule: `strategy` (`replace`, `deep` or `append`), with
/// `unique` and `key` for `append`.
fn rule(value: &Value, at: &str) -> Result<KeyRule, String> {
    let map = fields(value, at, &["strategy", "unique", "key"])?;
    let strategy = match map.get("strategy") {
        Some(v) => string(v, &format!("{at}.strategy"))?,
        None => return Err(format!("{at}.strategy: missing required field")),
    };
    let unique = match map.get("unique") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(other) => {
            return Err(format!(
                "{at}.unique: expected true or false, found {}",
                other.describe()
            ))
        }
    };
    let key = match map.get("key") {
        None | Some(Value::Null) => String::new(),
        Some(v) => string(v, &format!("{at}.key"))?,
    };
    if strategy != "append" && (unique || !key.is_empty()) {
        return Err(format!("{at}: unique and key go with strategy append"));
    }
    if !key.is_empty() && !unique {
        return Err(format!(
            "{at}.key: names what makes two items one, so it goes with unique: true"
        ));
    }
    let strategy = match strategy.as_str() {
        "replace" => Strategy::FirstFound,
        "deep" => Strategy::DeepMerge,
        "append" if unique => Strategy::UniqueArrayMerge,
        "append" => Strategy::Append,
        "prepend" | "mergeByKey" | "forbid" => {
            return Err(format!(
                "{at}.strategy: {strategy} is not supported yet (expected replace, deep or append)"
            ))
        }
        other => {
            return Err(format!(
                "{at}.strategy: unknown strategy {other:?} (expected replace, deep or append)"
            ))
        }
    };
    Ok(KeyRule::new(strategy).with_dedup_key(&key))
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
}
