//! Stages: the documents a run selects, in the order their needs allow,
//! and whether a target fits a stage's kind and version.

use super::*;

/// One document, as a stage.
#[derive(Clone, Copy)]
pub(crate) enum Stage<'a> {
    Infrastructure(&'a Infrastructure),
    ResourceSet(&'a ResourceSet),
}

impl Stage<'_> {
    pub(crate) fn id(&self) -> StageId {
        match self {
            Stage::Infrastructure(d) => StageId {
                kind: StageKind::Infrastructure,
                name: d.metadata.name.clone(),
            },
            Stage::ResourceSet(d) => StageId {
                kind: StageKind::ResourceSet,
                name: d.metadata.name.clone(),
            },
        }
    }

    pub(crate) fn target(&self) -> &str {
        match self {
            Stage::Infrastructure(d) => &d.spec.target,
            Stage::ResourceSet(d) => &d.spec.target,
        }
    }

    pub(crate) fn document(&self) -> Document {
        match *self {
            Stage::Infrastructure(d) => Document::Infrastructure(d.clone()),
            Stage::ResourceSet(d) => Document::ResourceSet(d.clone()),
        }
    }

    pub(crate) fn target_version(&self) -> &str {
        match self {
            Stage::Infrastructure(d) => &d.spec.target_version,
            Stage::ResourceSet(d) => &d.spec.target_version,
        }
    }

    pub(crate) fn settings(&self) -> &BTreeMap<String, meridian_ir::Value> {
        match self {
            Stage::Infrastructure(d) => &d.spec.settings,
            Stage::ResourceSet(d) => &d.spec.settings,
        }
    }

    pub(crate) fn labels(&self) -> &BTreeMap<String, String> {
        match self {
            Stage::Infrastructure(d) => &d.metadata.labels,
            Stage::ResourceSet(d) => &d.metadata.labels,
        }
    }

    pub(crate) fn endpoint(&self) -> Option<&meridian_ir::Endpoint> {
        match self {
            Stage::Infrastructure(d) => d.spec.endpoint.as_ref(),
            Stage::ResourceSet(d) => d.spec.endpoint.as_ref(),
        }
    }

    pub(crate) fn imports(&self) -> &[meridian_ir::Import] {
        match self {
            Stage::Infrastructure(d) => &d.spec.imports,
            Stage::ResourceSet(d) => &d.spec.imports,
        }
    }

    /// Whether this stage is `document`.
    fn is(&self, document: &Document) -> bool {
        match (self, document) {
            (Stage::Infrastructure(a), Document::Infrastructure(b)) => {
                a.metadata.name == b.metadata.name
            }
            (Stage::ResourceSet(a), Document::ResourceSet(b)) => a.metadata.name == b.metadata.name,
            _ => false,
        }
    }

    /// A document, as a stage.
    pub(crate) fn of(document: &Document) -> Stage<'_> {
        match document {
            Document::Infrastructure(doc) => Stage::Infrastructure(doc),
            Document::ResourceSet(doc) => Stage::ResourceSet(doc),
        }
    }

    pub(crate) fn in_bundle<'b>(&self, bundle: &'b Bundle) -> Option<&'b Document> {
        bundle.documents.iter().find(|document| self.is(document))
    }
}

/// The first name in `narrow` that no selected stage has, with what the
/// stages do have. A name the run cannot check before it starts -- a host
/// that only an infrastructure output will produce -- is taken on trust, so
/// a document reached that way is not refused here.
pub(crate) fn unknown_narrow_name(
    bundle: &Bundle,
    selector: &Selector,
    data: &Data,
    narrow: &meridian_sdk::Narrowing,
) -> Option<String> {
    let selected = stages(bundle, selector, data);
    let mut ids: Vec<&str> = Vec::new();
    let mut hosts: Vec<&str> = Vec::new();
    // A host an Infrastructure document produces is not known until that
    // document has been applied, so an endpoint the run names may be one of
    // them yet.
    let mut hosts_unread = false;
    for stage in &selected {
        let (resources, host) = match stage {
            Stage::Infrastructure(d) => (&d.spec.resources, None),
            Stage::ResourceSet(d) => (&d.spec.resources, d.spec.target_host.as_ref()),
        };
        ids.extend(resources.iter().map(|r| r.id.as_str()));
        match host {
            Some(host) if host.from != meridian_ir::TARGET_HOST_FROM_INFRASTRUCTURE => {
                hosts.push(host.host.as_str());
            }
            Some(_) => hosts_unread = true,
            None => {}
        }
    }
    let rule = meridian_sdk::rules::UNKNOWN_NARROW_NAME;
    for id in &narrow.resources {
        if !ids.contains(&id.as_str()) {
            return Some(format!(
                "the run is narrowed to the resource {id:?}, and no document in it has one ({}); \
                 the resources are {}",
                rule.name,
                list(&ids)
            ));
        }
    }
    // A host an Infrastructure document produces is not known until that
    // document has been applied, so an endpoint the run names may be one of
    // them yet. When no stage declares a host and none is unread, nothing in
    // the run can match an endpoint, and the loop below refuses every one.
    if hosts_unread {
        return None;
    }
    for host in &narrow.endpoints {
        if !hosts.contains(&host.as_str()) {
            return Some(format!(
                "the run is narrowed to the endpoint {host:?}, and no document in it configures \
                 that host ({}); they configure {}",
                rule.name,
                list(&hosts)
            ));
        }
    }
    None
}

/// Names as a sentence, with "nothing" for none.
fn list(names: &[&str]) -> String {
    match names {
        [] => "nothing".to_owned(),
        [one] => (*one).to_owned(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

/// The resources `narrow` names that `stage` declares itself, in the order
/// they were named. An id another document declares is not this one's to act
/// on, so it is not passed on.
pub(crate) fn named_resources<'a>(
    stage: &Stage<'_>,
    narrow: &'a meridian_sdk::Narrowing,
) -> Vec<&'a str> {
    let resources = match stage {
        Stage::Infrastructure(d) => &d.spec.resources,
        Stage::ResourceSet(d) => &d.spec.resources,
    };
    narrow
        .resources
        .iter()
        .filter(|id| resources.iter().any(|r| &r.id == *id))
        .map(String::as_str)
        .collect()
}

/// What a narrowed run keeps: the stages, in stage order; the names of the
/// documents it leaves out; and, by document name, the resources a kept
/// document is narrowed to because a resource of another kept document names
/// them across documents (decision 0068).
pub(crate) struct Scope<'a> {
    pub(crate) kept: Vec<Stage<'a>>,
    pub(crate) left_out: Vec<String>,
    pub(crate) pulled: BTreeMap<String, BTreeSet<String>>,
}

/// The stages a narrowed run keeps.
///
/// `--resource` names ids in one document and not in another: a workflow of an
/// Infrastructure document and a Configuration Management one, narrowed to the
/// Infrastructure resource, would otherwise ask the other tool to act on an id
/// it does not have, and refuse the whole run where that target cannot narrow
/// at all. A document that has none of the named ids is left out of the run,
/// and said to be.
///
/// Exceptions, taken until nothing new is added:
/// - A document a kept stage takes its target host from, or imports a value
///   from, stays and runs whole, even with `--exact`: the host it makes and
///   the value it produces are what the kept stage needs.
/// - A kept resource that names a resource of another document stays
///   connected to it. Unless `--exact`, a cross-document `dependsOn` keeps
///   that document, narrowed to the resource named and its own ancestors, as
///   an ancestor in the same document would be kept. A cross-document
///   `notifies` keeps the notified document, narrowed to the notified
///   resource, so the notify is run rather than left pending. A kept resource
///   is a named one or, unless `--exact`, one of their ancestors; every
///   resource of a document that runs whole is kept.
/// - An endpoint leaves nothing out: whether a document has the host is the
///   tool's to decide when it narrows.
pub(crate) fn narrowed_scope<'a>(
    stages: Vec<Stage<'a>>,
    narrow: Option<&meridian_sdk::Narrowing>,
) -> Scope<'a> {
    let Some(narrow) = narrow.filter(|n| !n.resources.is_empty()) else {
        return Scope {
            kept: stages,
            left_out: Vec::new(),
            pulled: BTreeMap::new(),
        };
    };
    let named: Vec<BTreeSet<String>> = stages
        .iter()
        .map(|stage| {
            named_resources(stage, narrow)
                .into_iter()
                .map(str::to_owned)
                .collect()
        })
        .collect();
    let mut pulled: Vec<BTreeSet<String>> = vec![BTreeSet::new(); stages.len()];
    let mut whole = vec![false; stages.len()];
    let kept = |named: &BTreeSet<String>, pulled: &BTreeSet<String>, whole: bool| {
        whole || !named.is_empty() || !pulled.is_empty()
    };
    loop {
        let mut changed = false;
        // Resources of a kept stage that name another document's.
        for i in 0..stages.len() {
            if !kept(&named[i], &pulled[i], whole[i]) {
                continue;
            }
            let resources = resources_of(&stages[i]);
            let acted: BTreeSet<&str> = if whole[i] {
                resources.iter().map(|r| r.id.as_str()).collect()
            } else {
                let start = named[i].iter().chain(&pulled[i]).map(String::as_str);
                in_document_closure(resources, start, narrow.exact)
            };
            for resource in resources.iter().filter(|r| acted.contains(r.id.as_str())) {
                let depends = resource
                    .depends_on
                    .iter()
                    .filter(|_| !narrow.exact)
                    .filter(|d| d.crosses())
                    .map(|d| (&d.document, &d.resource));
                let notifies = resource
                    .notifies
                    .iter()
                    .filter(|n| n.crosses())
                    .map(|n| (&n.document, &n.resource));
                for (document, id) in depends.chain(notifies) {
                    let Some(j) = stages.iter().position(|s| &s.id().name == document) else {
                        // Not selected: the run orders and notifies only
                        // what it runs, as an unnarrowed run does.
                        continue;
                    };
                    if !whole[j] && !named[j].contains(id) && pulled[j].insert(id.clone()) {
                        changed = true;
                    }
                }
            }
        }
        // Documents a kept stage takes its host or a value from.
        for i in 0..stages.len() {
            if whole[i] || !named[i].is_empty() {
                continue;
            }
            let name = stages[i].id().name;
            let needed = stages.iter().enumerate().any(|(j, other)| {
                kept(&named[j], &pulled[j], whole[j])
                    && (takes_host_from(other, &name)
                        || takes_cluster_from(other, &name)
                        || imports_from(other, &name))
            });
            if needed {
                whole[i] = true;
                pulled[i].clear();
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let keep: Vec<bool> = (0..stages.len())
        .map(|i| kept(&named[i], &pulled[i], whole[i]))
        .collect();
    // A name no document has was refused before the run started, so a
    // narrowing that keeps nothing cannot reach here; run everything rather
    // than nothing if it does.
    if !keep.iter().any(|kept| *kept) {
        return Scope {
            kept: stages,
            left_out: Vec::new(),
            pulled: BTreeMap::new(),
        };
    }
    let mut scope = Scope {
        kept: Vec::new(),
        left_out: Vec::new(),
        pulled: BTreeMap::new(),
    };
    for ((stage, keeps), ids) in stages.into_iter().zip(keep).zip(pulled) {
        if !keeps {
            scope.left_out.push(stage.id().name);
            continue;
        }
        if !ids.is_empty() {
            scope.pulled.insert(stage.id().name, ids);
        }
        scope.kept.push(stage);
    }
    scope
}

/// The resources a stage declares.
fn resources_of<'a>(stage: &Stage<'a>) -> &'a [meridian_ir::Resource] {
    match *stage {
        Stage::Infrastructure(d) => &d.spec.resources,
        Stage::ResourceSet(d) => &d.spec.resources,
    }
}

/// `start` and, unless `exact`, every resource of the same document they
/// depend on, directly or through others.
fn in_document_closure<'r, 's>(
    resources: &'r [meridian_ir::Resource],
    start: impl Iterator<Item = &'s str>,
    exact: bool,
) -> BTreeSet<&'r str> {
    let mut found: BTreeSet<&str> = start
        .filter_map(|id| resources.iter().find(|r| r.id == id).map(|r| r.id.as_str()))
        .collect();
    if exact {
        return found;
    }
    let mut queue: Vec<&str> = found.iter().copied().collect();
    while let Some(id) = queue.pop() {
        let Some(resource) = resources.iter().find(|r| r.id == id) else {
            continue;
        };
        for dependency in resource.depends_on.iter().filter(|d| !d.crosses()) {
            if let Some(r) = resources.iter().find(|r| r.id == dependency.resource) {
                if found.insert(r.id.as_str()) {
                    queue.push(r.id.as_str());
                }
            }
        }
    }
    found
}

/// The narrowing `stage` is handed: the run's, with the resources another
/// kept document pulled into it across documents.
pub(crate) fn stage_narrowing(
    narrow: Option<&meridian_sdk::Narrowing>,
    pulled: &BTreeMap<String, BTreeSet<String>>,
    stage: &Stage<'_>,
) -> Option<meridian_sdk::Narrowing> {
    let mut narrowing = narrow.cloned()?;
    if let Some(ids) = pulled.get(&stage.id().name) {
        for id in ids {
            if !narrowing.resources.contains(id) {
                narrowing.resources.push(id.clone());
            }
        }
    }
    Some(narrowing)
}

/// Whether `stage` runs on the host `name` makes.
fn takes_host_from(stage: &Stage<'_>, name: &str) -> bool {
    let Stage::ResourceSet(d) = stage else {
        return false;
    };
    d.spec.target_host.as_ref().is_some_and(|host| {
        host.from == meridian_ir::TARGET_HOST_FROM_INFRASTRUCTURE && host.r#ref == name
    })
}

/// Whether `stage` is applied to a cluster `name` makes.
fn takes_cluster_from(stage: &Stage<'_>, name: &str) -> bool {
    stage
        .endpoint()
        .is_some_and(|e| e.from == meridian_ir::ENDPOINT_FROM_INFRASTRUCTURE && e.r#ref == name)
}

/// Whether `stage` is handed a value `name` produces.
fn imports_from(stage: &Stage<'_>, name: &str) -> bool {
    stage.imports().iter().any(|import| import.r#ref == name)
}

/// How many documents of `bundle` a selector picks. A run that picks none
/// does nothing, which a caller will usually want to say out loud.
pub fn selected(bundle: &Bundle, selector: &Selector, data: &Data) -> usize {
    stages(bundle, selector, data).len()
}

/// The documents a selector picks, in the order they run.
pub fn selected_documents(bundle: &Bundle, selector: &Selector, data: &Data) -> Vec<Document> {
    stages(bundle, selector, data)
        .iter()
        .map(Stage::document)
        .collect()
}

/// The resources a run picks that take over what exists by replacing it: their
/// ids, in stage order. An apply of one of these removes and makes each again,
/// so a caller asks before it runs.
pub fn replacing_resources(bundle: &Bundle, selector: &Selector, data: &Data) -> Vec<String> {
    let all: Vec<StageId> = stages(bundle, selector, data)
        .iter()
        .map(Stage::id)
        .collect();
    replacing_resources_of(bundle, selector, data, &all)
}

/// The resources the selected stages named in `of` declare as taking over by
/// replacing: their ids, in stage order. The fallback for a stage a preview
/// could not plan, which cannot say whether it would take anything over, so
/// the document's own `adopt: replace` is the safe answer for it. Only the
/// stages named are read, so a caller adds this for the stages the preview did
/// not reach and leaves out the ones it did.
pub fn replacing_resources_of(
    bundle: &Bundle,
    selector: &Selector,
    data: &Data,
    of: &[StageId],
) -> Vec<String> {
    let mut ids = Vec::new();
    for stage in stages(bundle, selector, data) {
        if !of.contains(&stage.id()) {
            continue;
        }
        let resources = match stage.document() {
            Document::Infrastructure(d) => d.spec.resources,
            Document::ResourceSet(d) => d.spec.resources,
        };
        for resource in resources {
            if resource.adopt == "replace" {
                ids.push(resource.id);
            }
        }
    }
    ids
}

/// The stages a run picks that declare a resource taking over by replacing
/// it: their ids. A preview that did not plan one of these cannot say whether
/// it would take anything over, so an unconfirmed apply falls back to the
/// document's own declaration for it.
pub fn stages_replacing(bundle: &Bundle, selector: &Selector, data: &Data) -> Vec<StageId> {
    stages(bundle, selector, data)
        .into_iter()
        .filter(|stage| {
            let resources = match stage.document() {
                Document::Infrastructure(d) => d.spec.resources,
                Document::ResourceSet(d) => d.spec.resources,
            };
            resources.iter().any(|resource| resource.adopt == "replace")
        })
        .map(|stage| stage.id())
        .collect()
}

/// The resources a plan reports as `adopt`: the ones an apply would take
/// over as they are. What a plan would actually do, not what a document
/// declares: an `adopt: replace` left on a document reports an adoption
/// only while there is something to take over, and nothing after the first
/// apply. An unconfirmed apply asks about these and no others.
pub fn adopting(report: &RunReport) -> Vec<String> {
    let mut ids = Vec::new();
    for stage in &report.stages {
        if let Outcome::Planned(plan) = &stage.outcome {
            for change in &plan.changes {
                if change.action == meridian_sdk::ChangeAction::Adopt {
                    ids.push(change.resource.clone());
                }
            }
        }
    }
    ids
}

/// Whether a document of this kind can be aimed at a target of this
/// category, and if not, why.
///
/// The two kinds answer different questions. An Infrastructure document says
/// what should exist; a ResourceSet says how a machine that exists is
/// configured. A tool that provisions has no machine to be pointed at, and a
/// tool that configures one machine has nothing to provision, so the wrong
/// pairing is refused before the plugin sees it instead of compiling into
/// something that quietly means less than the document says.
///
/// Containerization takes both: a container project either stands on its
/// own (Infrastructure) or runs on the daemon of a host the document names
/// (ResourceSet). A plugin that does not state a category was built before
/// categories existed, and is not second-guessed.
pub fn kind_fits(kind: StageKind, category: Category) -> Result<(), String> {
    let wants = match (kind, category) {
        (StageKind::ResourceSet, Category::InfrastructureAsCode)
        | (StageKind::ResourceSet, Category::ContainerOrchestration) => StageKind::Infrastructure,
        (StageKind::Infrastructure, Category::ConfigurationManagement) => StageKind::ResourceSet,
        _ => return Ok(()),
    };
    let why = match wants {
        StageKind::Infrastructure => {
            "it creates what should exist and is not pointed at one machine, so it takes \
             kind: Infrastructure, without a targetHost"
        }
        StageKind::ResourceSet => {
            "it configures a machine that already exists, so it takes kind: ResourceSet, \
             with a targetHost"
        }
    };
    let (document, tool) = match kind {
        StageKind::ResourceSet => ("a ResourceSet", "an infrastructure-as-code"),
        StageKind::Infrastructure => ("an Infrastructure", "a configuration-management"),
    };
    let tool = match category {
        Category::ContainerOrchestration => "a container-orchestration",
        _ => tool,
    };
    Err(format!(
        "this is {document} document, and its target is {tool} tool: {why}"
    ))
}

/// Whether `asked`, a document's `targetVersion`, is one of the versions a
/// target declares or a more specific version under one of them: `3.1` is
/// under `3`, and `1.10` is not under `1.1`.
pub fn version_fits(asked: &str, declared: &[String]) -> bool {
    declared.iter().any(|have| {
        asked == have
            || asked
                .strip_prefix(have.as_str())
                .is_some_and(|rest| rest.starts_with('.'))
    })
}

/// Every Infrastructure document, then every ResourceSet, each in the order
/// written. A ResourceSet can only depend on an Infrastructure document, so
/// this order satisfies every dependency a workflow can express.
///
/// A selector matches a document's labels as they are once their
/// interpolations are placed. A document whose labels cannot be decided stays
/// a stage, so that its error is reported instead of the document quietly
/// dropping out of the run.
pub(crate) fn stages<'a>(bundle: &'a Bundle, selector: &Selector, data: &Data) -> Vec<Stage<'a>> {
    let selected = |doc: &&Document| {
        meridian_ir::resolved_labels(doc, data).map_or(true, |labels| selector.matches(&labels))
    };
    let infrastructure = bundle
        .documents
        .iter()
        .filter(selected)
        .filter_map(Document::as_infrastructure)
        .map(Stage::Infrastructure);
    let resource_sets = bundle
        .documents
        .iter()
        .filter(selected)
        .filter_map(Document::as_resource_set)
        .map(Stage::ResourceSet);
    let written: Vec<Stage<'a>> = infrastructure.chain(resource_sets).collect();
    by_need(bundle, written)
}

/// Orders stages so that each comes after every stage it needs: the one its
/// host comes from, and every one it imports from.
///
/// The order given is kept wherever need allows, so a workflow with no
/// imports runs exactly as it was written. A stage that needs a document the
/// run does not include waits on nothing: what it needs is read from what
/// that document's last apply left behind. A cycle cannot be ordered and is
/// refused when the bundle is validated; should one arrive here anyway, its
/// stages are kept in the order given.
pub(crate) fn by_need<'a>(bundle: &'a Bundle, mut waiting: Vec<Stage<'a>>) -> Vec<Stage<'a>> {
    let mut ordered: Vec<Stage<'a>> = Vec::with_capacity(waiting.len());
    while !waiting.is_empty() {
        let ready = waiting.iter().position(|stage| {
            let Some(document) = stage.in_bundle(bundle) else {
                return true;
            };
            !bundle
                .needs(document)
                .iter()
                .any(|need| waiting.iter().any(|other| other.is(need)))
        });
        ordered.push(waiting.remove(ready.unwrap_or(0)));
    }
    ordered
}
