//! `meridian plugins` and `meridian import`, and loading the plugin registry.

use crate::*;

/// The directories plugins, and backend programs, are looked for in.
pub(crate) fn plugin_dirs(plugins: &PluginDirs) -> Vec<PathBuf> {
    if plugins.dirs.is_empty() {
        own_directory().into_iter().collect()
    } else {
        plugins.dirs.clone()
    }
}

/// The project's settings for its targets, from `spec.settings` in the
/// `meridian.yaml` of the current directory. A directory with no manifest
/// has none; a manifest that does not read stops the command, because a
/// project whose settings are ignored would run its tools wrongly.
pub(crate) fn project_settings() -> Result<BTreeMap<String, BTreeMap<String, String>>, Failure> {
    let dir = Path::new(".");
    if !dir.join(meridian_module::MANIFEST_FILE).is_file() {
        return Ok(BTreeMap::new());
    }
    meridian_module::Manifest::load(dir)
        .map(|manifest| manifest.settings)
        .map_err(module_failure)
}

/// Checks the signature of a program Meridian starts from a plugin
/// directory besides a target plugin (a state backend, a policy engine, an
/// analyzer, a notify sink), as `--plugin-signatures` says: under `require`
/// a program that does not pass is not started; under `warn` it is, and
/// that is said.
pub(crate) fn check_helper(
    plugins: &PluginDirs,
    what: &str,
    program: &Path,
) -> Result<(), Failure> {
    match plugins.verification()?.check(program) {
        Ok(Signature::Unsigned) => {
            eprintln!("warning: {what} {} is not signed", program.display());
            Ok(())
        }
        Ok(Signature::Invalid(why)) => {
            eprintln!(
                "warning: {what} {}: its signature does not pass: {why}",
                program.display()
            );
            Ok(())
        }
        Ok(Signature::NotChecked | Signature::Verified { .. }) => Ok(()),
        Err(e) => Err(Failure::Message(format!(
            "{what} {} was not started: {e}",
            program.display()
        ))),
    }
}

pub(crate) fn registry(plugins: &PluginDirs) -> Result<Registry, Failure> {
    let dirs = plugin_dirs(plugins);
    let options = StartOptions {
        verification: plugins.verification()?,
        settings: project_settings()?,
        trust_project_settings: plugins.trust_project_settings,
        ..StartOptions::default()
    };
    let mut registry = Registry::new();
    for dir in dirs {
        let loaded = registry
            .discover(&dir.to_string_lossy(), &options)
            .map_err(|e| Failure::Message(e.to_string()))?;
        // Under `warn` a plugin that did not pass was started all the same;
        // this is the saying so.
        for info in loaded {
            match &info.signature {
                Signature::Unsigned => {
                    eprintln!("warning: plugin {} is not signed", info.path)
                }
                Signature::Invalid(why) => eprintln!(
                    "warning: plugin {}: its signature does not pass: {why}",
                    info.path
                ),
                Signature::NotChecked | Signature::Verified { .. } => {}
            }
        }
    }
    Ok(registry)
}

/// The directory the `meridian` binary really is in.
///
/// A package manager often puts a link to the binary on the `PATH` and keeps
/// the binary itself, with its plugins beside it, somewhere else. The link is
/// followed, so the plugins are found wherever the command was started from.
pub(crate) fn own_directory() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = meridian_sdk::tool::absolute_path(&exe);
    exe.parent().map(Path::to_path_buf)
}

pub(crate) fn import_configuration(
    plugins: &PluginDirs,
    request: &import::Request,
) -> Result<(), Failure> {
    let registry = registry(plugins)?;
    let outcome = import::run(&registry, request);
    if let Err(e) = registry.close() {
        eprintln!("warning: {e}");
    }
    outcome
}

/// What a plugin can do, in the words `meridian plugins` lists.
pub(crate) fn abilities(info: &meridian_plugin_host::Info) -> Vec<&'static str> {
    let mut can = vec!["compile"];
    if info.operations.plan {
        can.push("plan");
    }
    if info.operations.apply {
        can.push("apply");
    }
    if info.operations.outputs {
        can.push("outputs");
    }
    if info.destroys {
        can.push("destroy");
    }
    if !info.acts.is_empty() {
        can.push("act");
    }
    if info.accepts_inputs {
        can.push("inputs");
    }
    if !info.import_formats.is_empty() {
        can.push("import");
    }
    if info.exports_schemas {
        can.push("schemas");
    }
    can
}

/// How `apply --plan` holds a target to its plan, as the capability matrix
/// says it: `yes` when the tool saves its own plan, `guarded` when Meridian
/// plans again and refuses a difference, `no` when the target cannot apply.
pub(crate) fn saved_plan(info: &meridian_plugin_host::Info) -> &'static str {
    if info.saves_plans {
        "yes"
    } else if info.operations.plan && info.operations.apply {
        "guarded"
    } else {
        "no"
    }
}

/// What each `--tool-debug` level does, as `1: -v, 2: -vvv, 3: -vvvv`.
pub(crate) fn debug_levels(levels: &[String]) -> String {
    levels
        .iter()
        .enumerate()
        .map(|(n, level)| format!("{}: {level}", n + 1))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) fn list_plugins(
    plugins: &PluginDirs,
    with_settings: bool,
    with_rules: bool,
) -> Result<(), Failure> {
    let registry = registry(plugins)?;
    let names = registry.names();
    if names.is_empty() && !json_output() {
        outln!("no plugins found");
        return Ok(());
    }
    let mut listed = Vec::new();
    for name in names {
        let info = registry
            .target(name)
            .expect("a listed target exists")
            .info();
        let can = abilities(info);
        if json_output() {
            listed.push(output::plugin(name, info, &can));
            continue;
        }
        outln!("{name}");
        outln!("  category:  {}", info.category);
        outln!("  can:       {}", can.join(", "));
        outln!("  resources: {}", info.resource_types.join(", "));
        outln!("  plan file: {}", saved_plan(info));
        if !info.target_versions.is_empty() {
            outln!("  versions:  {}", info.target_versions.join(", "));
        }
        if !info.settings_keys.is_empty() {
            outln!("  settings:  {}", info.settings_keys.join(", "));
        }
        if !info.debug_levels.is_empty() {
            outln!("  debug:     {}", debug_levels(&info.debug_levels));
        }
        if !info.rules.is_empty() {
            let names: Vec<&str> = info.rules.iter().map(|r| r.name.as_str()).collect();
            outln!("  rules:     {}", names.join(", "));
        }
        for format in &info.import_formats {
            outln!(
                "  imports:   {} ({})",
                format.description,
                format.patterns.join(", ")
            );
        }
        outln!(
            "  sdk:       {} (protocol {})",
            info.sdk_version,
            info.protocol_version
        );
        outln!("  binary:    {}", info.path);
        outln!("  signature: {}", info.signature);
        if with_settings {
            if info.settings.is_empty() {
                outln!("  settings:  none declared");
            } else {
                outln!("  settings:");
                for setting in &info.settings {
                    outln!(
                        "    {} ({}, default {})",
                        setting.name,
                        setting.variable,
                        if setting.default.is_empty() {
                            "none".to_owned()
                        } else {
                            format!("{:?}", setting.default)
                        }
                    );
                    outln!("      {}", setting.description);
                }
            }
        }
        if with_rules {
            if info.rules.is_empty() {
                outln!("  rules:     only the general ones");
            } else {
                outln!("  rules:");
                for rule in &info.rules {
                    outln!("    {}", rule.name);
                    outln!("      {}", rule.meaning);
                    if !rule.hint.is_empty() {
                        outln!("      Instead: {}", rule.hint);
                    }
                }
            }
        }
    }
    if json_output() {
        emit(true, body([("plugins", listed.into())]));
    }
    registry
        .close()
        .map_err(|e| Failure::Message(e.to_string()))
}
