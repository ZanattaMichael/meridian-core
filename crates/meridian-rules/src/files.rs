//! Finding the rules file on disk and keeping it out of the hierarchy.

use std::path::{Path, PathBuf};

use meridian_resolve::{is_data_document, DataDocument, FsLoader, Hierarchy, Loader, Scope};

use crate::{enforce, load, Error, Kind, Layer, Loaded, Refusal, Rules};

/// The name the rules file is looked for under, beside the hierarchy file.
pub const RULES_FILE: &str = "rules.yaml";

/// Which files to check.
#[derive(Clone, Debug, Default)]
pub struct Files {
    /// The hierarchy file. Layer paths are relative to its directory.
    pub hierarchy: PathBuf,
    /// A rules file to use instead of `rules.yaml` beside the hierarchy.
    pub rules: Option<PathBuf>,
    /// Refuse when there is no rules file, so removing it cannot switch the
    /// rules off unnoticed.
    pub require_rules: bool,
}

/// A hierarchy that was loaded and passed every rule.
#[derive(Clone, Debug, PartialEq)]
pub struct Checked {
    pub loaded: Loaded,
    /// The rules file that was applied and its rules, or `None` when there
    /// is none and none was required.
    pub rules: Option<(PathBuf, Rules)>,
    /// Each layer's path and group, in order, for a report.
    pub groups: Vec<(String, String)>,
    /// With a `Data` document, each layer's expanded path and its name, least
    /// specific first. Empty for a `hierarchy.yaml`.
    pub names: Vec<(String, String)>,
}

/// Reads the hierarchy file and its rules file from disk, loads the layers
/// and enforces the rules. The hierarchy file is a `hierarchy.yaml` or a
/// `kind: Data` document (decision 0096); a stream that holds one `Data`
/// document among other documents is read for that one.
pub fn check_files(
    files: &Files,
    scope: &Scope,
    command_line: &[Layer],
) -> Result<Checked, Refusal> {
    let name = files.hierarchy.to_string_lossy();
    let raw = std::fs::read(&files.hierarchy).map_err(|e| {
        Error::new(
            Kind::Hierarchy,
            format!("reading the hierarchy file {name}: {e}"),
        )
    })?;
    let root = match files.hierarchy.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let data_documents = data_documents(&name, &raw)?;
    match data_documents.as_slice() {
        [] => {
            let hierarchy = Hierarchy::parse(&name, &raw).map_err(Error::from)?;
            let loader = FsLoader::new(&root);
            check_with(
                files,
                &hierarchy,
                &loader,
                &root,
                None,
                Vec::new(),
                scope,
                command_line,
            )
        }
        [document] => check_data(files, document, &root, scope, command_line),
        more => Err(Error::new(
            Kind::Hierarchy,
            format!("{name} holds {} Data documents; give one", more.len()),
        )
        .into()),
    }
}

/// Every `kind: Data` document in a stream. A stream that is not YAML or
/// JSON is left to the hierarchy parser to report.
pub fn data_documents(name: &str, raw: &[u8]) -> Result<Vec<DataDocument>, Error> {
    // Every command reads every document file through here, so a file that
    // cannot hold one is not parsed a second time.
    if !raw.windows(4).any(|w| w == b"Data") {
        return Ok(Vec::new());
    }
    let Ok(values) = meridian_ir::parse_stream(name, raw) else {
        return Ok(Vec::new());
    };
    values
        .iter()
        .filter(|value| is_data_document(value))
        .map(|value| {
            DataDocument::from_value(value)
                .map_err(|e| Error::new(Kind::Hierarchy, format!("{name}: {e}")))
        })
        .collect()
}

/// Loads a `Data` document's layers, with the command line's over them, and
/// enforces the rules: `spec.rules` when it names a file, otherwise
/// `rules.yaml` beside the document. `files.hierarchy` is the document's file.
pub fn check_data(
    files: &Files,
    document: &DataDocument,
    root: &Path,
    scope: &Scope,
    command_line: &[Layer],
) -> Result<Checked, Refusal> {
    check_data_for(files, document, root, scope, command_line, None)
}

/// [`check_data`] for one endpoint of an inventory (decision 0108): layer
/// paths read `%{endpoint.name}`, `%{endpoint.labels.<key>}` and
/// `%{endpoint.vars.<key>}`, and a layer's `when` reads `endpoint.*`.
pub fn check_data_for(
    files: &Files,
    document: &DataDocument,
    root: &Path,
    scope: &Scope,
    command_line: &[Layer],
    endpoint: Option<&meridian_ir::Value>,
) -> Result<Checked, Refusal> {
    let with_endpoint;
    let scope = match endpoint {
        Some(e) => {
            with_endpoint = meridian_resolve::endpoint_scope(scope, e);
            &with_endpoint
        }
        None => scope,
    };
    let document = &document
        .concrete_for(root, scope, endpoint)
        .map_err(Error::from)?;
    let loader = document.loader(root, scope).map_err(Error::from)?;
    let names = document.names(scope).map_err(Error::from)?;
    let rules = files
        .rules
        .clone()
        .or_else(|| document.rules.as_ref().map(|path| root.join(path)));
    check_with(
        files,
        &document.hierarchy,
        &loader,
        root,
        rules,
        names,
        scope,
        command_line,
    )
}

#[allow(clippy::too_many_arguments)]
fn check_with(
    files: &Files,
    hierarchy: &Hierarchy,
    loader: &dyn Loader,
    root: &Path,
    rules: Option<PathBuf>,
    names: Vec<(String, String)>,
    scope: &Scope,
    command_line: &[Layer],
) -> Result<Checked, Refusal> {
    let name = files.hierarchy.to_string_lossy();
    let rules_path = match rules.or_else(|| files.rules.clone()) {
        Some(path) => Some(path),
        None => Some(root.join(RULES_FILE)).filter(|p| p.is_file()),
    };
    let Some(rules_path) = rules_path else {
        if files.require_rules {
            return Err(Error::new(
                Kind::File,
                format!(
                    "compile rules are required for this run, and there is no {RULES_FILE} beside \
                     {name} and no --rules file"
                ),
            )
            .into());
        }
        let loaded = load(hierarchy, scope, loader, command_line)?;
        return Ok(Checked {
            groups: Vec::new(),
            loaded,
            rules: None,
            names,
        });
    };

    let rules_name = rules_path.to_string_lossy();
    let raw = std::fs::read(&rules_path).map_err(|e| {
        Error::new(
            Kind::File,
            format!("reading the rules file {rules_name}: {e}"),
        )
    })?;
    let rules = Rules::parse(&rules_name, &raw)?;

    // The rules file must be outside what it constrains. A layer path that
    // resolves to it would put the rules into the merge, where a layer could
    // answer them.
    let paths = hierarchy.expand_paths(scope).map_err(Error::from)?;
    for path in &paths {
        if same_file(&root.join(path), &rules_path) {
            return Err(Error::new(
                Kind::File,
                format!(
                    "the rules file {rules_name} is also the hierarchy layer {path:?}; the rules \
                     file is never a layer, so take it out of the hierarchy"
                ),
            )
            .into());
        }
    }

    let loaded = enforce(&rules, hierarchy, scope, loader, command_line)?;
    let groups = loaded
        .layers
        .iter()
        .map(|layer| {
            let group = match layer.origin {
                crate::Origin::CommandLine | crate::Origin::Set => crate::COMMAND_LINE,
                crate::Origin::Hierarchy => rules.group_of(&layer.path),
            };
            (layer.path.clone(), group.to_owned())
        })
        .collect();
    Ok(Checked {
        loaded,
        rules: Some((rules_path, rules)),
        groups,
        names,
    })
}

/// Whether two paths name one file, through links and `..` alike. A path
/// that does not exist is no file, so it is the same as nothing.
fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}
