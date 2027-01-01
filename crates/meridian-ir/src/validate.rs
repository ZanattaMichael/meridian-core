use std::collections::BTreeMap;
use std::collections::HashMap;
use std::path::Path;

use crate::error::{Error, ErrorList, Position};
use crate::parse::parse_file_all;
use crate::types::*;
use meridian_value::Value;

/// A set of documents loaded together. Cross-document references
/// (`targetHost.from: infrastructure`) resolve within a bundle and nowhere else.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Bundle {
    pub documents: Vec<Document>,
    /// Per source `ResourceSet` document name, the teardown document that runs
    /// for a destroy: a file the user wrote beside the source, or the inverse
    /// Meridian computed. Empty for a document that destroys from its tool's
    /// own state (decision 0062).
    pub teardowns: BTreeMap<String, ResourceSet>,
    /// What the run should be told about how the documents were read, such
    /// as a shared declaration a document uses its own over (decision 0100).
    pub notes: Vec<String>,
    /// The run's `Definitions` documents, already read into `documents`.
    pub definitions: Vec<Definitions>,
    /// The run's `Composite` documents, already attached to the documents
    /// that use them.
    pub composites: Vec<Composite>,
}

/// Parses every path and returns the combined bundle. Parse failures from all
/// files are reported together, not just those of the first bad file.
pub fn load<P: AsRef<Path>>(paths: impl IntoIterator<Item = P>) -> Result<Bundle, ErrorList> {
    load_with(paths, &|| Ok(Vec::new()))
}

/// The project's modules, by name and directory, for [`load_with`]. Asked
/// for only when a document names something a module ships.
pub type ModuleRoots<'a> = dyn Fn() -> Result<Vec<(String, std::path::PathBuf)>, String> + 'a;

/// [`load`], with the composites and functions the project's modules ship,
/// known as `<module>::<name>` (decision 0103).
pub fn load_with<P: AsRef<Path>>(
    paths: impl IntoIterator<Item = P>,
    modules: &ModuleRoots<'_>,
) -> Result<Bundle, ErrorList> {
    let mut documents = Vec::new();
    let mut definitions = Vec::new();
    let mut composites = Vec::new();
    let mut inventories = Vec::new();
    let mut errs = ErrorList::new();
    for path in paths {
        match parse_file_all(path) {
            Ok(stream) => {
                documents.extend(stream.documents);
                definitions.extend(stream.definitions);
                composites.extend(stream.composites);
                inventories.extend(stream.inventories);
            }
            Err(e) => errs.extend(e),
        }
    }
    // `<module>::<name>` names only what a module ships.
    for c in composites
        .iter()
        .filter(|c| crate::shipped::is_shipped(&c.name))
    {
        errs.push(Error::new(
            c.pos.clone(),
            "metadata.name",
            format!(
                "{:?}: a name with :: names what a module ships; give the composite a name of \
                 its own",
                c.name
            ),
        ));
    }
    if !errs.is_empty() {
        return Err(errs);
    }
    crate::extends::apply(&mut documents)?;
    crate::inventory::apply(&inventories, &mut documents)?;
    if crate::shipped::wanted(&documents, &definitions, &composites) {
        let roots = modules().map_err(|why| {
            let pos = documents
                .first()
                .map(|d| d.position().clone())
                .unwrap_or_default();
            ErrorList::from(Error::new(pos, "", why))
        })?;
        let shipped = crate::shipped::load(&roots)?;
        if let Err(e) = crate::shipped::apply(&shipped, &mut documents) {
            errs.extend(e);
        }
        for d in &mut definitions {
            crate::shipped::take_in(&mut d.functions, &shipped, &d.pos.clone(), &mut errs);
        }
        if let Err(e) = crate::shipped::apply_composites(&shipped, &mut composites) {
            errs.extend(e);
        }
        composites.extend(shipped.composites.iter().cloned());
        if !errs.is_empty() {
            return Err(errs);
        }
    }
    let notes = crate::definitions::apply(&definitions, &mut documents)?;
    crate::composites::attach(&composites, &mut documents)?;
    Ok(Bundle {
        documents,
        teardowns: BTreeMap::new(),
        notes,
        definitions,
        composites,
    })
}

/// Checks a single document in isolation. Cross-document references are not
/// checked here; use [`Bundle::validate`] for that.
pub fn validate(doc: &Document) -> Result<(), ErrorList> {
    let mut errs = ErrorList::new();
    validate_document(doc, &mut errs);
    errs.finish(())
}

impl Bundle {
    /// Groups already-parsed documents. Performs no validation.
    pub fn new(documents: impl IntoIterator<Item = Document>) -> Self {
        Bundle {
            documents: documents.into_iter().collect(),
            teardowns: BTreeMap::new(),
            notes: Vec::new(),
            definitions: Vec::new(),
            composites: Vec::new(),
        }
    }

    /// The teardown document that runs for the source document `name`, when
    /// one was stored (decision 0062).
    pub fn teardown(&self, name: &str) -> Option<&ResourceSet> {
        self.teardowns.get(name)
    }

    /// Stores the teardown document that runs for the source document `name`.
    pub fn set_teardown(&mut self, name: impl Into<String>, teardown: ResourceSet) {
        self.teardowns.insert(name.into(), teardown);
    }

    /// The one warning this run owes for documents written in a deprecated
    /// language version, or `None` when there are none.
    pub fn deprecation_warning(&self) -> Option<String> {
        crate::api::VersionTable::builtin().deprecation_warning(
            self.documents
                .iter()
                .map(|doc| (doc.api_version(), doc.name())),
        )
    }

    /// The Infrastructure document with the given `metadata.name`.
    pub fn infrastructure(&self, name: &str) -> Option<&Infrastructure> {
        self.documents
            .iter()
            .filter_map(Document::as_infrastructure)
            .find(|d| d.metadata.name == name)
    }

    /// The ResourceSet document with the given `metadata.name`.
    pub fn resource_set(&self, name: &str) -> Option<&ResourceSet> {
        self.documents
            .iter()
            .filter_map(Document::as_resource_set)
            .find(|d| d.metadata.name == name)
    }

    /// Checks every document in the bundle plus the cross-document references
    /// between them, reporting all diagnostics at once.
    pub fn validate(&self) -> Result<(), ErrorList> {
        let mut errs = ErrorList::new();
        let mut seen: HashMap<(Kind, &str), &Position> = HashMap::new();
        for doc in &self.documents {
            match seen.get(&(doc.kind(), doc.name())) {
                Some(first) => errs.push(Error::new(
                    doc.position().clone(),
                    "metadata.name",
                    format!(
                        "duplicate {} document name {:?} (first declared at {first})",
                        doc.kind(),
                        doc.name()
                    ),
                )),
                None => {
                    seen.insert((doc.kind(), doc.name()), doc.position());
                }
            }
            validate_document(doc, &mut errs);
        }
        for rs in self.documents.iter().filter_map(Document::as_resource_set) {
            self.validate_target_host(rs, &mut errs);
        }
        for infra in self
            .documents
            .iter()
            .filter_map(Document::as_infrastructure)
        {
            validate_cluster_output_names(infra, &mut errs);
        }
        for doc in &self.documents {
            self.validate_cluster_endpoint(doc, &mut errs);
            self.validate_imports(doc, &mut errs);
            self.validate_document_edges(doc, &mut errs);
        }
        if errs.is_empty() {
            // Only worth saying once every reference is known to resolve.
            self.validate_no_cycle(&mut errs);
        }
        errs.finish(())
    }

    /// Every document named `name`, of either kind.
    pub fn named(&self, name: &str) -> Vec<&Document> {
        self.documents.iter().filter(|d| d.name() == name).collect()
    }

    /// The document an import's `ref` names: an Infrastructure document for
    /// an output, and for an artifact whichever document has the name.
    pub fn import_source(&self, import: &Import) -> Option<&Document> {
        if import.from == IMPORT_FROM_OUTPUT {
            return self
                .documents
                .iter()
                .find(|d| d.kind() == Kind::Infrastructure && d.name() == import.r#ref);
        }
        match self.named(&import.r#ref).as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    /// Checks a document's `spec.imports`: that each is well formed, and
    /// that the document and the file or output it names exist.
    fn validate_imports(&self, doc: &Document, errs: &mut ErrorList) {
        let mut names: HashMap<&str, &Position> = HashMap::new();
        for (i, import) in doc.imports().iter().enumerate() {
            let path = format!("spec.imports[{i}]");
            let mut fail = |field: &str, msg: String| {
                errs.push(Error::new(
                    import.pos.clone(),
                    format!("{path}.{field}"),
                    msg,
                ))
            };
            if import.name.is_empty() {
                fail("name", "missing required field".into());
            } else if !is_variable_name(&import.name) {
                fail(
                    "name",
                    format!(
                        "{:?} cannot name an import: it becomes the name of the tool's variable, \
                         so it must start with a letter or an underscore and hold only letters, \
                         digits and underscores",
                        import.name
                    ),
                );
            } else if let Some(first) = names.get(import.name.as_str()) {
                fail(
                    "name",
                    format!(
                        "duplicate import name {:?} (first declared at {first})",
                        import.name
                    ),
                );
            } else {
                names.insert(&import.name, &import.pos);
            }

            let (needs, other) = match import.from.as_str() {
                "" => {
                    fail("from", "missing required field".into());
                    continue;
                }
                IMPORT_FROM_ARTIFACT => (("file", &import.file), ("output", &import.output)),
                IMPORT_FROM_OUTPUT => (("output", &import.output), ("file", &import.file)),
                unknown => {
                    fail(
                        "from",
                        format!(
                            "unknown source {unknown:?} (expected {IMPORT_FROM_ARTIFACT:?} or \
                             {IMPORT_FROM_OUTPUT:?})"
                        ),
                    );
                    continue;
                }
            };
            if needs.1.is_empty() {
                fail(
                    needs.0,
                    format!("missing required field for from: {}", import.from),
                );
            }
            if !other.1.is_empty() {
                fail(
                    other.0,
                    format!(
                        "does not apply to from: {}, which takes `{}`",
                        import.from, needs.0
                    ),
                );
            }
            if import.r#ref.is_empty() {
                fail("ref", "missing required field".into());
                continue;
            }

            let named = self.named(&import.r#ref);
            if import.from == IMPORT_FROM_OUTPUT {
                let Some(source) = self.infrastructure(&import.r#ref) else {
                    fail(
                        "ref",
                        if named.is_empty() {
                            format!(
                                "no Infrastructure document named {:?} is loaded",
                                import.r#ref
                            )
                        } else {
                            format!(
                                "{:?} is a ResourceSet, and only an Infrastructure document \
                                 declares outputs",
                                import.r#ref
                            )
                        },
                    );
                    continue;
                };
                if !import.output.is_empty() && source.output(&import.output).is_none() {
                    fail(
                        "output",
                        format!(
                            "Infrastructure {:?} declares no output {:?}",
                            import.r#ref, import.output
                        ),
                    );
                }
                if doc.kind() == Kind::Infrastructure && doc.name() == import.r#ref {
                    fail("ref", "a document cannot import from itself".into());
                }
                continue;
            }
            match named.as_slice() {
                [] => fail(
                    "ref",
                    format!("no document named {:?} is loaded", import.r#ref),
                ),
                [source] => {
                    if source.kind() == doc.kind() && source.name() == doc.name() {
                        fail("ref", "a document cannot import from itself".into());
                    }
                }
                _ => fail(
                    "ref",
                    format!(
                        "both an Infrastructure and a ResourceSet document are named {:?}, so \
                         which one's artifact is meant cannot be told; rename one of them",
                        import.r#ref
                    ),
                ),
            }
        }
    }

    /// What `doc` cannot be applied before: the documents it imports from,
    /// the Infrastructure document its host comes from, and the one that
    /// makes the cluster its endpoint names.
    pub fn needs(&self, doc: &Document) -> Vec<&Document> {
        let mut found: Vec<Option<&Document>> = Vec::new();
        if let Some(endpoint) = doc
            .endpoint()
            .filter(|e| e.from == ENDPOINT_FROM_INFRASTRUCTURE)
        {
            found.push(
                self.documents
                    .iter()
                    .find(|d| d.kind() == Kind::Infrastructure && d.name() == endpoint.r#ref),
            );
        }
        if let Document::ResourceSet(rs) = doc {
            if let Some(th) = &rs.spec.target_host {
                if th.from == TARGET_HOST_FROM_INFRASTRUCTURE {
                    found.push(
                        self.documents
                            .iter()
                            .find(|d| d.kind() == Kind::Infrastructure && d.name() == th.r#ref),
                    );
                }
            }
        }
        for import in doc.imports() {
            found.push(self.import_source(import));
        }
        // A resource that depends on one of another document waits on that
        // document; a document a resource of another one notifies waits on
        // that one, so the notifier has changed before the action runs.
        for r in doc.resources() {
            for dep in r.depends_on.iter().filter(|d| d.crosses()) {
                found.push(self.edge_document(&dep.document));
            }
        }
        for other in &self.documents {
            let notifies_doc = other.resources().iter().any(|r| {
                r.notifies
                    .iter()
                    .any(|n| n.crosses() && n.document == doc.name())
            });
            let is_doc = other.kind() == doc.kind() && other.name() == doc.name();
            if notifies_doc && !is_doc && self.named(doc.name()).len() == 1 {
                found.push(Some(other));
            }
        }
        let mut needs: Vec<&Document> = Vec::new();
        for source in found.into_iter().flatten() {
            let same = |d: &&Document| d.kind() == source.kind() && d.name() == source.name();
            if !needs.iter().any(same) {
                needs.push(source);
            }
        }
        needs
    }

    /// The one document a `document:` entry names, when exactly one has the
    /// name.
    pub fn edge_document(&self, name: &str) -> Option<&Document> {
        match self.named(name).as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    /// Checks each `dependsOn` and `notifies` entry that names another
    /// document: that exactly one document has the name and that it
    /// declares the resource.
    fn validate_document_edges(&self, doc: &Document, errs: &mut ErrorList) {
        for (i, r) in doc.resources().iter().enumerate() {
            let deps = r
                .depends_on
                .iter()
                .enumerate()
                .filter(|(_, d)| d.crosses())
                .map(|(j, d)| ("dependsOn", j, &d.document, &d.resource, &d.pos));
            let notifies = r
                .notifies
                .iter()
                .enumerate()
                .filter(|(_, n)| n.crosses())
                .map(|(j, n)| ("notifies", j, &n.document, &n.resource, &n.pos));
            for (field, j, named, resource, pos) in deps.chain(notifies) {
                if named == doc.name() || resource.is_empty() {
                    // Said by the document's own checks.
                    continue;
                }
                let path = format!("spec.resources[{i}].{field}[{j}]");
                match self.named(named).as_slice() {
                    [] => errs.push(Error::new(
                        pos.clone(),
                        format!("{path}.document"),
                        format!("no document named {named:?} is loaded"),
                    )),
                    [other] => {
                        if !other.resources().iter().any(|o| o.id == *resource)
                            && !repeated_gives(other.resources(), resource)
                        {
                            errs.push(Error::new(
                                pos.clone(),
                                format!("{path}.resource"),
                                format!(
                                    "{} {named:?} declares no resource {resource:?}",
                                    other.kind()
                                ),
                            ));
                        }
                    }
                    _ => errs.push(Error::new(
                        pos.clone(),
                        format!("{path}.document"),
                        format!(
                            "both an Infrastructure and a ResourceSet document are named \
                             {named:?}, so which one is meant cannot be told; rename one of \
                             them"
                        ),
                    )),
                }
            }
        }
    }

    /// Refuses documents that wait on each other, which no order of
    /// applying can satisfy.
    fn validate_no_cycle(&self, errs: &mut ErrorList) {
        // 0 unvisited, 1 on the current path, 2 done.
        let mut state = vec![0u8; self.documents.len()];
        let index_of = |doc: &Document| {
            self.documents
                .iter()
                .position(|d| d.kind() == doc.kind() && d.name() == doc.name())
        };
        fn visit<'a>(
            bundle: &'a Bundle,
            at: usize,
            state: &mut [u8],
            path: &mut Vec<usize>,
            index_of: &dyn Fn(&Document) -> Option<usize>,
        ) -> Option<Vec<usize>> {
            state[at] = 1;
            path.push(at);
            for need in bundle.needs(&bundle.documents[at]) {
                let Some(next) = index_of(need) else { continue };
                match state[next] {
                    1 => {
                        let start = path.iter().position(|p| *p == next).unwrap_or(0);
                        let mut cycle = path[start..].to_vec();
                        cycle.push(next);
                        return Some(cycle);
                    }
                    0 => {
                        if let Some(cycle) = visit(bundle, next, state, path, index_of) {
                            return Some(cycle);
                        }
                    }
                    _ => {}
                }
            }
            path.pop();
            state[at] = 2;
            None
        }
        for start in 0..self.documents.len() {
            if state[start] != 0 {
                continue;
            }
            let mut path = Vec::new();
            if let Some(cycle) = visit(self, start, &mut state, &mut path, &index_of) {
                let names: Vec<String> = cycle
                    .iter()
                    .map(|i| {
                        let doc = &self.documents[*i];
                        format!("{} {:?}", doc.kind(), doc.name())
                    })
                    .collect();
                let first = &self.documents[cycle[0]];
                errs.push(Error::new(
                    first.position().clone(),
                    "spec",
                    format!(
                        "these documents wait on each other, so none of them can be applied \
                         first: {}. A document waits on the one its targetHost comes from, \
                         on every one it imports from, on every one a resource dependsOn \
                         with `document:`, and on every one that notifies one of its \
                         resources with `document:`",
                        names.join(" needs ")
                    ),
                ));
                return;
            }
        }
    }

    /// Checks a ResourceSet's binding to the node it configures, including the
    /// lookup into a sibling Infrastructure document.
    /// A cluster endpoint with `from: infrastructure` names an Infrastructure
    /// document of the bundle and a `kubernetesCluster` in it.
    fn validate_cluster_endpoint(&self, doc: &Document, errs: &mut ErrorList) {
        let Some(endpoint) = doc
            .endpoint()
            .filter(|e| e.from == ENDPOINT_FROM_INFRASTRUCTURE && !e.r#ref.is_empty())
        else {
            return;
        };
        let fail = |path: &str, msg: String| Error::new(endpoint.pos.clone(), path, msg);
        if endpoint.r#ref == doc.name() {
            errs.push(fail(
                "spec.endpoint.ref",
                "a document cannot be applied to a cluster it makes itself; put the \
                 cluster in its own Infrastructure document"
                    .to_owned(),
            ));
            return;
        }
        let Some(infra) = self.infrastructure(&endpoint.r#ref) else {
            errs.push(fail(
                "spec.endpoint.ref",
                format!(
                    "no Infrastructure document named {:?} is loaded",
                    endpoint.r#ref
                ),
            ));
            return;
        };
        if endpoint.cluster.is_empty() {
            return;
        }
        match infra
            .spec
            .resources
            .iter()
            .find(|r| r.id == endpoint.cluster)
        {
            Some(r) if r.r#type == "kubernetesCluster" => {}
            Some(r) => errs.push(fail(
                "spec.endpoint.cluster",
                format!(
                    "{:?} of Infrastructure {:?} is a {}, not a kubernetesCluster",
                    endpoint.cluster, endpoint.r#ref, r.r#type
                ),
            )),
            None => errs.push(fail(
                "spec.endpoint.cluster",
                format!(
                    "Infrastructure {:?} declares no resource {:?}",
                    endpoint.r#ref, endpoint.cluster
                ),
            )),
        }
    }

    fn validate_target_host(&self, rs: &ResourceSet, errs: &mut ErrorList) {
        let Some(th) = &rs.spec.target_host else {
            return;
        };
        let mut fail = |path: &str, msg: String| errs.push(Error::new(th.pos.clone(), path, msg));
        match th.from.as_str() {
            "" => fail("spec.targetHost.from", "missing required field".into()),
            TARGET_HOST_FROM_INLINE => {
                if th.host.is_empty() {
                    fail("spec.targetHost.host", "missing required field for from: inline".into());
                } else if !meridian_expr::has_interpolation(&th.host) {
                    // A host is handed to ssh, an inventory, a manifest: it
                    // has to be a name, and nothing a tool reads as more.
                    // One an interpolation places is checked once placed.
                    if let Err(why) = meridian_value::host::check(&th.host) {
                        fail("spec.targetHost.host", why);
                    }
                }
            }
            TARGET_HOST_FROM_INFRASTRUCTURE => {
                if th.r#ref.is_empty() {
                    fail("spec.targetHost.ref", "missing required field for from: infrastructure".into());
                }
                if th.output.is_empty() {
                    fail("spec.targetHost.output", "missing required field for from: infrastructure".into());
                }
                if th.r#ref.is_empty() || th.output.is_empty() {
                    return;
                }
                if let Err(e) = self.lookup_target_host(th) {
                    errs.push(e);
                }
            }
            other => fail(
                "spec.targetHost.from",
                format!(
                    "unknown source {other:?} (expected {TARGET_HOST_FROM_INFRASTRUCTURE:?} or {TARGET_HOST_FROM_INLINE:?})"
                ),
            ),
        }
        validate_host_credential(rs, th, errs);
    }

    fn lookup_target_host(&self, th: &TargetHost) -> Result<(&Infrastructure, &Output), Error> {
        let Some(infra) = self.infrastructure(&th.r#ref) else {
            return Err(Error::new(
                th.pos.clone(),
                "spec.targetHost.ref",
                format!("no Infrastructure document named {:?} is loaded", th.r#ref),
            ));
        };
        let Some(output) = infra.output(&th.output) else {
            return Err(Error::new(
                th.pos.clone(),
                "spec.targetHost.output",
                format!(
                    "Infrastructure {:?} declares no output {:?}",
                    th.r#ref, th.output
                ),
            ));
        };
        Ok((infra, output))
    }

    /// The Infrastructure document and output a ResourceSet's `targetHost`
    /// refers to.
    pub fn resolve_target_host(
        &self,
        rs: &ResourceSet,
    ) -> Result<(&Infrastructure, &Output), Error> {
        match &rs.spec.target_host {
            Some(th) if th.from == TARGET_HOST_FROM_INFRASTRUCTURE => self.lookup_target_host(th),
            _ => Err(Error::new(
                rs.pos.clone(),
                "spec.targetHost",
                format!(
                    "ResourceSet {:?} does not reference an Infrastructure document",
                    rs.metadata.name
                ),
            )),
        }
    }
}

/// Whether `name` can be a tool's variable: a letter or an underscore, then
/// letters, digits and underscores.
fn is_variable_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// The longest `metadata.name` accepted: it becomes one path segment, and
/// every common file system takes 255 bytes in one.
pub const MAX_DOCUMENT_NAME: usize = 128;

/// Whether `name` can be `metadata.name`: one path segment that stays where
/// it is put. Letters, digits, `.`, `_` and `-`, starting with a letter or a
/// digit, at most [`MAX_DOCUMENT_NAME`] bytes. The name becomes a directory
/// under `--out` and under the state directory, so `/`, `\`, `..`, a leading
/// `.` and anything a shell or a tool would read specially are all refused.
pub fn is_document_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphanumeric())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        && name.len() <= MAX_DOCUMENT_NAME
}

/// Whether `name` can name an endpoint or a group of an inventory.
pub(crate) fn document_name_ok(name: &str) -> bool {
    is_document_name(name)
}

/// Whether `doc` is an instance (decision 0108) whose name is its
/// document's and its endpoint's, joined by `@`, within the length a
/// document's name takes.
fn is_instance_name(doc: &Document) -> bool {
    crate::inventory::instance_of(doc).is_some_and(|i| {
        doc.name().len() <= MAX_DOCUMENT_NAME
            && is_document_name(&i.document)
            && is_document_name(&i.endpoint)
    })
}

/// Whether `name` can name what a run writes under the output and state
/// directories: a document's name, or an instance's,
/// `<document>@<endpoint>`, both parts document names (decision 0108).
pub fn is_run_name(name: &str) -> bool {
    match name.split_once(crate::inventory::INSTANCE_SEPARATOR) {
        None => is_document_name(name),
        Some((doc, endpoint)) => {
            name.len() <= MAX_DOCUMENT_NAME && is_document_name(doc) && is_document_name(endpoint)
        }
    }
}

fn validate_document(doc: &Document, errs: &mut ErrorList) {
    let pos = doc.position();
    let mut fail =
        |pos: &Position, path: String, msg: String| errs.push(Error::new(pos.clone(), path, msg));

    if doc.name().is_empty() {
        fail(pos, "metadata.name".into(), "missing required field".into());
    } else if !is_document_name(doc.name()) && !is_instance_name(doc) {
        fail(
            pos,
            "metadata.name".into(),
            format!(
                "{:?} cannot name a document: it becomes a directory under the output and \
                 state directories, so it must start with a letter or a digit, hold only \
                 letters, digits, `.`, `_` and `-`, and be at most {MAX_DOCUMENT_NAME} \
                 characters",
                doc.name()
            ),
        );
    }
    if doc.target().is_empty() {
        fail(pos, "spec.target".into(), "missing required field".into());
    }
    if doc.resources().is_empty() {
        fail(
            pos,
            "spec.resources".into(),
            "at least one resource is required".into(),
        );
    }
    check_resources(doc, errs);
    crate::composites::check_uses(doc, errs);
    let mut fail =
        |pos: &Position, path: String, msg: String| errs.push(Error::new(pos.clone(), path, msg));

    if let Document::Infrastructure(infra) = doc {
        let mut names: HashMap<&str, &Position> = HashMap::with_capacity(infra.spec.outputs.len());
        for (i, o) in infra.spec.outputs.iter().enumerate() {
            let p = format!("spec.outputs[{i}]");
            if o.name.is_empty() {
                fail(&o.pos, format!("{p}.name"), "missing required field".into());
            } else if let Some(first) = names.get(o.name.as_str()) {
                fail(
                    &o.pos,
                    format!("{p}.name"),
                    format!(
                        "duplicate output name {:?} (first declared at {first})",
                        o.name
                    ),
                );
            } else {
                names.insert(&o.name, &o.pos);
            }
        }
    }

    validate_credentials(doc, &mut fail);
    validate_endpoint(doc, errs);
    crate::resolve::check(doc, errs);
}

/// The checks of a document's resources: ids, types and the edges between
/// them. A composite's resources are checked the same (issue 448 part 5).
pub(crate) fn check_resources(doc: &Document, errs: &mut ErrorList) {
    let mut fail =
        |pos: &Position, path: String, msg: String| errs.push(Error::new(pos.clone(), path, msg));
    let resources = doc.resources();

    let mut declared: HashMap<&str, &Position> = HashMap::with_capacity(resources.len());
    let mut inner_ids: Vec<String> = Vec::new();
    let instances: std::collections::HashSet<&str> = resources
        .iter()
        .filter(|r| !r.composite.is_empty())
        .map(|r| r.id.as_str())
        .collect();
    for (i, r) in resources.iter().enumerate() {
        let path = format!("spec.resources[{i}]");
        if !r.include.is_empty() {
            let given: Vec<&str> = [
                ("id", !r.id.is_empty()),
                ("type", !r.r#type.is_empty()),
                ("composite", !r.composite.is_empty()),
                ("with", r.with.is_some()),
                ("state", !r.state.is_empty()),
                ("params", !r.params.is_empty()),
                ("dependsOn", !r.depends_on.is_empty()),
                ("notifies", !r.notifies.is_empty()),
                ("forEach", !r.for_each.is_empty()),
                ("when", !r.when.is_empty()),
                ("runtimeWhen", !r.runtime_when.is_empty()),
                ("adopt", !r.adopt.is_empty()),
            ]
            .into_iter()
            .filter_map(|(name, set)| set.then_some(name))
            .collect();
            if !given.is_empty() {
                fail(
                    &r.pos,
                    format!("{path}.include"),
                    format!(
                        "an include entry has no other field; the resources it gives carry \
                         their own. Remove: {}",
                        given.join(", ")
                    ),
                );
            }
            continue;
        }
        if r.id.is_empty() {
            fail(
                &r.pos,
                format!("{path}.id"),
                "missing required field".into(),
            );
        } else if let Some(first) = declared.get(r.id.as_str()) {
            fail(
                &r.pos,
                format!("{path}.id"),
                format!(
                    "duplicate resource id {:?} (first declared at {first})",
                    r.id
                ),
            );
        } else {
            declared.insert(&r.id, &r.pos);
        }
        // An instance of a composite declares its resources too, as
        // `<instance>_<id>`; one repeated by forEach is known once resolved.
        if let Some(c) = doc.composites().get(&r.composite) {
            if r.for_each.is_empty() {
                for inner in c.resources.iter().filter(|i| i.for_each.is_empty()) {
                    inner_ids.push(format!("{}_{}", r.id, inner.id));
                }
            }
        }
        if r.r#type.is_empty() && r.composite.is_empty() {
            fail(
                &r.pos,
                format!("{path}.type"),
                "missing required field".into(),
            );
        }
        if !r.adopt.is_empty() && r.state == "absent" {
            fail(
                &r.pos,
                format!("{path}.adopt"),
                format!(
                    "resource {:?} adopts a thing and asks for it to be absent: adopting \
                     takes it under management, absent deletes it. Remove one of the two",
                    r.id
                ),
            );
        }
    }

    let inner: std::collections::HashSet<&str> = inner_ids.iter().map(String::as_str).collect();
    let known = |id: &str| declared.contains_key(id) || inner.contains(id);
    for (i, r) in resources.iter().enumerate() {
        let path = format!("spec.resources[{i}]");
        for (j, dep) in r.depends_on.iter().enumerate() {
            let p = format!("{path}.dependsOn[{j}]");
            check_if_missing(&dep.if_missing, &dep.pos, &p, &mut fail);
            if dep.resource.is_empty() {
                fail(
                    &dep.pos,
                    format!("{p}.resource"),
                    "missing required field".into(),
                );
            } else if dep.crosses() {
                check_document_ref(doc, &dep.document, &dep.pos, &p, &mut fail);
            } else if dep.resource == r.id {
                fail(
                    &dep.pos,
                    format!("{p}.resource"),
                    format!("resource {:?} cannot depend on itself", r.id),
                );
            } else if !known(dep.resource.as_str()) && !repeated_gives(resources, &dep.resource) {
                fail(
                    &dep.pos,
                    format!("{p}.resource"),
                    format!(
                        "resource {:?} depends on unknown resource {:?}",
                        r.id, dep.resource
                    ),
                );
            }
        }
        for (j, n) in r.notifies.iter().enumerate() {
            let p = format!("{path}.notifies[{j}]");
            check_if_missing(&n.if_missing, &n.pos, &p, &mut fail);
            if !n.on.is_empty() && n.on != NOTIFY_ON_CHANGED {
                fail(
                    &n.pos,
                    format!("{p}.on"),
                    format!(
                        "unknown event {:?} (expected {NOTIFY_ON_CHANGED:?}, which is also \
                         what leaving `on` out means: a notify fires when the resource \
                         really changes, and no target can fire one on anything else)",
                        n.on
                    ),
                );
            }
            if n.action.is_empty() {
                fail(
                    &n.pos,
                    format!("{p}.action"),
                    "missing required field".into(),
                );
            }
            if n.resource.is_empty() {
                fail(
                    &n.pos,
                    format!("{p}.resource"),
                    "missing required field".into(),
                );
            } else if n.crosses() {
                check_document_ref(doc, &n.document, &n.pos, &p, &mut fail);
            } else if n.resource == r.id {
                fail(
                    &n.pos,
                    format!("{p}.resource"),
                    format!("resource {:?} cannot notify itself", r.id),
                );
            } else if instances.contains(n.resource.as_str()) {
                fail(
                    &n.pos,
                    format!("{p}.resource"),
                    format!(
                        "resource {:?} notifies {:?}, an instance of a composite: notify one of \
                         its resources, as {}_<id>",
                        r.id, n.resource, n.resource
                    ),
                );
            } else if !known(n.resource.as_str()) && !repeated_gives(resources, &n.resource) {
                fail(
                    &n.pos,
                    format!("{p}.resource"),
                    format!(
                        "resource {:?} notifies unknown resource {:?}",
                        r.id, n.resource
                    ),
                );
            }
        }
    }

    if let Some((at, cycle)) = dependency_cycle(resources) {
        fail(
            &resources[at].pos,
            format!("spec.resources[{at}].dependsOn"),
            format!(
                "dependency cycle among {} resources: {}",
                cycle.len() - 1,
                cycle.join(" -> ")
            ),
        );
    }
}

/// What is wrong with `spec.endpoint`, if the document has one: its type,
/// the credential it names, and that the credential is of a type that
/// reaches that kind of place.
fn validate_endpoint(doc: &Document, errs: &mut ErrorList) {
    let Some(endpoint) = doc.endpoint() else {
        return;
    };
    let mut fail = |path: &str, msg: String| errs.push(Error::new(endpoint.pos.clone(), path, msg));
    let takes = match endpoint.r#type.as_str() {
        "" => {
            fail("spec.endpoint.type", "missing required field".into());
            return;
        }
        "host" => {
            fail(
                "spec.endpoint.type",
                "a host is named in spec.targetHost, with its credential as \
                 targetHost.credential; endpoint is for a cloud, a cluster or an \
                 on-premises server"
                    .into(),
            );
            return;
        }
        other => match endpoint_credential_types(other) {
            Some(takes) => takes,
            None => {
                fail(
                    "spec.endpoint.type",
                    format!(
                        "unknown endpoint type {other:?} (expected {})",
                        match ENDPOINT_TYPES.split_last() {
                            Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
                            None => String::new(),
                        }
                    ),
                );
                return;
            }
        },
    };
    let from_infrastructure = match endpoint.from.as_str() {
        "" => {
            for (field, value) in [("ref", &endpoint.r#ref), ("cluster", &endpoint.cluster)] {
                if !value.is_empty() {
                    fail(
                        &format!("spec.endpoint.{field}"),
                        format!("{field} is read only with from: {ENDPOINT_FROM_INFRASTRUCTURE}"),
                    );
                    return;
                }
            }
            false
        }
        ENDPOINT_FROM_INFRASTRUCTURE if endpoint.r#type == ENDPOINT_TYPE_CLUSTER => {
            for (field, value, what) in [
                (
                    "ref",
                    &endpoint.r#ref,
                    "the Infrastructure document that makes the cluster",
                ),
                (
                    "cluster",
                    &endpoint.cluster,
                    "the id of its kubernetesCluster",
                ),
            ] {
                if value.is_empty() {
                    fail(
                        &format!("spec.endpoint.{field}"),
                        format!(
                            "missing required field for from: {ENDPOINT_FROM_INFRASTRUCTURE}: \
                             {what}"
                        ),
                    );
                    return;
                }
            }
            true
        }
        ENDPOINT_FROM_INFRASTRUCTURE => {
            fail(
                "spec.endpoint.from",
                format!(
                    "from: {ENDPOINT_FROM_INFRASTRUCTURE} is for a cluster another document \
                     makes; a {} is not one",
                    endpoint.r#type
                ),
            );
            return;
        }
        other => {
            fail(
                "spec.endpoint.from",
                format!("unknown source {other:?} (expected {ENDPOINT_FROM_INFRASTRUCTURE:?})"),
            );
            return;
        }
    };
    let takes = if from_infrastructure {
        CLOUD_CREDENTIAL_TYPES
    } else {
        takes
    };
    if endpoint_takes_server(&endpoint.r#type) {
        if endpoint.server.is_empty() {
            fail(
                "spec.endpoint.server",
                format!(
                    "missing required field: the address of the {}, such as \
                     vcenter.example.com",
                    endpoint.r#type
                ),
            );
            return;
        }
        if meridian_expr::has_interpolation(&endpoint.server) {
            fail(
                "spec.endpoint.server",
                "a server is named as written, so that where the document is applied \
                 can be read off it; it is not interpolated"
                    .into(),
            );
            return;
        }
        if endpoint
            .server
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
            || endpoint.server.contains("://")
        {
            fail(
                "spec.endpoint.server",
                format!(
                    "{:?} is not a server address: give a host name or an IP address, \
                     optionally with :port, and no scheme",
                    endpoint.server
                ),
            );
            return;
        }
    } else if !endpoint.server.is_empty() {
        fail(
            "spec.endpoint.server",
            format!(
                "a {} is located by its credential and takes no server; server is for an \
                 on-premises endpoint ({})",
                endpoint.r#type,
                ENDPOINT_TYPES
                    .iter()
                    .copied()
                    .filter(|t| endpoint_takes_server(t))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        return;
    }
    if endpoint.credential.is_empty() {
        fail(
            "spec.endpoint.credential",
            format!(
                "missing required field: the credential the {} is reached as, one of \
                 spec.credentials",
                endpoint.r#type
            ),
        );
        return;
    }
    if meridian_expr::has_interpolation(&endpoint.credential) {
        fail(
            "spec.endpoint.credential",
            "a credential is named as written, so that which identity reaches the \
             endpoint can be read off the document; it is not interpolated"
                .into(),
        );
        return;
    }
    if doc
        .as_resource_set()
        .and_then(|d| d.spec.target_host.as_ref())
        .is_some_and(|th| !th.credential.is_empty())
    {
        fail(
            "spec.endpoint.credential",
            "the document already names a credential for its host in \
             spec.targetHost.credential; a document is applied as one identity"
                .into(),
        );
        return;
    }
    let Some(credential) = doc
        .credentials()
        .iter()
        .find(|c| c.name == endpoint.credential)
    else {
        let declared: Vec<&str> = doc.credentials().iter().map(|c| c.name.as_str()).collect();
        fail(
            "spec.endpoint.credential",
            format!(
                "no credential named {:?} is declared in spec.credentials{}",
                endpoint.credential,
                if declared.is_empty() {
                    String::new()
                } else {
                    format!(" (declared: {})", declared.join(", "))
                }
            ),
        );
        return;
    };
    if !takes.contains(&credential.r#type.as_str()) && credential.kind().is_some() {
        fail(
            "spec.endpoint.credential",
            format!(
                "a {}{} takes {} credential; {:?} is {}",
                endpoint.r#type,
                if from_infrastructure {
                    " from infrastructure"
                } else {
                    ""
                },
                describe_types(takes),
                credential.name,
                credential.r#type
            ),
        );
    }
}

/// What is wrong with the credential a `targetHost` names, if it names one.
fn validate_host_credential(rs: &ResourceSet, th: &TargetHost, errs: &mut ErrorList) {
    if th.credential.is_empty() {
        return;
    }
    let mut fail = |path: &str, msg: String| errs.push(Error::new(th.pos.clone(), path, msg));
    if meridian_expr::has_interpolation(&th.credential) {
        fail(
            "spec.targetHost.credential",
            "a credential is named as written, so that which identity reaches the \
             host can be read off the document; it is not interpolated"
                .into(),
        );
        return;
    }
    let Some(credential) = rs.spec.credentials.iter().find(|c| c.name == th.credential) else {
        let declared: Vec<&str> = rs
            .spec
            .credentials
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        fail(
            "spec.targetHost.credential",
            format!(
                "no credential named {:?} is declared in spec.credentials{}",
                th.credential,
                if declared.is_empty() {
                    String::new()
                } else {
                    format!(" (declared: {})", declared.join(", "))
                }
            ),
        );
        return;
    };
    if !HOST_CREDENTIAL_TYPES.contains(&credential.r#type.as_str()) && credential.kind().is_some() {
        fail(
            "spec.targetHost.credential",
            format!(
                "a host takes {} credential; {:?} is {}",
                describe_types(HOST_CREDENTIAL_TYPES),
                credential.name,
                credential.r#type
            ),
        );
    }
}

/// The credential types a host is reached with.
pub const HOST_CREDENTIAL_TYPES: &[&str] = &["ssh", "usernamePassword"];

/// The credential types a cloud endpoint is reached with.
pub const CLOUD_CREDENTIAL_TYPES: &[&str] = &["aws", "azure", "gcp"];

/// The credential types a cluster endpoint is reached with.
pub const CLUSTER_CREDENTIAL_TYPES: &[&str] = &["kubeconfig"];

/// The credential types a vCenter Server is reached with: the vSphere
/// provider logs in with a user and a password only (decision 0078).
pub const VCENTER_CREDENTIAL_TYPES: &[&str] = &["usernamePassword"];

/// The credential types a Hyper-V host is reached with: a Windows login,
/// or a client certificate over WinRM (decision 0078).
pub const HYPERV_CREDENTIAL_TYPES: &[&str] = &["certificate", "usernamePassword"];

/// The endpoint types `spec.endpoint.type` takes, in the order they are
/// listed to a reader.
pub const ENDPOINT_TYPES: &[&str] = &[
    ENDPOINT_TYPE_CLOUD,
    ENDPOINT_TYPE_CLUSTER,
    ENDPOINT_TYPE_HYPERV,
    ENDPOINT_TYPE_VCENTER,
];

/// The credential types an endpoint of `endpoint_type` is reached with, or
/// `None` for a type the language does not have.
pub fn endpoint_credential_types(endpoint_type: &str) -> Option<&'static [&'static str]> {
    match endpoint_type {
        ENDPOINT_TYPE_CLOUD => Some(CLOUD_CREDENTIAL_TYPES),
        ENDPOINT_TYPE_CLUSTER => Some(CLUSTER_CREDENTIAL_TYPES),
        ENDPOINT_TYPE_HYPERV => Some(HYPERV_CREDENTIAL_TYPES),
        ENDPOINT_TYPE_VCENTER => Some(VCENTER_CREDENTIAL_TYPES),
        _ => None,
    }
}

/// Whether an endpoint of `endpoint_type` is on the premises, and so is
/// named by `endpoint.server`. A cloud or a cluster is located by its
/// credential and takes no server.
pub fn endpoint_takes_server(endpoint_type: &str) -> bool {
    matches!(endpoint_type, ENDPOINT_TYPE_HYPERV | ENDPOINT_TYPE_VCENTER)
}

/// Credential types as a sentence names them: `an ssh or usernamePassword`.
fn describe_types(types: &[&str]) -> String {
    let list = match types {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [all @ .., last] => format!("{} or {last}", all.join(", ")),
    };
    format!("{} {list}", article(types.first().copied().unwrap_or("")))
}

/// `an` or `a`, by how a type's name is said: `an aws`, `an ssh`, `a
/// usernamePassword`.
fn article(name: &str) -> &'static str {
    let mut letters = name.chars();
    match (letters.next(), letters.next()) {
        (Some('a' | 'e' | 'i' | 'o'), _) => "an",
        (Some('s'), Some(next)) if !"aeiouy".contains(next) => "an",
        _ => "a",
    }
}

/// The secret a field of a credential reads, when the field is exactly
/// `${{ secret.<name> }}` and nothing more.
pub fn secret_reference(text: &str) -> Option<&str> {
    let inner = text.trim().strip_prefix("${{")?.strip_suffix("}}")?.trim();
    let name = inner.strip_prefix("secret.")?;
    is_variable_name(name).then_some(name)
}

/// What is wrong with each entry of `spec.credentials`: the structure of a
/// declaration, which is settled by its type. What an interpolation in a
/// plain field reads is checked with the rest of the document's text.
fn validate_credentials(doc: &Document, fail: &mut impl FnMut(&Position, String, String)) {
    let types: Vec<&str> = meridian_secret::credential_types()
        .iter()
        .map(|t| t.name)
        .collect();
    let declared_secrets: Vec<&str> = doc.secrets().iter().map(|s| s.name.as_str()).collect();
    let mut seen: HashMap<&str, &Position> = HashMap::new();
    for (i, credential) in doc.credentials().iter().enumerate() {
        let path = format!("spec.credentials[{i}]");
        let pos = &credential.pos;
        if credential.name.is_empty() {
            fail(
                pos,
                format!("{path}.name"),
                "a credential needs a name; it is used by that name".into(),
            );
        } else if !is_variable_name(&credential.name) {
            fail(
                pos,
                format!("{path}.name"),
                format!(
                    "{:?} is not a usable name: a credential is used by name, so its name is \
                     a letter or an underscore, then letters, digits and underscores",
                    credential.name
                ),
            );
        } else if let Some(first) = seen.get(credential.name.as_str()) {
            fail(
                pos,
                format!("{path}.name"),
                format!(
                    "the credential {:?} is declared twice (first at {first})",
                    credential.name
                ),
            );
        } else {
            seen.insert(&credential.name, pos);
        }
        if !credential.from.is_empty() && !credential.is_ambient() {
            fail(
                pos,
                format!("{path}.from"),
                format!(
                    "from is {CREDENTIAL_FROM_AMBIENT}, or left out: ambient means the tool \
                     finds the credential for itself, as it does when none is named"
                ),
            );
        }
        let Some(kind) = credential.kind() else {
            let why = if credential.r#type.is_empty() {
                format!("a credential needs a type: one of {}", types.join(", "))
            } else {
                format!(
                    "{:?} is not a credential type this version has; type is one of {}",
                    credential.r#type,
                    types.join(", ")
                )
            };
            fail(pos, format!("{path}.type"), why);
            continue;
        };
        for (field, value) in &credential.fields {
            let at = format!("{path}.{field}");
            if !kind.has(field) {
                fail(
                    pos,
                    at,
                    format!(
                        "{field} is not a field of {} {} credential; its fields are {}",
                        describe_types(&[kind.name])
                            .split(' ')
                            .next()
                            .unwrap_or("a"),
                        kind.name,
                        kind.fields().join(", ")
                    ),
                );
            } else if kind.is_secret(field) {
                match value {
                    Value::String(text) => match secret_reference(text) {
                        Some(name) if declared_secrets.contains(&name) => {}
                        Some(name) => fail(
                            pos,
                            at,
                            format!(
                                "{field} reads secret.{name}, which spec.secrets does not \
                                 declare{}",
                                if declared_secrets.is_empty() {
                                    String::new()
                                } else {
                                    format!(" (declared: {})", declared_secrets.join(", "))
                                }
                            ),
                        ),
                        None if meridian_expr::has_interpolation(text) => fail(
                            pos,
                            at,
                            format!(
                                "{field} is one declared secret, read as it is: \
                                 ${{{{ secret.<name> }}}} and nothing more, so that the whole \
                                 of it is protected"
                            ),
                        ),
                        None => fail(
                            pos,
                            at,
                            format!(
                                "a {field} is written in the document; declare a secret and \
                                 read it with ${{{{ secret.<name> }}}}"
                            ),
                        ),
                    },
                    _ => fail(
                        pos,
                        at,
                        format!(
                            "a {field} is written in the document; declare a secret and read \
                             it with ${{{{ secret.<name> }}}}"
                        ),
                    ),
                }
            } else if kind.is_flag(field) {
                if !matches!(value, Value::Bool(_)) {
                    fail(pos, at, format!("{field} is true or false"));
                }
            } else if !matches!(value, Value::String(_)) {
                fail(
                    pos,
                    at,
                    format!("{field} is text, found {}", value.describe()),
                );
            }
        }
        if let Some(field) = kind.unallowed_password(
            |field| credential.fields.contains_key(field),
            matches!(
                credential.fields.get(meridian_secret::ALLOW_PASSWORD),
                Some(Value::Bool(true))
            ),
        ) {
            fail(
                pos,
                format!("{path}.{field}"),
                meridian_secret::password_refusal(&credential.name, kind.name, field),
            );
        }
        if !credential.is_ambient() && !kind.complete(|field| credential.fields.contains_key(field))
        {
            fail(
                pos,
                path.clone(),
                format!(
                    "{} {} credential needs {}; or from: {CREDENTIAL_FROM_AMBIENT}, for one \
                     the tool finds itself",
                    describe_types(&[kind.name])
                        .split(' ')
                        .next()
                        .unwrap_or("a"),
                    kind.name,
                    kind.needs()
                ),
            );
        }
    }
}

/// What is wrong with an entry's `document:` on its own: a document cannot
/// name itself that way, and the name must be one a document can have.
/// Whether the document is loaded is a question for the bundle.
fn check_document_ref(
    doc: &Document,
    named: &str,
    pos: &Position,
    path: &str,
    fail: &mut impl FnMut(&Position, String, String),
) {
    if named == doc.name() {
        fail(
            pos,
            format!("{path}.document"),
            format!(
                "{named:?} is this document; leave `document` out to name a resource of \
                 this document"
            ),
        );
    } else if !is_document_name(named) {
        fail(
            pos,
            format!("{path}.document"),
            format!("{named:?} cannot name a document"),
        );
    }
}

fn check_if_missing(
    policy: &IfMissing,
    pos: &Position,
    path: &str,
    fail: &mut impl FnMut(&Position, String, String),
) {
    if let IfMissing::Unknown(v) = policy {
        fail(
            pos,
            format!("{path}.ifMissing"),
            format!("unknown policy {v:?} (expected \"error\" or \"skip\")"),
        );
    }
}

/// Finds one dependency cycle among a document's resources: the index of the
/// resource it is reported at, and the ids along it, closing on the id it
/// opened with and read in apply order (each resource is waited for by the
/// next).
///
/// Only `dependsOn` counts. A notify is a deferred trigger, not an ordering
/// constraint, and a notification loop is legal. Every resource is
/// considered, whatever its `when` says: an order that only works while one
/// condition happens to be false is still a mistake in the document.
///
/// The walk follows declaration order, so the same document always reports
/// the same cycle, and it keeps its own stack, because a chain of
/// dependencies can be as long as the document.
fn dependency_cycle(resources: &[Resource]) -> Option<(usize, Vec<String>)> {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Unvisited,
        OnPath,
        Done,
    }
    let mut by_id: HashMap<&str, usize> = HashMap::with_capacity(resources.len());
    for (i, r) in resources.iter().enumerate() {
        // The first declaration wins; a duplicate id is reported on its own.
        by_id.entry(r.id.as_str()).or_insert(i);
    }
    // Per resource, the resources that depend on it, in declaration order.
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); resources.len()];
    for (to, r) in resources.iter().enumerate() {
        for dep in r.depends_on.iter().filter(|d| !d.crosses()) {
            match by_id.get(dep.resource.as_str()) {
                // A resource depending on itself has its own diagnostic.
                Some(&from) if from != to => dependents[from].push(to),
                _ => {}
            }
        }
    }

    let mut state = vec![State::Unvisited; resources.len()];
    for start in 0..resources.len() {
        if state[start] != State::Unvisited {
            continue;
        }
        let mut path: Vec<(usize, usize)> = vec![(start, 0)];
        state[start] = State::OnPath;
        while let Some(&mut (node, ref mut followed)) = path.last_mut() {
            let Some(&next) = dependents[node].get(*followed) else {
                state[node] = State::Done;
                path.pop();
                continue;
            };
            *followed += 1;
            match state[next] {
                State::OnPath => {
                    let opens = path.iter().position(|&(n, _)| n == next).unwrap_or(0);
                    let mut cycle: Vec<String> = path[opens..]
                        .iter()
                        .map(|&(n, _)| resources[n].id.clone())
                        .collect();
                    cycle.push(resources[next].id.clone());
                    return Some((next, cycle));
                }
                State::Unvisited => {
                    state[next] = State::OnPath;
                    path.push((next, 0));
                }
                State::Done => {}
            }
        }
    }
    None
}

/// Whether a resource with `forEach` can give the id `name`: its id's text
/// around each interpolation matches, and each interpolation gives at least
/// one character. The resolve stage checks the ids it really gives.
pub(crate) fn repeated_gives(resources: &[Resource], name: &str) -> bool {
    // What an include gives is known only once resolved.
    resources.iter().any(|r| !r.include.is_empty())
        || resources
            .iter()
            .filter(|r| !r.for_each.is_empty())
            .any(|r| shape_matches(&id_pieces(&r.id), name))
}

/// The text of an id around its interpolations.
fn id_pieces(id: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = id;
    while let Some(open) = rest.find("${{") {
        pieces.push(&rest[..open]);
        match rest[open..].find("}}") {
            Some(close) => rest = &rest[open + close + 2..],
            None => return vec![id],
        }
    }
    pieces.push(rest);
    pieces
}

fn shape_matches(pieces: &[&str], name: &str) -> bool {
    let Some((first, rest)) = pieces.split_first() else {
        return false;
    };
    let Some(mut tail) = name.strip_prefix(first) else {
        return false;
    };
    if rest.is_empty() {
        return tail.is_empty();
    }
    for (i, piece) in rest.iter().enumerate() {
        let last = i == rest.len() - 1;
        if last {
            return tail.len() > piece.len() && tail.ends_with(piece);
        }
        // Each interpolation gives at least one character.
        match tail.get(1..).and_then(|t| t.find(piece)) {
            Some(at) if !piece.is_empty() => tail = &tail[1 + at + piece.len()..],
            _ if piece.is_empty() => tail = tail.get(1..).unwrap_or(""),
            _ => return false,
        }
    }
    false
}

/// The output names Meridian adds for each `kubernetesCluster` (decision
/// 0091) are its own: a declared output of one of those names is refused.
fn validate_cluster_output_names(infra: &Infrastructure, errs: &mut ErrorList) {
    for r in infra
        .spec
        .resources
        .iter()
        .filter(|r| r.r#type == "kubernetesCluster")
    {
        for (_, name) in crate::cluster_outputs(&r.id) {
            if let Some(o) = infra.spec.outputs.iter().find(|o| o.name == name) {
                errs.push(Error::new(
                    o.pos.clone(),
                    "spec.outputs",
                    format!(
                        "the output name {name:?} is the one Meridian adds for the cluster \
                         {:?}; name this output something else",
                        r.id
                    ),
                ));
            }
        }
    }
}
