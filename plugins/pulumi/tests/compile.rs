//! The compile half, without a process boundary.

#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};

use meridian_plugin_testkit::{assert_golden, graph_from_file, graph_from_text, secret_in_param};
use meridian_sdk::{Capabilities, Category, CompileError, Data, Emitted, Emitter, ResourceGraph};
use meridian_target_pulumi::Pulumi;

fn golden() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata")
}

fn emit(graph: &ResourceGraph) -> Result<Emitted, CompileError> {
    Pulumi.emit(graph, &Data::new())
}

/// An infrastructure document called `name` with the given `spec` body.
fn compile_named(name: &str, spec: &str) -> Result<Emitted, CompileError> {
    let text = format!(
        "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: {name}\nspec:\n  target: pulumi\n{spec}"
    );
    emit(&graph_from_text("infra.yaml", &text, "pulumi"))
}

fn compile(spec: &str) -> Result<Emitted, CompileError> {
    compile_named("net", spec)
}

fn program(spec: &str) -> String {
    compile(spec).unwrap().artifact.files["Pulumi.yaml"].clone()
}

fn settings(spec: &str) -> String {
    compile(spec).unwrap().artifact.files["stack.json"].clone()
}

fn refusal(spec: &str) -> CompileError {
    compile(spec).expect_err("the document should be refused")
}

#[test]
fn the_plugin_says_what_it_is() {
    assert_eq!(Pulumi.name(), "pulumi");
    assert_eq!(Pulumi.category(), Category::InfrastructureAsCode);
    // A notify is synthetic (replacementTrigger); no apply-time conditional
    // is claimed; a secret is taken.
    assert_eq!(
        Pulumi.capabilities(),
        Capabilities {
            synthetic_notify: true,
            secrets: true,
            cloud_credentials: true,
            onprem_credentials: false,
            cluster_credentials: false,
            narrow_endpoint: false,
            narrow_resource: false,
            adopt: meridian_sdk::Adoption::Import,
            ..Capabilities::default()
        }
    );
    assert_eq!(
        Pulumi.supported_resource_types(),
        [
            "<package>:<module>:<Type>",
            "address",
            "config",
            "disk",
            "dnsRecord",
            "firewall",
            "invoke.<function>",
            "kubernetesCluster",
            "network",
            "objectStore",
            "stack",
            "subnet",
            "vm"
        ]
    );
}

#[test]
fn the_examples_compile_to_their_golden_programs() {
    for case in ["web-vm", "pets"] {
        let graph = graph_from_file(&format!("examples/pulumi/{case}.yaml"), "pulumi");
        assert_golden(&golden(), case, &emit(&graph).unwrap());
    }
}

#[test]
fn compiling_is_deterministic() {
    let graph = graph_from_file("examples/pulumi/web-vm.yaml", "pulumi");
    assert_eq!(emit(&graph).unwrap(), emit(&graph).unwrap());
}

#[test]
fn a_program_has_its_sections_in_pulumis_order() {
    let text = program(
        "  resources:\n    - id: bucket\n      type: aws:s3:Bucket\n      params: {bucket: logs}\n    - id: zone\n      type: invoke.aws:getAvailabilityZones\n      params: {state: available}\n    - id: size\n      type: config\n      params: {type: string, default: small}\n  outputs:\n    - name: arn\n      value: ${bucket.arn}\n",
    );
    assert_eq!(
        text,
        "name: net\n\
         runtime: yaml\n\
         description: Compiled by Meridian from the document net. Do not edit.\n\
         config:\n\
         \x20 size:\n\
         \x20   default: small\n\
         \x20   type: string\n\
         variables:\n\
         \x20 zone:\n\
         \x20   fn::invoke:\n\
         \x20     function: aws:getAvailabilityZones\n\
         \x20     arguments:\n\
         \x20       state: available\n\
         resources:\n\
         \x20 bucket:\n\
         \x20   type: aws:s3:Bucket\n\
         \x20   properties:\n\
         \x20     bucket: logs\n\
         outputs:\n\
         \x20 arn: ${bucket.arn}\n"
    );
}

#[test]
fn a_reference_orders_without_depends_on() {
    let text = program(
        "  resources:\n    - id: vpc\n      type: aws:ec2:Vpc\n      params: {cidrBlock: 10.0.0.0/16}\n    - id: subnet\n      type: aws:ec2:Subnet\n      params:\n        vpcId: ${vpc.id}\n        cidrBlock: 10.0.1.0/24\n      dependsOn:\n        - resource: vpc\n",
    );
    assert!(text.contains("vpcId: ${vpc.id}\n"), "{text}");
    assert!(!text.contains("dependsOn"), "{text}");
}

#[test]
fn an_order_the_properties_do_not_show_becomes_depends_on() {
    let text = program(
        "  resources:\n    - id: role\n      type: aws:iam:Role\n      params: {name: app}\n    - id: policy\n      type: aws:iam:Policy\n      params: {name: app}\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1, instanceType: t3.micro}\n      dependsOn:\n        - resource: role\n        - resource: policy\n",
    );
    assert!(
        text.contains("    options:\n      dependsOn:\n        - ${policy}\n        - ${role}\n"),
        "{text}"
    );
}

#[test]
fn a_stated_order_joins_the_options_the_author_wrote() {
    let text = program(
        "  resources:\n    - id: role\n      type: aws:iam:Role\n      params: {name: app}\n    - id: key\n      type: aws:kms:Key\n      params: {}\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        ami: ami-1\n        resourceOptions:\n          protect: true\n          dependsOn: [\"${key}\"]\n      dependsOn:\n        - resource: role\n        - resource: key\n",
    );
    // `key` is already there, by the author's hand, and is not repeated.
    assert!(
        text.contains(
            "    options:\n      dependsOn:\n        - ${key}\n        - ${role}\n      protect: true\n"
        ),
        "{text}"
    );
    assert!(!text.contains("resourceOptions"), "{text}");
}

#[test]
fn an_explicit_provider_is_a_resource_and_is_handed_over_whole() {
    let text = program(
        "  resources:\n    - id: west\n      type: pulumi:providers:aws\n      params: {region: us-west-2}\n    - id: bucket\n      type: aws:s3:Bucket\n      params:\n        bucket: logs\n        resourceOptions:\n          provider: ${west}\n",
    );
    assert!(
        text.contains(
            "  west:\n    type: pulumi:providers:aws\n    properties:\n      region: us-west-2\n"
        ),
        "{text}"
    );
    assert!(text.contains("      provider: ${west}\n"), "{text}");
}

#[test]
fn a_function_call_takes_arguments_and_options() {
    let text = program(
        "  resources:\n    - id: west\n      type: pulumi:providers:aws\n      params: {region: us-west-2}\n    - id: ubuntu\n      type: invoke.aws:ec2:getAmi\n      params:\n        mostRecent: true\n        invokeOptions:\n          provider: ${west}\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        ami: ${ubuntu.id}\n",
    );
    assert!(
        text.contains(
            "variables:\n  ubuntu:\n    fn::invoke:\n      function: aws:ec2:getAmi\n      arguments:\n        mostRecent: true\n      options:\n        provider: ${west}\n"
        ),
        "{text}"
    );
    assert!(text.contains("      ami: ${ubuntu.id}\n"), "{text}");
}

#[test]
fn pulumis_functions_pass_through_as_written() {
    let text = program(
        "  resources:\n    - id: db\n      type: aws:rds:Instance\n      params:\n        password:\n          fn::secret: hunter2\n        tags:\n          fn::fromJSON: '{\"a\": 1}'\n",
    );
    assert!(
        text.contains("      password:\n        fn::secret: hunter2\n"),
        "{text}"
    );
    assert!(
        text.contains("        fn::fromJSON: '{\"a\": 1}'\n"),
        "{text}"
    );
}

#[test]
fn text_that_only_looks_like_a_reference_stays_literal() {
    let text = program(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        userData: \"echo $${HOME} for $5\"\n        tags:\n          Name: web-${pulumi.stack}\n",
    );
    // Pulumi reads `$$` as `$`, so every literal dollar is doubled.
    assert!(text.contains("userData: echo $${HOME} for $$5\n"), "{text}");
    // Pulumi's own names are handed over as written.
    assert!(text.contains("Name: web-${pulumi.stack}\n"), "{text}");
}

#[test]
fn a_reference_to_nothing_is_refused_at_compile_time() {
    let err = refusal(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        subnetId: ${subnett.id}\n",
    );
    assert_eq!(err.rule, "invalid-reference");
    assert_eq!(err.target, "pulumi");
    assert_eq!(err.resource, "vm");
    assert_eq!(
        err.msg,
        "param \"subnetId\": ${subnett.id} refers to \"subnett\", which is not a resource in this document"
    );
    assert_eq!(err.pos.file, "infra.yaml");

    let err = refusal(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n  outputs:\n    - name: ip\n      value: ${vn.publicIp}\n",
    );
    assert_eq!(
        err.msg,
        "output \"ip\": ${vn.publicIp} refers to \"vn\", which is not a resource in this document"
    );

    // A reference inside an option is checked like any other.
    let err = refusal(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        resourceOptions:\n          provider: ${wst}\n",
    );
    assert_eq!(err.rule, "invalid-reference");
}

#[test]
fn an_expression_pulumi_yaml_cannot_evaluate_is_refused() {
    let err = refusal(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        ami: ${upper(var.image)}\n",
    );
    assert_eq!(err.rule, "invalid-reference");
    assert_eq!(
        err.msg,
        "param \"ami\": ${upper(var.image)} is not a reference. Pulumi YAML reads only a name \
         and its properties inside ${}; anything computed is written as one of its fn:: functions"
    );
}

#[test]
fn a_type_that_is_not_pulumis_is_refused() {
    for t in [
        "package",
        "aws_instance",
        "AWS::EC2::Instance",
        "invoke.getAmi",
    ] {
        let err = refusal(&format!(
            "  resources:\n    - id: thing\n      type: \"{t}\"\n      params: {{name: nginx}}\n"
        ));
        assert_eq!(err.rule, "unsupported-resource-type", "{t}");
        assert_eq!(
            err.msg,
            format!(
                "{t:?} is not a Pulumi type. Use a provider's own type token, such as \
                 aws:ec2:Instance, or one of: config, stack, invoke.<function>"
            )
        );
    }
}

#[test]
fn absent_is_refused_with_what_to_do_instead() {
    let err = refusal(
        "  resources:\n    - id: old\n      type: aws:ec2:Instance\n      state: absent\n      params: {ami: ami-1}\n",
    );
    assert_eq!(err.rule, "unsupported-state");
    assert!(
        err.msg.contains("remove the resource from the document"),
        "{}",
        err.msg
    );
}

#[test]
fn a_replace_notify_becomes_the_replacement_trigger() {
    let spec = "  resources:\n    - id: cert\n      type: aws:acm:Certificate\n      params: {domainName: example.com}\n      notifies:\n        - resource: lb\n          action: replace\n    - id: lb\n      type: aws:lb:LoadBalancer\n      params: {name: web}\n";
    let emitted = compile(spec).unwrap();
    let text = &emitted.artifact.files["Pulumi.yaml"];
    assert!(
        text.contains("    options:\n      replacementTrigger:\n        cert:\n          domainName: example.com\n"),
        "{text}"
    );
    assert_eq!(emitted.warnings[0].resource, "lb");
    assert!(
        emitted.warnings[0]
            .msg
            .contains("is replaced whenever \"cert\" changes"),
        "{}",
        emitted.warnings[0].msg
    );
}

#[test]
fn a_notify_pulumi_cannot_express_is_refused() {
    let err = refusal(
        "  resources:\n    - id: cert\n      type: aws:acm:Certificate\n      params: {domainName: example.com}\n      notifies:\n        - resource: lb\n          action: reload\n    - id: lb\n      type: aws:lb:LoadBalancer\n      params: {name: web}\n",
    );
    assert_eq!(err.rule, "unsupported-action");
    assert_eq!(err.resource, "cert");
    assert!(err.msg.contains("(supported: replace)"), "{}", err.msg);
}

#[test]
fn the_stack_resource_holds_the_deployments_settings() {
    assert_eq!(
        settings("  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n"),
        "{\n  \"backend\": \"\",\n  \"project\": \"net\",\n  \"secretsProvider\": \"\",\n  \"stack\": \"dev\"\n}\n"
    );

    let spec = "  resources:\n    - id: deployment\n      type: stack\n      params:\n        name: acme/prod\n        backend: s3://acme-state\n        secretsProvider: awskms://alias/pulumi\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n";
    assert_eq!(
        settings(spec),
        "{\n  \"backend\": \"s3://acme-state\",\n  \"project\": \"net\",\n  \"secretsProvider\": \"awskms://alias/pulumi\",\n  \"stack\": \"acme/prod\"\n}\n"
    );
    let text = program(spec);
    assert!(
        text.contains("backend:\n  url: s3://acme-state\n"),
        "{text}"
    );
    // The stack is not part of the program.
    assert!(!text.contains("deployment"), "{text}");
}

#[test]
fn the_stacks_settings_are_checked() {
    let stack = |params: &str| {
        refusal(&format!(
            "  resources:\n    - id: deployment\n      type: stack\n      params: {params}\n"
        ))
    };
    let err = stack("{name: prod, region: us-east-1}");
    assert_eq!(err.rule, "invalid-param");
    assert_eq!(
        err.msg,
        "a stack has no setting \"region\" (settings: backend, name, secretsProvider)"
    );
    assert_eq!(stack("{name: 7}").rule, "invalid-param");
    assert_eq!(stack("{name: prod eu}").rule, "invalid-name");
    assert!(stack("{name: \"${vm.id}\"}")
        .msg
        .contains("must be plain text"));

    let err = refusal(
        "  resources:\n    - id: one\n      type: stack\n      params: {name: a}\n    - id: two\n      type: stack\n      params: {name: b}\n",
    );
    assert_eq!(err.rule, "duplicate-resource");
    assert_eq!(err.resource, "two");

    let err = refusal(
        "  resources:\n    - id: deployment\n      type: stack\n      params: {name: prod}\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        tags: {Stack: \"${deployment.name}\"}\n",
    );
    assert!(err.msg.contains("${pulumi.stack}"), "{}", err.msg);
}

#[test]
fn a_configuration_value_is_declared_and_read_by_name() {
    let text = program(
        "  resources:\n    - id: size\n      type: config\n      params: {name: instanceType, type: string, default: t3.small}\n    - id: token\n      type: config\n      params: {type: string, secret: true}\n    - id: region\n      type: config\n      params: {name: \"aws:region\", value: us-east-1}\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        instanceType: ${size}\n        userData: ${token}\n",
    );
    assert!(
        text.contains(
            "config:\n  instanceType:\n    default: t3.small\n    type: string\n  token:\n    secret: true\n    type: string\n  aws:region:\n    value: us-east-1\n"
        ),
        "{text}"
    );
    assert!(text.contains("instanceType: ${instanceType}\n"), "{text}");
    assert!(text.contains("userData: ${token}\n"), "{text}");
}

#[test]
fn a_configuration_values_declaration_is_checked() {
    let config = |params: &str| {
        refusal(&format!(
            "  resources:\n    - id: size\n      type: config\n      params: {params}\n    - id: vm\n      type: aws:ec2:Instance\n      params: {{ami: ami-1}}\n"
        ))
    };
    let err = config("{}");
    assert_eq!(err.rule, "missing-param");
    let err = config("{type: string, defualt: x}");
    assert_eq!(err.rule, "invalid-param");
    assert!(err.msg.contains("\"defualt\""), "{}", err.msg);
    let err = config("{name: \"aws:region\", type: string}");
    assert!(err.msg.contains("takes only \"value\""), "{}", err.msg);
    let err = config("{type: string, default: \"${vm.id}\"}");
    assert_eq!(err.rule, "invalid-reference");

    // A provider's setting is the provider's to read.
    let err = refusal(
        "  resources:\n    - id: region\n      type: config\n      params: {name: \"aws:region\", value: us-east-1}\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        availabilityZone: ${region}a\n",
    );
    assert!(
        err.msg.contains("only the provider reads it"),
        "{}",
        err.msg
    );
}

#[test]
fn names_that_pulumi_would_not_accept_are_refused() {
    let err = refusal(
        "  resources:\n    - id: size\n      type: config\n      params: {name: vm, type: string}\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n",
    );
    assert_eq!(err.rule, "duplicate-resource");
    assert_eq!(err.resource, "vm");

    let err = refusal(
        "  resources:\n    - id: pulumi\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n",
    );
    assert_eq!(err.rule, "invalid-name");

    let err = refusal(
        "  resources:\n    - id: size\n      type: config\n      params: {name: instance type, type: string}\n",
    );
    assert_eq!(err.rule, "invalid-name");
    assert!(err.msg.starts_with("name \"instance type\""), "{}", err.msg);
}

#[test]
fn only_resources_can_be_ordered_by_hand() {
    let err = refusal(
        "  resources:\n    - id: size\n      type: config\n      params: {type: string, default: small}\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n      dependsOn:\n        - resource: size\n",
    );
    assert_eq!(err.rule, "unsupported-dependency");
    assert!(
        err.msg.starts_with("\"size\" is a configuration value"),
        "{}",
        err.msg
    );

    let err = refusal(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n    - id: zones\n      type: invoke.aws:getAvailabilityZones\n      params: {}\n      dependsOn:\n        - resource: vm\n",
    );
    assert_eq!(err.rule, "unsupported-dependency");
    assert!(
        err.msg.starts_with("\"zones\" is a function call"),
        "{}",
        err.msg
    );

    let err = refusal(
        "  resources:\n    - id: deployment\n      type: stack\n      params: {name: prod}\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n      dependsOn:\n        - resource: deployment\n",
    );
    assert_eq!(err.rule, "unsupported-dependency");

    // An order a reference already implies is fine for any of them.
    let text = program(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n    - id: eni\n      type: invoke.aws:ec2:getNetworkInterface\n      params:\n        id: ${vm.primaryNetworkInterfaceId}\n      dependsOn:\n        - resource: vm\n",
    );
    assert!(!text.contains("dependsOn"), "{text}");
}

#[test]
fn options_must_be_a_map() {
    let err = refusal(
        "  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        resourceOptions: protect\n",
    );
    assert_eq!(err.rule, "invalid-param");
    assert_eq!(
        err.msg,
        "param \"resourceOptions\" must be a map of Pulumi's options, not a string"
    );

    let err = refusal(
        "  resources:\n    - id: role\n      type: aws:iam:Role\n      params: {}\n    - id: vm\n      type: aws:ec2:Instance\n      params:\n        resourceOptions:\n          dependsOn: ${role}\n      dependsOn:\n        - resource: other\n    - id: other\n      type: aws:iam:Role\n      params: {}\n",
    );
    assert_eq!(err.rule, "invalid-param");
    assert_eq!(err.msg, "the resource option \"dependsOn\" must be a list");
}

// A document name Pulumi cannot use is one the core refuses first (issue 133:
// every name of letters, digits, `.`, `_` and `-` is a Pulumi project name),
// so the plugin's own check is covered by its unit test alone.
#[test]
fn runtime_when_is_refused() {
    let text = "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: net\nspec:\n  target: pulumi\n  resources:\n    - id: vm\n      type: aws:ec2:Instance\n      params: {ami: ami-1}\n";
    let mut graph = graph_from_text("infra.yaml", text, "pulumi");
    graph.resources[0].runtime_when = "facts.os == 'linux'".to_owned();
    let err = emit(&graph).unwrap_err();
    assert_eq!(err.rule, "unsupported-runtime-condition");
}

/// The user documentation shows the example and what it compiles to. Both are
/// compared with the real files, so the page cannot drift from the plugin.
#[test]
fn the_documentation_shows_the_real_example_and_its_real_output() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let read = |path: &str| {
        std::fs::read_to_string(root.join(path)).unwrap_or_else(|e| panic!("reading {path}: {e}"))
    };
    let page = read("docs/targets/pulumi.md");

    let compiled = read("plugins/pulumi/testdata/pets.Pulumi_yaml");
    assert!(
        page.contains(&format!("```yaml\n{compiled}```")),
        "docs/targets/pulumi.md does not show what pets.yaml compiles to"
    );

    // The example on the page is the example file without its comments.
    let example: String = read("examples/pulumi/pets.yaml")
        .lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .map(|line| format!("{line}\n"))
        .collect();
    assert!(
        page.contains(&format!("```yaml\n{example}```")),
        "docs/targets/pulumi.md does not show examples/pulumi/pets.yaml as it is"
    );
}

// ---- secrets ------------------------------------------------------------

#[test]
fn a_secret_in_a_param_is_a_secret_configuration_value_the_runner_sets_from_stdin() {
    let text = "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: pets\nspec:\n  target: pulumi\n  resources:\n    - id: pet\n      type: random:index:RandomPet\n      params:\n        prefix: placeholder\n        length: 2\n";
    let mut graph = graph_from_text("pets.yaml", text, "pulumi");
    secret_in_param(&mut graph, "pet", "prefix", "db_password");
    let emitted = emit(&graph).unwrap();
    let program = &emitted.artifact.files["Pulumi.yaml"];
    assert!(
        program.contains(
            "config:\n  meridian_secret_db_password:\n    secret: true\n    type: string\n"
        ),
        "{program}"
    );
    assert!(
        program.contains("prefix: ${meridian_secret_db_password}"),
        "{program}"
    );
    assert!(!program.contains("(secret "), "{program}");
    assert!(!program.contains("dependsOn"), "{program}");
    assert_eq!(
        meridian_target_pulumi::secret_key("db_password"),
        "meridian_secret_db_password"
    );
    assert_eq!(
        meridian_target_pulumi::secret_reference("db_password"),
        "${meridian_secret_db_password}"
    );
    assert!(Pulumi.capabilities().secrets);
}

#[test]
fn a_secret_in_the_stacks_settings_or_a_configuration_declaration_is_refused() {
    let text = "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: pets\nspec:\n  target: pulumi\n  resources:\n    - id: deployment\n      type: stack\n      params:\n        name: prod\n    - id: prefix\n      type: config\n      params:\n        type: string\n        default: web\n    - id: pet\n      type: random:index:RandomPet\n      params:\n        prefix: ${prefix}\n";
    for (id, param) in [("deployment", "name"), ("prefix", "default")] {
        let mut graph = graph_from_text("pets.yaml", text, "pulumi");
        secret_in_param(&mut graph, id, param, "db_password");
        let err = emit(&graph).unwrap_err();
        assert_eq!(err.rule, "unsupported-secret-place", "{id}");
        assert!(
            err.msg.starts_with(&format!("param {param:?} of the")),
            "{}",
            err.msg
        );
    }
}

#[test]
fn a_cloud_credential_leaves_nothing_in_the_program_and_a_role_is_refused() {
    let spec = |kind: &str, fields: &str| {
        format!(
            "  secrets:\n    - name: cloud_secret\n      from: env\n      key: CLOUD_SECRET\n  \
             credentials:\n    - {{name: prod, type: {kind}, {fields}}}\n  \
             endpoint: {{type: cloud, credential: prod}}\n  \
             resources:\n    - id: logs\n      type: aws:s3/bucket:Bucket\n      params: {{bucket: logs}}\n"
        )
    };
    let compiled = compile(&spec(
        "gcp",
        "project: shop, serviceAccountKey: \"${{ secret.cloud_secret }}\"",
    ))
    .unwrap();
    let text: String = compiled.artifact.files.values().cloned().collect();
    for part in ["shop", "cloud_secret", "prod"] {
        assert!(!text.contains(part), "{part} is in the program:\n{text}");
    }
    // A credential of another kind is the core's refusal; what the providers
    // cannot take of a cloud credential is the plugin's.
    let err = refusal(&spec("aws", "roleArn: \"arn:aws:iam::1:role/x\""));
    assert_eq!(err.rule, "unsupported-credential");
    assert!(
        err.msg
            .starts_with("the credential \"prod\": pulumi takes no roleArn from Meridian"),
        "{}",
        err.msg
    );
}

#[test]
fn adopt_becomes_the_import_option() {
    let text = program(
        "  resources:\n    - id: logs\n      type: aws:s3/bucket:Bucket\n      adopt: example-logs\n      params:\n        bucket: example-logs\n        resourceOptions: {protect: true}\n",
    );
    assert!(
        text.contains("    options:\n      import: example-logs\n      protect: true\n"),
        "{text}"
    );
}

#[test]
fn adopt_that_contradicts_the_import_option_is_refused() {
    let e = refusal(
        "  resources:\n    - id: logs\n      type: aws:s3/bucket:Bucket\n      adopt: example-logs\n      params:\n        resourceOptions: {import: other-logs}\n",
    );
    assert_eq!(e.rule, "invalid-adopt", "{e}");
    // Saying the same thing twice is not a contradiction.
    program(
        "  resources:\n    - id: logs\n      type: aws:s3/bucket:Bucket\n      adopt: example-logs\n      params:\n        resourceOptions: {import: example-logs}\n",
    );
}

#[test]
fn adopt_on_a_configuration_value_or_a_provider_is_refused() {
    for (r#type, params) in [
        ("config", "{type: string}"),
        ("pulumi:providers:aws", "{region: us-east-1}"),
    ] {
        let e = refusal(&format!(
            "  resources:\n    - id: x\n      type: {type}\n      adopt: whatever\n      params: {params}\n"
        ));
        assert_eq!(e.rule, "invalid-adopt", "{e}");
    }
}

// ---- the common infrastructure types ----

#[test]
fn the_common_types_compile_to_their_golden_program_on_every_cloud() {
    for name in ["web-pulumi-aws", "web-pulumi-azure", "web-pulumi-gcp"] {
        let graph = graph_from_file(&format!("examples/common/{name}.yaml"), "pulumi");
        assert_golden(&golden(), &format!("common-{name}"), &emit(&graph).unwrap());
    }
}

const NET: &str = "    - id: net\n      type: network\n      params: {cidr: 10.0.0.0/16}\n";

#[test]
fn the_cloud_is_the_one_package_the_document_uses() {
    let text = program(&format!(
        "  settings:\n    resourceGroup: rg\n  resources:\n    - id: loc\n      type: config\n      params: {{name: azure-native:location, value: westeurope}}\n{NET}"
    ));
    assert!(
        text.contains("azure-native:network:VirtualNetwork"),
        "{text}"
    );
    let text = program(&format!(
        "  resources:\n    - id: bucket\n      type: aws:s3:BucketV2\n{NET}"
    ));
    assert!(text.contains("aws:ec2:Vpc"), "{text}");
}

#[test]
fn a_document_that_does_not_say_its_cloud_is_refused_with_how_to_say_it() {
    let err = refusal(&format!("  resources:\n{NET}"));
    assert_eq!(err.target, "pulumi");
    assert_eq!(err.rule, "missing-resource");
    assert!(err.msg.contains("spec.settings.cloud"), "{}", err.msg);
}

#[test]
fn an_azure_resource_needs_the_resource_group_and_takes_its_location_otherwise() {
    let err = refusal(&format!(
        "  settings:\n    cloud: azure\n  resources:\n{NET}"
    ));
    assert_eq!(err.rule, "missing-resource");
    assert!(err.msg.contains("resourceGroup"), "{}", err.msg);
    let text = program(&format!(
        "  settings:\n    cloud: azure\n    resourceGroup: rg\n  resources:\n{NET}"
    ));
    assert!(!text.contains("location"), "{text}");
}

#[test]
fn an_aws_image_by_family_is_an_ami_lookup_by_its_publisher() {
    let text = program(&format!(
        "  settings:\n    cloud: aws\n  resources:\n{NET}    - id: s\n      type: subnet\n      params: {{network: \"${{net}}\", cidr: 10.0.1.0/24}}\n    - id: vm\n      type: vm\n      params: {{subnet: \"${{s}}\", size: t3.micro, image: {{family: debian, version: \"12\"}}}}\n"
    ));
    assert!(text.contains("function: aws:ec2:getAmi"), "{text}");
    assert!(text.contains("\"136693071363\""), "{text}");
    assert!(text.contains("ami: ${vm_image.id}"), "{text}");
}

const GCP: &str = "  settings:\n    cloud: gcp\n    location: europe-west1\n  resources:\n";

#[test]
fn the_cloud_is_gcp_when_the_document_uses_the_gcp_package() {
    let text = program(&format!(
        "  settings:\n    location: europe-west1\n  resources:\n    - id: project\n      type: config\n      params: {{name: gcp:project, value: example-project}}\n{NET}"
    ));
    assert!(text.contains("type: gcp:compute:Network"), "{text}");
    let text = program(&format!("  settings:\n    cloud: gcp\n  resources:\n{NET}"));
    assert!(text.contains("autoCreateSubnetworks: false"), "{text}");
    assert!(text.contains("description: 10.0.0.0/16"), "{text}");
}

#[test]
fn both_cloud_messages_name_the_gcp_package() {
    let err = refusal(&format!("  resources:\n{NET}"));
    assert!(err.msg.contains("aws, azure-native or gcp"));
    assert!(err.msg.contains("(aws, azure or gcp)"));
    let err = refusal(&format!("  settings:\n    cloud: oci\n  resources:\n{NET}"));
    assert_eq!(err.rule, "invalid-setting");
    assert!(err.msg.contains("aws, azure or gcp"));
    assert!(err.msg.contains("gcp package"));
}

#[test]
fn a_gcp_vm_takes_the_size_image_zone_tags_key_and_address() {
    let text = program(&format!(
        "{GCP}{NET}    - id: web\n      type: subnet\n      params: {{network: \"${{net}}\", cidr: 10.0.1.0/24}}\n    - id: web_fw\n      type: firewall\n      params:\n        network: ${{net}}\n        rules: [{{port: \"22\", cidr: 203.0.113.0/24}}]\n    - id: web_ip\n      type: address\n      params: {{tags: {{env: dev}}}}\n    - id: my_vm\n      type: vm\n      params:\n        subnet: ${{web}}\n        firewalls: [\"${{web_fw}}\"]\n        address: ${{web_ip}}\n        size: {{cpus: 2, memoryGb: 4}}\n        image: {{family: debian, version: \"12\"}}\n        sshKey: ssh-ed25519 AAAA me\n        tags: {{env: dev}}\n"
    ));
    for want in [
        "type: gcp:compute:Instance",
        "name: my-vm",
        "machineType: e2-medium",
        "zone: europe-west1-b",
        "image: debian-cloud/debian-12",
        "subnetwork: ${web.id}",
        "natIp: ${web_ip.address}",
        "- meridian-web-fw",
        "ssh-keys: gceuser:ssh-ed25519 AAAA me",
        "name: web-ip",
        "region: europe-west1",
        "type: gcp:compute:Firewall",
        "name: web-fw-0",
        "targetTags:",
        "sourceRanges:",
        "allows:",
    ] {
        assert!(text.contains(want), "{want:?} not in\n{text}");
    }
    // Labels, not tags, on Google Cloud.
    assert!(text.contains("labels:\n        env: dev"), "{text}");
}

#[test]
fn a_gcp_outbound_rule_adds_the_deny_below_it() {
    let text = program(&format!(
        "{GCP}{NET}    - id: fw\n      type: firewall\n      params:\n        network: ${{net}}\n        rules: [{{direction: out, port: \"443\", cidr: 0.0.0.0/0}}]\n"
    ));
    assert!(text.contains("destinationRanges:"), "{text}");
    assert!(text.contains("name: fw-out-deny"), "{text}");
    assert!(text.contains("denies:"), "{text}");
    assert!(text.contains("priority: 65534"), "{text}");
}

#[test]
fn a_gcp_disk_store_and_record_are_the_gcp_types() {
    let text = program(&format!(
        "{GCP}    - id: files\n      type: objectStore\n      params: {{versioning: true}}\n    - id: data\n      type: disk\n      params: {{sizeGb: 20}}\n    - id: www\n      type: dnsRecord\n      params: {{zone: example-com, name: www, type: A, values: [203.0.113.7]}}\n"
    ));
    for want in [
        "type: gcp:storage:Bucket",
        "uniformBucketLevelAccess: true",
        "enabled: true",
        "type: gcp:compute:Disk",
        "type: pd-balanced",
        "zone: europe-west1-b",
        "function: gcp:dns:getManagedZone",
        "type: gcp:dns:RecordSet",
        "managedZone: ${www_zone.name}",
        "rrdatas:",
    ] {
        assert!(text.contains(want), "{want:?} not in\n{text}");
    }
}

#[test]
fn a_gcp_vm_a_disk_attaches_to_ignores_its_attached_disks() {
    let vm = format!(
        "{GCP}{NET}    - id: s\n      type: subnet\n      params: {{network: \"${{net}}\", cidr: 10.0.1.0/24}}\n    - id: vm\n      type: vm\n      params: {{subnet: \"${{s}}\", size: e2-small, image: my-image}}\n"
    );
    assert!(!program(&vm).contains("ignoreChanges"));
    let text = program(&format!(
        "{vm}    - id: data\n      type: disk\n      params: {{vm: \"${{vm}}\", sizeGb: 20}}\n"
    ));
    assert!(text.contains("type: gcp:compute:AttachedDisk"), "{text}");
    assert!(
        text.contains("options:\n      ignoreChanges:\n        - attachedDisks"),
        "{text}"
    );
}

#[test]
fn what_google_cloud_has_no_place_for_is_refused() {
    for (resources, param) in [
        (
            format!("{NET}    - id: s\n      type: subnet\n      params: {{network: \"${{net}}\", cidr: 10.0.1.0/24, public: true}}\n"),
            "public",
        ),
        (
            "    - id: net\n      type: network\n      params: {cidr: 10.0.0.0/16, location: europe-west1}\n".to_owned(),
            "location",
        ),
        (
            "    - id: net\n      type: network\n      params: {cidr: 10.0.0.0/16, tags: {env: dev}}\n".to_owned(),
            "tags",
        ),
    ] {
        let err = refusal(&format!("{GCP}{resources}"));
        assert_eq!(err.rule, "unsupported-param");
        assert!(err.msg.contains(param));
    }
    let err = refusal(&format!(
        "  settings:\n    cloud: gcp\n    resourceGroup: rg\n  resources:\n{NET}"
    ));
    assert_eq!(err.rule, "invalid-setting");
    let err = refusal(
        "  settings:\n    cloud: gcp\n  resources:\n    - id: d\n      type: disk\n      params: {sizeGb: 20}\n",
    );
    assert_eq!(err.rule, "missing-param");
}

#[test]
fn a_gcp_secret_key_is_joined_to_its_user_by_reference() {
    let text = format!(
        "apiVersion: meridian/v1\nkind: Infrastructure\nmetadata:\n  name: t\nspec:\n  target: pulumi\n{GCP}{NET}    - id: s\n      type: subnet\n      params: {{network: \"${{net}}\", cidr: 10.0.1.0/24}}\n    - id: vm\n      type: vm\n      params: {{subnet: \"${{s}}\", size: e2-small, image: debian-cloud/debian-12, user: ops, sshKey: placeholder}}\n"
    );
    let mut graph = graph_from_text("infra.yaml", &text, "pulumi");
    secret_in_param(&mut graph, "vm", "sshKey", "vm_key");
    let text = emit(&graph).unwrap().artifact.files["Pulumi.yaml"].clone();
    assert!(
        text.contains("ssh-keys: ops:${meridian_secret_vm_key}"),
        "{text}"
    );
    assert!(!text.contains("placeholder"), "{text}");
}

#[test]
fn default_tags_reach_every_common_resource_and_its_own_tags_win() {
    let text = program(
        "  settings:\n    cloud: aws\n    tags: {owner: platform, env: prod}\n  resources:\n    - id: net\n      type: network\n      params: {cidr: 10.0.0.0/16, tags: {env: test}}\n    - id: ip\n      type: address\n",
    );
    assert_eq!(text.matches("owner: platform").count(), 2, "{text}");
    assert_eq!(text.matches("env: test").count(), 1, "{text}");
    assert_eq!(text.matches("env: prod").count(), 1, "{text}");
    // Google Cloud: a label on the address, none on the network.
    let text = program(
        "  settings:\n    cloud: gcp\n    location: europe-west1\n    tags: {owner: platform}\n  resources:\n    - id: net\n      type: network\n      params: {cidr: 10.0.0.0/16}\n    - id: ip\n      type: address\n",
    );
    assert_eq!(text.matches("owner: platform").count(), 1, "{text}");
    let err = refusal(
        "  settings:\n    cloud: gcp\n    location: europe-west1\n    tags: {Owner: platform}\n  resources:\n    - id: ip\n      type: address\n",
    );
    assert_eq!(err.rule, "invalid-label");
}
