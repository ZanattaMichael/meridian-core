use std::collections::BTreeMap;
use std::fmt::{self, Write as _};

use meridian_value::{canonical_map, PlacedEscape, SecretRef, Value};

use crate::credential::Credential;
use crate::rules::{self, Rule};
use crate::run::Category;
use crate::schema::ResourceSchema;
use crate::secrets::SecretName;

/// A point inside a source document. `line` and `column` are 1-based; a zero
/// `line` means the position is unknown. It travels with every resource so a
/// failure raised inside a plugin still points at the line the author wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Position {
    pub file: String,
    pub doc_idx: usize,
    pub line: usize,
    pub column: usize,
}

impl Position {
    /// Whether the position identifies anything at all.
    pub fn known(&self) -> bool {
        !self.file.is_empty() || self.line > 0
    }
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.file.is_empty() {
            "<input>"
        } else {
            &self.file
        })?;
        if self.doc_idx > 0 {
            write!(f, "[doc {}]", self.doc_idx)?;
        }
        if self.line > 0 {
            write!(f, ":{}", self.line)?;
            if self.column > 0 {
                write!(f, ":{}", self.column)?;
            }
        }
        Ok(())
    }
}

/// Distinguishes an ordering constraint from a deferred trigger. The two are
/// kept structurally distinct because targets compile them differently: one
/// becomes task order, the other becomes a handler.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum EdgeKind {
    /// From `dependsOn`: `from` must be applied before `to`.
    HardOrder,
    /// From `notifies`: `to` is triggered if `from` reports a change. It
    /// constrains nothing about apply order.
    Notify,
}

impl fmt::Display for EdgeKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            EdgeKind::HardOrder => "dependsOn",
            EdgeKind::Notify => "notifies",
        })
    }
}

/// One unconditional unit of desired state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Resource {
    pub id: String,
    pub r#type: String,
    pub state: String,
    pub params: BTreeMap<String, Value>,
    /// A condition checked on the node at the instant of apply. Only a target
    /// whose [`Capabilities::runtime_condition`] is true may accept one; plain
    /// `when` is evaluated and pruned long before a plugin sees the tree.
    pub runtime_when: String,
    /// The tool's own identifier of a thing that already exists, for the
    /// tool to take under management instead of creating. Empty for a
    /// resource created as usual. Only a target whose
    /// [`Capabilities::adopt`] is not [`Adoption::None`] is sent one.
    pub adopt: String,
    /// The resource's declaration order in the source document, kept so a
    /// target that reorders resources still has the original tiebreak.
    pub index: usize,
    pub pos: Position,
}

/// A relation between two resources, carried with its kind intact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub action: String,
    pub pos: Position,
}

/// A whole compiled document.
///
/// Resources are already in a deterministic apply order that satisfies every
/// ordering edge. A target is free to reorder them under its own semantics,
/// but it never has to derive an order from scratch, and two hosts compiling
/// the same document hand a plugin the same sequence.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ResourceGraph {
    /// The source document's `metadata.name`.
    pub name: String,
    /// The resolved target host, a literal by this point whether it was
    /// written inline or read from an Infrastructure output.
    pub host: String,
    /// The target name the document selected.
    pub target: String,
    /// The version of the tool the document asked for with
    /// `spec.targetVersion`, or empty. The host only hands over a version the
    /// plugin declared in [`Emitter::target_versions`], or one under it.
    pub target_version: String,
    pub resources: Vec<Resource>,
    pub edges: Vec<Edge>,
    /// What the document promises to later stages. Only a document that
    /// provisions infrastructure declares any.
    pub outputs: Vec<OutputDeclaration>,
    /// Every value the document takes from another document, by the name the
    /// author gave it: an output of a document that runs before it, or a file
    /// another document compiles to. A target that takes inputs writes its
    /// tool's own reference for a name into the artifact, and its runner hands
    /// the value over at run time, so a param can read it as `${name}` without
    /// the value ever reaching a compiled file. Empty for a document that
    /// imports nothing, and for a target that takes no inputs: the host sends
    /// one only to a target whose
    /// [`Runner::accepts_inputs`](crate::Runner::accepts_inputs) is true.
    pub imports: Vec<String>,
    /// The names in [`imports`](Self::imports) whose value is sensitive: an
    /// import marked `sensitive`, or one of an output its tool marked so. A
    /// target keeps its tool from printing what reads one.
    pub sensitive_imports: Vec<String>,
    /// Every secret the resources' params refer to, by the slot a
    /// [`Value::Secret`] in them holds and the name the document declared
    /// it under. Empty for a document without one. The host sends a secret
    /// only to a target whose [`Capabilities::secrets`] is true, so a plugin
    /// that does not declare it never sees one here.
    pub secrets: Vec<SecretName>,
    /// The credential the host is reached with, when the document names one
    /// in `targetHost.credential`: its plain fields and the names of its
    /// secret fields, never a value. The host sends one only to a target
    /// whose [`Capabilities::credentials`] is true.
    pub credential: Option<Credential>,
    /// `spec.endpoint`'s type and server, when the document names an
    /// on-premises endpoint (`vcenter`, `hyperv`): where the tool connects,
    /// which a target writes where its tool reads it. Sent only to a target
    /// whose [`Capabilities::onprem_credentials`] is true. For a cluster
    /// another document makes, its server, certificate authority, name and
    /// location, sent only to a target whose
    /// [`Capabilities::cluster_credentials`] is true. `None` for a cloud,
    /// which the credential locates.
    pub endpoint: Option<Endpoint>,
    /// `spec.settings`: the tool's own settings for the whole document, such
    /// as which engine runs it or how its host is reached. The SDK refuses a
    /// key the target does not list in [`Emitter::settings_keys`] before
    /// `emit` is called, so an emitter only checks the values.
    pub settings: BTreeMap<String, Value>,
}

/// An endpoint a document is applied to that is not a host: what kind of
/// place it is and its address. It holds nothing secret.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Endpoint {
    /// `vcenter`, `hyperv` or `cluster`.
    pub r#type: String,
    /// A host name or an IP address, optionally with `:port`; for a
    /// cluster, the `https://` URL of its API.
    pub server: String,
    /// A cluster's certificate authority, base64-encoded PEM.
    pub ca: String,
    /// A cluster's name in its cloud.
    pub cluster: String,
    /// Where a cluster is: its region, location or zone.
    pub location: String,
}

/// A value a document promises to later stages, such as the address of a
/// machine it provisions. A plugin compiles it into the tool's own output
/// mechanism and reports its value under the same name when it applies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputDeclaration {
    pub name: String,
    /// The expression the author wrote, for example `${web_vm.public_ip}`: a
    /// reference to an attribute of a resource in this document, which only
    /// the tool can resolve.
    pub value: String,
    pub pos: Position,
}

impl ResourceGraph {
    /// Only the edges of one kind, in their existing order.
    pub fn edges_of_kind(&self, kind: EdgeKind) -> impl Iterator<Item = &Edge> {
        self.edges.iter().filter(move |e| e.kind == kind)
    }

    /// One resource, by id.
    pub fn resource(&self, id: &str) -> Option<&Resource> {
        self.resources.iter().find(|r| r.id == id)
    }

    /// The apply order as a list of resource ids.
    pub fn order(&self) -> Vec<&str> {
        self.resources.iter().map(|r| r.id.as_str()).collect()
    }

    /// The name of the secret a [`Value::Secret`] in a param stands for.
    pub fn secret_name(&self, secret: SecretRef) -> Option<&str> {
        self.secrets
            .iter()
            .find(|n| n.secret == secret)
            .map(|n| n.name.as_str())
    }

    /// Whether any param holds a secret.
    pub fn has_secrets(&self) -> bool {
        !self.secrets.is_empty()
    }

    /// The same tree with every secret in a param written as the text
    /// `write` gives for its name: the reference the tool will resolve when
    /// it runs, such as `{{ meridian_secret_db_password }}` for a tool that
    /// reads variables. An emitter calls this first and compiles the result,
    /// and its runner hands the values over under the same names.
    pub fn secrets_written_as(&self, write: impl Fn(&str) -> String) -> ResourceGraph {
        let mut out = self.clone();
        for resource in &mut out.resources {
            for value in resource.params.values_mut() {
                *value = crate::secrets::written_as(value, &self.secrets, &write);
            }
        }
        out
    }

    /// The same tree with every reference to an imported name written as the
    /// text `write` gives for it: the reference the tool resolves when it
    /// runs, such as `{{ user_data }}` for a tool that reads variables.
    ///
    /// A reference is rewritten only when it names an import and nothing else
    /// — `${user_data}`, never `${user_data.id}` — and only when the document
    /// declares no resource of that name, because a declared resource keeps
    /// the meaning it has on every target. An emitter calls this before the
    /// pass that resolves references, and its runner hands the values over
    /// under the names the document gave them. A document with no imports, and
    /// a target that takes none, compile exactly as before.
    pub fn imports_written_as(&self, write: impl Fn(&str) -> String) -> ResourceGraph {
        if self.imports.is_empty() {
            return self.clone();
        }
        let declared: std::collections::BTreeSet<&str> =
            self.resources.iter().map(|r| r.id.as_str()).collect();
        let names: std::collections::BTreeSet<&str> = self
            .imports
            .iter()
            .map(String::as_str)
            .filter(|name| !declared.contains(name))
            .collect();
        let mut out = self.clone();
        for resource in &mut out.resources {
            for value in resource.params.values_mut() {
                *value = crate::expr::imports_written(value, &names, &write);
            }
        }
        out
    }

    /// Renders the tree in a stable textual form, so a test can assert that
    /// what left the host is exactly what reached the plugin.
    pub fn canonical(&self) -> String {
        let mut out = format!(
            "name={}\nhost={}\ntarget={}\n",
            self.name, self.host, self.target
        );
        if !self.target_version.is_empty() {
            let _ = writeln!(out, "targetVersion={}", self.target_version);
        }
        if !self.settings.is_empty() {
            let _ = writeln!(out, "settings={}", canonical_map(&self.settings));
        }
        for name in &self.imports {
            let sensitive = if self.sensitive_imports.contains(name) {
                " sensitive"
            } else {
                ""
            };
            let _ = writeln!(out, "import {name}{sensitive}");
        }
        for s in &self.secrets {
            let _ = writeln!(out, "secret {} slot={}", s.name, s.secret.slot());
        }
        if let Some(c) = &self.credential {
            let _ = writeln!(
                out,
                "credential {} type={} ambient={} text={} flags={} secrets={}",
                c.name,
                c.kind,
                c.ambient,
                canonical_map(
                    &c.text
                        .iter()
                        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                        .collect()
                ),
                canonical_map(
                    &c.flags
                        .iter()
                        .map(|(k, v)| (k.clone(), Value::Bool(*v)))
                        .collect()
                ),
                c.secret_fields.join(",")
            );
        }
        for r in &self.resources {
            let _ = writeln!(
                out,
                "resource {} type={} state={} runtimeWhen={} index={} params={}{}",
                r.id,
                r.r#type,
                r.state,
                r.runtime_when,
                r.index,
                canonical_map(&r.params),
                adopt_suffix(&r.adopt)
            );
        }
        for e in &self.edges {
            let _ = writeln!(
                out,
                "edge {} -> {} kind={} action={}",
                e.from, e.to, e.kind, e.action
            );
        }
        out
    }
}

/// Resolved hierarchy data handed to a plugin alongside the tree.
pub type Data = BTreeMap<String, Value>;

/// A target's honest declaration of what it can express. It is the mechanism
/// behind the no-silent-capability-loss principle: a document that needs
/// something the target lacks fails at compile time and says so, instead of
/// compiling to output that quietly does less.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Capabilities {
    /// The target has its own change-triggered mechanism.
    pub native_notify: bool,
    /// Notification is emulated, at a cost the plan must surface to the
    /// operator.
    pub synthetic_notify: bool,
    /// The target can evaluate a condition at the instant of apply, which is
    /// what `runtimeWhen` requires.
    pub runtime_condition: bool,
    /// The target takes a secret in a param. Its emitter writes a reference
    /// to the secret into the artifact and never a value, and its runner
    /// hands the value to the tool by a private channel: standard input, or
    /// a file only the user can read. Never on the command line and never
    /// in the environment. A document that puts a secret in a param of a
    /// target without this is refused.
    pub secrets: bool,
    /// The target takes the credential a document names for its host. Its
    /// emitter writes the credential's plain fields where its tool reads
    /// them, such as the user into an inventory, and its runner hands the
    /// secret fields to the tool by a private channel, as it hands secrets.
    /// A document that names a credential for a target without this is
    /// refused.
    pub credentials: bool,
    /// The target takes the credential a document names for its cloud
    /// endpoint (`spec.endpoint` of type `cloud`: an `aws`, `azure` or `gcp`
    /// credential). Its runner hands the credential to the tool in the
    /// tool's own environment, the only way the providers take one, and a
    /// file only the user can read where a provider reads one. A document
    /// that names a cloud credential for a target without this is refused.
    pub cloud_credentials: bool,
    /// The target takes the credential a document names for an on-premises
    /// endpoint (`spec.endpoint` of type `vcenter` or `hyperv`), and the
    /// endpoint's server in [`ResourceGraph::endpoint`]. Its emitter refuses
    /// an endpoint type its tool does not reach, and its runner hands the
    /// credential to the tool as the cloud ones are handed. A document that
    /// names an on-premises endpoint for a target without this is refused.
    pub onprem_credentials: bool,
    /// The target takes a cluster endpoint another document of the workflow
    /// makes (`spec.endpoint` of type `cluster` with `from: infrastructure`):
    /// the cluster's server, certificate authority, name and location in
    /// [`ResourceGraph::endpoint`], and the cloud credential (`aws`, `azure`
    /// or `gcp`) its token is minted from at run time, by the cloud's own
    /// sign-in tool. A document that names one for a target without this is
    /// refused (decision 0091).
    pub cluster_credentials: bool,
    /// What the target does with a resource's `adopt`. A target that says
    /// [`Adoption::None`], which is every plugin built before the field
    /// existed, is never sent one: the host refuses the document first.
    pub adopt: Adoption,
    /// The target's runner can narrow its tool to the endpoints a run names
    /// with `--endpoint`: it maps them onto the tool's own narrowing, such
    /// as Ansible's `--limit`. A run narrowed by `--endpoint` for a target
    /// that does not say so is refused, so the tool never runs against every
    /// endpoint. Every plugin built before the field reports false.
    pub narrow_endpoint: bool,
    /// The target's runner can narrow its tool to the resources a run names
    /// with `--resource`: it maps them onto the tool's own narrowing, such
    /// as Terraform's `-target`. A run narrowed by `--resource` for a target
    /// that does not say so is refused. Every plugin built before the field
    /// reports false.
    pub narrow_resource: bool,
}

/// How a target takes a thing that already exists under management, which
/// is what a resource's `adopt` asks for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Adoption {
    /// It cannot: a document that adopts anything is refused.
    #[default]
    None,
    /// The tool keeps its own record of what it manages, and the emitter
    /// compiles the identifier into the tool's own import, such as a
    /// Terraform `import` block. The first plan reports the resource as
    /// [`ChangeAction::Adopt`](crate::ChangeAction::Adopt).
    Import,
    /// The tool keeps no record of what it manages and makes each thing
    /// what the document says whether it existed or not, so there is
    /// nothing to import. The identifier is accepted and not used, and the
    /// compile warns that it changes nothing.
    Converge,
    /// The tool keeps no record of what it manages and cannot take a thing
    /// that already exists under management as it is, so Meridian replaces
    /// it: the existing thing is removed and made again from the document.
    /// An author writes `adopt: replace`, and the target refuses any other
    /// `adopt` value. Docker and Podman take an existing container this way.
    Replace,
}

impl Adoption {
    pub fn as_str(self) -> &'static str {
        match self {
            Adoption::None => "none",
            Adoption::Import => "import",
            Adoption::Converge => "converge",
            Adoption::Replace => "replace",
        }
    }
}

/// The complete output of a compile: relative path to file content. It is
/// data, not files on disk, so a plan stays a pure function. Paths are ordered,
/// so printing or hashing an artifact is deterministic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Artifact {
    pub files: BTreeMap<String, String>,
}

/// A compile-time notice that does not fail the build but changes what an
/// operator should expect from the emitted artifact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Warning {
    /// The emitter that raised it.
    pub target: String,
    /// The offending resource id, when the warning is about one.
    pub resource: String,
    pub msg: String,
}

impl fmt::Display for Warning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.resource.is_empty() {
            write!(f, "{}: {}", self.target, self.msg)
        } else {
            write!(f, "{}: {}: {}", self.target, self.resource, self.msg)
        }
    }
}

/// A target refusing to compile something.
///
/// It carries the resource, the rule and the source position separately, not
/// only a message, because those three survive the process boundary as fields:
/// a host can report a plugin's refusal against the author's own line, which a
/// flattened error string cannot do.
///
/// A `CompileError` is not a fault. A target rejecting a resource type it
/// cannot express is the capability contract working as designed, which is why
/// it travels as part of a successful response and never as a transport error.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompileError {
    /// The emitter that refused. Filled in by the host when the error crosses
    /// the boundary, so a message never leaves the reader guessing which
    /// target spoke.
    pub target: String,
    /// The offending resource id.
    pub resource: String,
    /// A stable, machine-readable name for what was violated, for example
    /// `unsupported-resource-type`: the name of a [`rules::Rule`], general
    /// or the target's own.
    pub rule: String,
    pub msg: String,
    pub pos: Position,
    /// What to write instead, as data: the rule's own hint unless the
    /// refusal gave a more specific one with [`CompileError::with_hint`].
    /// Empty when there is nothing general to say.
    pub hint: String,
}

impl CompileError {
    /// A refusal of one resource.
    pub fn for_resource(r: &Resource, rule: &Rule, msg: impl Into<String>) -> Self {
        CompileError {
            target: String::new(),
            resource: r.id.clone(),
            rule: rule.name.to_owned(),
            msg: msg.into(),
            pos: r.pos.clone(),
            hint: rule.hint.to_owned(),
        }
    }

    /// A refusal of something that is not a resource, or of a resource that
    /// has already been transformed: a notify edge, an output, the document.
    pub fn at(resource: &str, pos: &Position, rule: &Rule, msg: impl Into<String>) -> Self {
        CompileError {
            target: String::new(),
            resource: resource.to_owned(),
            rule: rule.name.to_owned(),
            msg: msg.into(),
            pos: pos.clone(),
            hint: rule.hint.to_owned(),
        }
    }

    /// The same refusal with a hint of its own in place of the rule's.
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = hint.into();
        self
    }
}

impl fmt::Display for CompileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.pos.known() {
            write!(f, "{}: ", self.pos)?;
        }
        f.write_str(&self.target)?;
        if !self.resource.is_empty() {
            write!(f, ": resource {:?}", self.resource)?;
        }
        if !self.rule.is_empty() {
            write!(f, " [{}]", self.rule)?;
        }
        write!(f, ": {}", self.msg)?;
        if !self.hint.is_empty() {
            write!(f, " (hint: {})", self.hint)?;
        }
        Ok(())
    }
}

impl std::error::Error for CompileError {}

/// What a successful compile produced. Warnings describe what the target could
/// not preserve; they travel beside the artifact so a target never has to
/// choose between reporting a loss and producing output.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Emitted {
    pub artifact: Artifact,
    pub warnings: Vec<Warning>,
}

/// Refuses a document that adopts anything for an emitter whose
/// [`Capabilities::adopt`] is [`Adoption::None`], and, for one whose tool
/// keeps no record of what it manages, returns the warnings that say an
/// `adopt` changes nothing there. The SDK calls it before every `emit`, in
/// process or over the wire; the host makes the same refusal before it asks
/// the plugin, so a plugin built before `adopt` existed is never sent one.
pub fn check_adopt(
    emitter: &(impl Emitter + ?Sized),
    graph: &ResourceGraph,
) -> Result<Vec<Warning>, CompileError> {
    let mut warnings = Vec::new();
    for r in graph.resources.iter().filter(|r| !r.adopt.is_empty()) {
        match emitter.capabilities().adopt {
            Adoption::None => {
                return Err(CompileError::for_resource(
                    r,
                    &crate::rules::UNSUPPORTED_ADOPT,
                    format!(
                        "adopt {:?}: target {:?} cannot take a thing that already exists \
                         under management. Remove adopt; the capability matrix lists the \
                         targets that adopt",
                        r.adopt, graph.target
                    ),
                ));
            }
            Adoption::Converge => warnings.push(Warning {
                target: emitter.name().to_owned(),
                resource: r.id.clone(),
                msg: format!(
                    "adopt {:?} changes nothing: {} keeps no record of what it manages and \
                     makes the resource what the document says whether it exists or not",
                    r.adopt,
                    emitter.name()
                ),
            }),
            Adoption::Import => {}
            // A replace target takes `adopt: replace` itself and enforces the
            // value: it removes the existing thing and makes it again, so
            // there is nothing to warn about and nothing to refuse here.
            Adoption::Replace => {}
        }
    }
    Ok(warnings)
}

/// Every check the SDK makes before an emitter is called, then the emit,
/// with the checks' warnings ahead of the emitter's own.
pub fn emit_checked(
    emitter: &(impl Emitter + ?Sized),
    graph: &ResourceGraph,
    data: &Data,
) -> Result<Emitted, CompileError> {
    check_settings(emitter, graph)?;
    let mut warnings = check_adopt(emitter, graph)?;
    let mut emitted = emitter.emit(graph, data)?;
    warnings.append(&mut emitted.warnings);
    emitted.warnings = warnings;
    Ok(emitted)
}

/// Refuses a document whose `spec.settings` names a key the emitter does not
/// take. The SDK calls it before every `emit`, in process or over the wire,
/// so an emitter sees only the keys it listed in [`Emitter::settings_keys`].
pub fn check_settings(
    emitter: &(impl Emitter + ?Sized),
    graph: &ResourceGraph,
) -> Result<(), CompileError> {
    let taken = emitter.settings_keys();
    let Some(key) = graph.settings.keys().find(|k| !taken.contains(k)) else {
        return Ok(());
    };
    let msg = if taken.is_empty() {
        format!(
            "spec.settings.{key}: target {:?} takes no settings. Remove spec.settings; what \
             this target takes is on its page",
            graph.target
        )
    } else {
        format!(
            "spec.settings.{key}: target {:?} does not take a setting of this name \
             (accepted: {})",
            graph.target,
            taken.join(", ")
        )
    };
    Err(CompileError {
        target: graph.target.clone(),
        ..CompileError::at("", &Position::default(), &rules::UNSUPPORTED_SETTING, msg)
    })
}

/// Compiles a target-agnostic resource tree into one target's native syntax.
///
/// It is deliberately separate from a runner: `emit` has no side effects, which
/// is what lets `meridian plan` be a pure function. A plugin that needs to
/// shell out to a real CLI does so behind a different interface, outside the
/// compile chain.
pub trait Emitter {
    /// The target name documents select with `spec.target`.
    fn name(&self) -> &str;
    /// Every IR resource type this target maps, sorted. Anything outside it is
    /// a compile error, never a best-effort guess.
    fn supported_resource_types(&self) -> Vec<String>;
    /// What this target can express natively.
    fn capabilities(&self) -> Capabilities;
    /// The openings of the tool's own expression syntax, and how each is
    /// written as literal text. The core applies them to every value an
    /// interpolation places from data before `emit` sees it, so data can
    /// never open an expression the tool evaluates: Ansible declares Jinja's
    /// `{{`, `{%` and `{#`; ARM declares a leading `[`, written `[[`.
    ///
    /// The default, an empty list, is right for a tool whose files hold no
    /// expression syntax beyond the `${` reference, which the core always
    /// escapes. A target that renders its files through a template engine
    /// must declare the engine's openings, or a value from `--data` is as
    /// live as one the author wrote.
    fn placed_text(&self) -> Vec<PlacedEscape> {
        Vec::new()
    }
    /// The kind of tool this target drives. The default exists so an emitter
    /// written before categories does not stop compiling; every real target
    /// should say.
    fn category(&self) -> Category {
        Category::Unspecified
    }
    /// The versions of its tool this target compiles for, such as `"3"` or
    /// `"1.9"`. A document's `spec.targetVersion` must be one of them, or a
    /// more specific version under one of them (`"3.1"` under `"3"`).
    ///
    /// The default, an empty list, means the target does not say. A document
    /// that asks such a target for a version is refused, because accepting a
    /// version nothing checks would be a silent loss.
    fn target_versions(&self) -> Vec<String> {
        Vec::new()
    }
    /// The keys this target reads in `spec.settings`: the tool's own settings
    /// for the whole document, such as the engine that runs it. The target's
    /// page documents each key and what it takes.
    ///
    /// The default, an empty list, means the target takes no settings. A
    /// document that sets any is refused by [`check_settings`] before `emit`
    /// is called, and a key outside the list is refused the same way, so a
    /// misspelt key never becomes a silent loss.
    fn settings_keys(&self) -> Vec<String> {
        Vec::new()
    }
    /// The version of the tool this target drives, when it can say: the
    /// installed binary's own version, such as `1.9.5`. It is kept in the run
    /// record and compared by `diagnose --against`, so a tool that was
    /// upgraded between two runs is named as the difference. The default, an
    /// empty string, means the target does not read a version, and the record
    /// then says the version is unknown rather than guessing.
    fn tool_version(&self) -> String {
        String::new()
    }
    /// The refusal rules only this target has, beside the general ones in
    /// [`rules`]: a mistake that exists on one tool, such as a command that
    /// needs a shell. Each is listed on the refusal rules reference page
    /// under the target, and `meridian plugins` prints their names.
    ///
    /// The default, an empty list, means every refusal the target makes
    /// carries a general rule, which is right for most targets.
    fn rules(&self) -> Vec<Rule> {
        Vec::new()
    }
    /// What each resource type takes, for editors: its params, states and
    /// notify actions. See [`crate::schema`].
    ///
    /// The default, an empty list, means the target does not say, and an
    /// editor then knows only the names in `supported_resource_types`. A
    /// schema is advice; `emit` stays the judge of what compiles.
    fn resource_schemas(&self) -> Vec<ResourceSchema> {
        Vec::new()
    }
    /// Compiles the tree, or refuses it.
    fn emit(&self, graph: &ResourceGraph, data: &Data) -> Result<Emitted, CompileError>;
}

/// How [`ResourceGraph::canonical`] shows an `adopt`: nothing when there is
/// none, so the canonical form of every tree without one is unchanged.
fn adopt_suffix(adopt: &str) -> String {
    if adopt.is_empty() {
        String::new()
    } else {
        format!(" adopt={adopt}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// A graph whose one resource, `unit`, sets `content` to `content`, with
    /// the given imports and any other resources beside it.
    fn graph(imports: &[&str], content: &str, also: Vec<Resource>) -> ResourceGraph {
        let mut resources = vec![Resource {
            id: "unit".to_owned(),
            r#type: "file".to_owned(),
            params: BTreeMap::from([("content".to_owned(), Value::String(content.to_owned()))]),
            ..Resource::default()
        }];
        resources.extend(also);
        ResourceGraph {
            imports: imports.iter().map(|name| (*name).to_owned()).collect(),
            resources,
            ..ResourceGraph::default()
        }
    }

    fn written(content: &str, imports: &[&str], also: Vec<Resource>) -> String {
        let graph = graph(imports, content, also);
        let written = graph.imports_written_as(|name| format!("<<{name}>>"));
        written.resources[0].params["content"]
            .as_str()
            .expect("content is a string")
            .to_owned()
    }

    #[test]
    fn an_imported_name_is_written_as_the_reference_the_tool_reads() {
        assert_eq!(
            written("${greeting}", &["greeting"], Vec::new()),
            "<<greeting>>"
        );
    }

    #[test]
    fn an_import_inside_longer_text_is_written_where_it_stands() {
        assert_eq!(
            written("hello ${greeting}!", &["greeting"], Vec::new()),
            "hello <<greeting>>!"
        );
    }

    #[test]
    fn a_graph_with_no_imports_is_unchanged() {
        assert_eq!(written("${greeting}", &[], Vec::new()), "${greeting}");
    }

    #[test]
    fn a_name_that_is_not_an_import_a_deeper_path_and_a_literal_are_left_alone() {
        assert_eq!(written("${other}", &["greeting"], Vec::new()), "${other}");
        assert_eq!(
            written("${greeting.id}", &["greeting"], Vec::new()),
            "${greeting.id}"
        );
        assert_eq!(
            written("$${greeting}", &["greeting"], Vec::new()),
            "$${greeting}"
        );
        assert_eq!(
            written("prefix $${greeting} ${other}", &["greeting"], Vec::new()),
            "prefix $${greeting} ${other}"
        );
    }

    #[test]
    fn a_resource_of_that_name_keeps_the_meaning_it_has_on_every_target() {
        let declared = Resource {
            id: "greeting".to_owned(),
            r#type: "file".to_owned(),
            params: BTreeMap::from([("content".to_owned(), Value::String("hi".to_owned()))]),
            ..Resource::default()
        };
        assert_eq!(
            written("${greeting}", &["greeting"], vec![declared]),
            "${greeting}"
        );
    }

    #[test]
    fn the_canonical_form_carries_the_import_names_a_graph_holds() {
        let graph = graph(&["greeting"], "x", Vec::new());
        assert!(graph.canonical().contains("import greeting"));
        assert!(!ResourceGraph::default().canonical().contains("import "));
    }
}
