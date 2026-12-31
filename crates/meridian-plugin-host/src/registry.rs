use std::collections::BTreeMap;

use meridian_sdk::{
    Applied, Artifact, Data, Emitted, Emitter, ImportSource, Imported, Importer, LogLine, NoLog,
    Operations, Output, Plan, ResourceGraph, RunContext, SchemaExport, SchemaRequest, SchemaSource,
    PROTOCOL_VERSION, VERSION,
};

use crate::client::{Client, StartOptions};
use crate::{EmitError, Error, ImportFailure, Info, RunFailure, Stop, BINARY_PREFIX};

/// A registered target: an emitter compiled into this binary, or a plugin
/// process. Code that compiles a document does not need to tell them apart.
pub struct Target {
    info: Info,
    kind: Kind,
}

enum Kind {
    InProcess(InProcess),
    Plugin(Box<Client>),
}

/// A compiled-in target: its emitter, and whichever optional halves it has.
struct InProcess {
    emitter: Box<dyn Emitter + Send + Sync>,
    importer: Option<Box<dyn Importer>>,
    schemas: Option<Box<dyn SchemaSource>>,
}

impl Target {
    /// What the target reported about itself.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// Compiles a tree with this target.
    ///
    /// A notify the target's runner performs itself (its `acts`) is taken
    /// out of the tree first, with a warning, so the emitter never refuses
    /// it (decision 0056).
    pub fn emit(&self, graph: &ResourceGraph, data: &Data) -> Result<Emitted, EmitError> {
        let mut taken = graph.clone();
        let (_, warnings) = meridian_sdk::notify::take_meridian_run(&mut taken, &self.info.acts);
        if warnings.is_empty() {
            return self.emit_tree(graph, data);
        }
        let mut emitted = self.emit_tree(&taken, data)?;
        emitted.warnings.extend(warnings);
        Ok(emitted)
    }

    fn emit_tree(&self, graph: &ResourceGraph, data: &Data) -> Result<Emitted, EmitError> {
        match &self.kind {
            Kind::Plugin(client) => client.emit(graph, data),
            // A compiled-in emitter does not know its own registered name is
            // what the reader needs to see, so it is stamped here, exactly as
            // it is for a refusal that crossed the process boundary.
            Kind::InProcess(t) => meridian_sdk::emit_checked(t.emitter.as_ref(), graph, data)
                .map_err(|mut e| {
                    e.target = self.info.name.clone();
                    EmitError::Refused(e)
                }),
        }
    }

    /// Reads a tool's existing configuration into Meridian documents. Every
    /// document that names no target is stamped with this one.
    pub fn import(&self, source: &ImportSource) -> Result<Imported, ImportFailure> {
        match &self.kind {
            Kind::Plugin(client) => client.import(source),
            Kind::InProcess(InProcess {
                importer: Some(importer),
                ..
            }) => {
                let mut imported = importer.import(source).map_err(ImportFailure::Source)?;
                for document in &mut imported.documents {
                    if document.target.is_empty() {
                        document.target = self.info.name.clone();
                    }
                }
                Ok(imported)
            }
            Kind::InProcess(_) => Err(ImportFailure::Plugin(Error {
                plugin: self.info.name.clone(),
                msg: "this target does not import".to_owned(),
                ..Error::default()
            })),
        }
    }

    /// The values of a `Data` layer read `from:` this plugin (decision
    /// 0114). A compiled-in target serves no data source.
    pub fn read_data(
        &self,
        request: &meridian_sdk::DataSourceRequest,
    ) -> Result<meridian_sdk::Data, String> {
        match &self.kind {
            Kind::Plugin(client) => client.read_data(request),
            Kind::InProcess(_) => Err(format!(
                "the target {} serves no data source",
                self.info.name
            )),
        }
    }

    /// Asks the target's tool for the schemas of the types in `request`.
    /// What the source logs is dropped for a compiled-in target; a plugin's
    /// log goes to its stderr.
    pub fn export_schemas(&self, request: &SchemaRequest) -> Result<SchemaExport, RunFailure> {
        match &self.kind {
            Kind::Plugin(client) => client.export_schemas(request),
            Kind::InProcess(InProcess {
                schemas: Some(source),
                ..
            }) => source.export(request, &NoLog).map_err(RunFailure::Tool),
            Kind::InProcess(_) => Err(RunFailure::Plugin(Error {
                plugin: self.info.name.clone(),
                msg: "this target does not export schemas".to_owned(),
                ..Error::default()
            })),
        }
    }

    /// Previews what applying an artifact would change.
    pub fn plan(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &mut dyn FnMut(LogLine),
    ) -> Result<Plan, RunFailure> {
        self.plan_with(context, artifact, log, &Stop::default())
    }

    /// [`Target::plan`], stopped early as `stop` says.
    pub fn plan_with(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &mut dyn FnMut(LogLine),
        stop: &Stop,
    ) -> Result<Plan, RunFailure> {
        self.client("plan")?.plan_with(context, artifact, log, stop)
    }

    /// Makes an artifact's desired state real.
    pub fn apply(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &mut dyn FnMut(LogLine),
    ) -> Result<Applied, RunFailure> {
        self.apply_with(context, artifact, log, &Stop::default())
    }

    /// [`Target::apply`], stopped early as `stop` says.
    pub fn apply_with(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &mut dyn FnMut(LogLine),
        stop: &Stop,
    ) -> Result<Applied, RunFailure> {
        self.client("apply")?
            .apply_with(context, artifact, log, stop)
    }

    /// Previews what destroying an artifact would remove.
    pub fn plan_destroy_with(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &mut dyn FnMut(LogLine),
        stop: &Stop,
    ) -> Result<Plan, RunFailure> {
        self.client("destroy")?
            .plan_destroy_with(context, artifact, log, stop)
    }

    /// Removes everything the tool created for an artifact, stopped early
    /// as `stop` says.
    pub fn destroy_with(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        log: &mut dyn FnMut(LogLine),
        stop: &Stop,
    ) -> Result<Vec<meridian_sdk::Change>, RunFailure> {
        self.client("destroy")?
            .destroy_with(context, artifact, log, stop)
    }

    /// Reads the values the last apply produced.
    pub fn outputs(&self, context: &RunContext) -> Result<Vec<Output>, RunFailure> {
        self.client("report outputs")?.outputs(context)
    }

    /// Reads the tool's identifier of each thing it manages, by resource id.
    pub fn identifiers(
        &self,
        context: &RunContext,
    ) -> Result<std::collections::BTreeMap<String, String>, RunFailure> {
        self.client("read identifiers")?.identifiers(context)
    }

    /// Reads one resource of the artifact as it is now, changing nothing.
    pub fn inspect(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        resource: &str,
        endpoint: &str,
    ) -> Result<meridian_sdk::Inspection, RunFailure> {
        self.client("inspect")?
            .inspect(context, artifact, resource, endpoint)
    }

    /// Runs the read-only checks a plugin makes about a step, changing
    /// nothing.
    pub fn check(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        endpoint: &str,
        collect: bool,
    ) -> Result<meridian_sdk::Checked, RunFailure> {
        self.client("check")?
            .check(context, artifact, endpoint, collect)
    }

    /// Runs the read-only probes a plugin offers, changing nothing. `names`
    /// empty runs the plugin's default set.
    pub fn probe(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        endpoint: &str,
        names: &[String],
        collect: bool,
    ) -> Result<meridian_sdk::Checked, RunFailure> {
        self.client("probe")?
            .probe(context, artifact, endpoint, names, collect)
    }

    /// Performs one notify action on a resource of the artifact, stopped
    /// early as `stop` says.
    pub fn act_with(
        &self,
        context: &RunContext,
        artifact: &Artifact,
        resource: &str,
        action: &str,
        log: &mut dyn FnMut(LogLine),
        stop: &Stop,
    ) -> Result<meridian_sdk::Acted, RunFailure> {
        self.client("act")?
            .act_with(context, artifact, resource, action, log, stop)
    }

    /// A compiled-in emitter only compiles; running a tool is a plugin's job.
    fn client(&self, verb: &str) -> Result<&Client, RunFailure> {
        match &self.kind {
            Kind::Plugin(client) => Ok(client),
            Kind::InProcess(..) => Err(RunFailure::Plugin(Error {
                plugin: self.info.name.clone(),
                msg: format!("this target does not {verb}"),
                ..Error::default()
            })),
        }
    }
}

/// Resolves a target name to the target that implements it.
///
/// It holds both compiled-in and subprocess targets behind one lookup. That is
/// what lets a target move from built-in to plugin, or the reverse, without
/// touching the compiler.
#[derive(Default)]
pub struct Registry {
    targets: BTreeMap<String, Target>,
}

impl Registry {
    pub fn new() -> Self {
        Registry::default()
    }

    /// Adds a compiled-in emitter.
    ///
    /// A duplicate target name is an error, not an overwrite: two targets
    /// claiming "ansible" means the operator's plugin directory disagrees with
    /// their build, and silently picking one would make which output they got
    /// depend on load order.
    pub fn register(&mut self, emitter: Box<dyn Emitter + Send + Sync>) -> Result<(), Error> {
        self.register_with_importer(emitter, None)
    }

    /// Adds a compiled-in emitter together with the importer that reads its
    /// tool's existing configuration.
    pub fn register_with_importer(
        &mut self,
        emitter: Box<dyn Emitter + Send + Sync>,
        importer: Option<Box<dyn Importer>>,
    ) -> Result<(), Error> {
        self.register_parts(emitter, importer, None)
    }

    /// Adds a compiled-in emitter with whichever optional halves it has: an
    /// importer, and a schema source that asks its tool for schemas.
    pub fn register_parts(
        &mut self,
        emitter: Box<dyn Emitter + Send + Sync>,
        importer: Option<Box<dyn Importer>>,
        schemas: Option<Box<dyn SchemaSource>>,
    ) -> Result<(), Error> {
        let name = emitter.name().to_owned();
        if name.is_empty() {
            return Err(Error {
                msg: "cannot register an emitter with no target name".to_owned(),
                ..Error::default()
            });
        }
        self.claim(&name, "")?;
        let info = Info {
            protocol_version: PROTOCOL_VERSION,
            sdk_version: VERSION.to_owned(),
            tool_version: emitter.tool_version(),
            name: name.clone(),
            resource_types: emitter.supported_resource_types(),
            capabilities: emitter.capabilities(),
            placed_text: emitter.placed_text(),
            category: emitter.category(),
            target_versions: emitter.target_versions(),
            settings_keys: emitter.settings_keys(),
            rules: emitter.rules().iter().map(Into::into).collect(),
            resource_schemas: emitter.resource_schemas(),
            import_formats: importer.as_ref().map(|i| i.formats()).unwrap_or_default(),
            data_sources: Vec::new(),
            exports_schemas: schemas.is_some(),
            settings: Vec::new(),
            operations: Operations::COMPILE_ONLY,
            accepts_inputs: false,
            saves_plans: false,
            reads_identifiers: false,
            debug_levels: Vec::new(),
            destroys: false,
            inspects: false,
            checks: false,
            gathers_facts: false,
            probes: Vec::new(),
            acts: Vec::new(),
            path: String::new(),
            signature: crate::Signature::NotChecked,
        };
        self.targets.insert(
            name,
            Target {
                info,
                kind: Kind::InProcess(InProcess {
                    emitter,
                    importer,
                    schemas,
                }),
            },
        );
        Ok(())
    }

    /// Starts one plugin binary and registers the target it reports.
    pub fn load(&mut self, path: &str, options: &StartOptions) -> Result<Info, Error> {
        let client = Client::start(path, options)?;
        // On a conflict the client is dropped here, which shuts it down.
        self.claim(client.name(), path)?;
        let info = client.info().clone();
        self.targets.insert(
            info.name.clone(),
            Target {
                info: info.clone(),
                kind: Kind::Plugin(Box::new(client)),
            },
        );
        Ok(info)
    }

    /// Checks that a target name is free.
    fn claim(&self, name: &str, path: &str) -> Result<(), Error> {
        let Some(existing) = self.targets.get(name) else {
            return Ok(());
        };
        let held_by = if existing.info.path.is_empty() {
            "compiled into this binary"
        } else {
            &existing.info.path
        };
        let claimant = if path.is_empty() {
            "a compiled-in emitter"
        } else {
            path
        };
        Err(Error {
            path: path.to_owned(),
            msg: format!("target {name:?} is already registered from {held_by}; {claimant} claims the same name"),
            ..Error::default()
        })
    }

    /// Loads every plugin binary in a directory, by naming convention.
    ///
    /// A directory that does not exist is not an error: an operator with no
    /// plugins installed is the normal case, not a misconfiguration. Loading
    /// stops at the first plugin that fails; those loaded before it stay
    /// registered.
    pub fn discover(&mut self, dir: &str, options: &StartOptions) -> Result<Vec<Info>, Error> {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => {
                return Err(Error {
                    path: dir.to_owned(),
                    msg: "could not read the plugin directory".to_owned(),
                    cause: e.to_string(),
                    ..Error::default()
                })
            }
        };
        // Sorted, so two hosts with the same directory load in the same order
        // and a duplicate-name conflict reports the same pair every time.
        let mut paths: Vec<_> = entries
            .filter_map(Result::ok)
            .filter(|e| e.file_type().is_ok_and(|t| !t.is_dir()))
            .filter(|e| is_plugin_name(&e.file_name().to_string_lossy()))
            .map(|e| e.path())
            .collect();
        paths.sort();

        let mut loaded = Vec::with_capacity(paths.len());
        for path in paths {
            loaded.push(self.load(&path.to_string_lossy(), options)?);
        }
        Ok(loaded)
    }

    /// The target registered under a name.
    pub fn target(&self, name: &str) -> Option<&Target> {
        self.targets.get(name)
    }

    /// The target whose plugin serves the data source `name` (decision
    /// 0114), the first by target name when several do.
    pub fn data_source(&self, name: &str) -> Option<&Target> {
        self.targets
            .values()
            .find(|t| t.info().data_sources.iter().any(|s| s == name))
    }

    /// Every registered target name, sorted.
    pub fn names(&self) -> Vec<&str> {
        self.targets.keys().map(String::as_str).collect()
    }

    /// Shuts down every plugin process the registry started.
    ///
    /// All of them are closed even if one fails, because leaving processes
    /// running because a sibling misbehaved is the leak this exists to
    /// prevent. Dropping the registry does the same without the report.
    pub fn close(self) -> Result<(), Error> {
        let failures: Vec<String> = self
            .targets
            .into_values()
            .filter_map(|t| match t.kind {
                Kind::Plugin(client) => client.close().err(),
                Kind::InProcess(..) => None,
            })
            .map(|e| e.to_string())
            .collect();
        if failures.is_empty() {
            return Ok(());
        }
        Err(Error {
            msg: format!("shutting down plugins: {}", failures.join("; ")),
            ..Error::default()
        })
    }
}

/// Applies the naming convention, so discovery never executes a binary just to
/// find out what it is.
///
/// A target name holds no dot, so the files a build leaves beside a binary
/// (`meridian-target-ansible.d`, `.pdb`) are not taken for plugins.
fn is_plugin_name(name: &str) -> bool {
    target_of(name).is_some()
}

/// The target a plugin binary is for, read from its file name:
/// `meridian-target-ansible` and `meridian-target-ansible.exe` are both for
/// `ansible`. `None` for a file that is not named like a plugin. The path
/// may have directories in front of the name.
pub fn target_of(path: &str) -> Option<&str> {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let name = name.strip_suffix(".exe").unwrap_or(name);
    name.strip_prefix(BINARY_PREFIX)
        .filter(|target| !target.is_empty() && !target.contains('.'))
}

/// The file name a plugin for the given target must have.
pub fn binary_name(target: &str) -> String {
    format!("{BINARY_PREFIX}{target}{}", std::env::consts::EXE_SUFFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovery_goes_by_name() {
        for (name, want) in [
            ("meridian-target-ansible", true),
            ("meridian-target-ansible.exe", true),
            ("meridian-target-dsc-v3", true),
            ("meridian-target-ansible.d", false),
            ("meridian-target-ansible.pdb", false),
            ("meridian-target-", false),
            ("meridian-target-.exe", false),
            ("meridian", false),
            ("README.md", false),
            ("not-meridian-target-x", false),
        ] {
            assert_eq!(is_plugin_name(name), want, "{name}");
        }
        assert!(binary_name("puppet").starts_with("meridian-target-puppet"));
    }
}
