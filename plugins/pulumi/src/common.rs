//! Stage zero: the common infrastructure types (`network`, `subnet`,
//! `firewall`, `address`, `vm`, `disk`, `objectStore`, `dnsRecord`) become
//! resources of Pulumi's `aws`, `azure-native` or `gcp` package, before the
//! rest of the compile sees the document.
//!
//! The vocabulary and its checks are the SDK's ([`meridian_sdk::infra`]);
//! this module holds only the Pulumi mapping for each cloud. Which cloud a
//! document is aimed at is `spec.settings.cloud`, or, when that is not
//! given, the one cloud whose package the document already uses.

use std::collections::{BTreeMap, BTreeSet};

use meridian_sdk::infra::{
    self, asked_image, asked_size, closest_size, cloud_name, firewall_rules, helper, primary,
    referenced_id, Expansion,
};
use meridian_sdk::rules;
use meridian_sdk::{CompileError, Resource, ResourceGraph, Value};

use crate::NAME;

/// The keys this target reads in `spec.settings`.
pub const SETTINGS_KEYS: [&str; 4] = ["cloud", "location", "resourceGroup", "tags"];

/// The clouds the common types map to on this target, and the package of
/// each.
pub const CLOUDS: &[(&str, &str)] = &[("aws", "aws"), ("azure", "azure-native"), ("gcp", "gcp")];

/// AWS sizes, smallest first. The same table the Terraform and
/// CloudFormation targets use, so a document picks the same machine.
pub const AWS_SIZES: &[(&str, u32, f64)] = &[
    ("t3.nano", 2, 0.5),
    ("t3.micro", 2, 1.0),
    ("t3.small", 2, 2.0),
    ("t3.medium", 2, 4.0),
    ("t3.large", 2, 8.0),
    ("t3.xlarge", 4, 16.0),
    ("t3.2xlarge", 8, 32.0),
    ("m6i.4xlarge", 16, 64.0),
    ("m6i.8xlarge", 32, 128.0),
];

/// Azure sizes, smallest first. The same table the Terraform and Bicep
/// targets use.
pub const AZURE_SIZES: &[(&str, u32, f64)] = &[
    ("Standard_B1s", 1, 1.0),
    ("Standard_B1ms", 1, 2.0),
    ("Standard_B2s", 2, 4.0),
    ("Standard_B2ms", 2, 8.0),
    ("Standard_B4ms", 4, 16.0),
    ("Standard_B8ms", 8, 32.0),
    ("Standard_D16s_v5", 16, 64.0),
    ("Standard_D32s_v5", 32, 128.0),
];

/// The AMI owner and name pattern of each image, as the Terraform target
/// looks them up: the publisher's own account.
pub const AWS_IMAGES: &[(&str, &str, &str, &str)] = &[
    ("debian", "11", "136693071363", "debian-11-amd64-*"),
    ("debian", "12", "136693071363", "debian-12-amd64-*"),
    (
        "ubuntu",
        "22.04",
        "099720109477",
        "ubuntu/images/hvm-ssd/ubuntu-jammy-22.04-amd64-server-*",
    ),
    (
        "ubuntu",
        "24.04",
        "099720109477",
        "ubuntu/images/hvm-ssd-gp3/ubuntu-noble-24.04-amd64-server-*",
    ),
];

/// The marketplace image of each Azure image: publisher, offer, sku.
pub const AZURE_IMAGES: &[(&str, &str, &str, &str, &str)] = &[
    ("debian", "11", "Debian", "debian-11", "11-gen2"),
    ("debian", "12", "Debian", "debian-12", "12-gen2"),
    (
        "ubuntu",
        "22.04",
        "Canonical",
        "0001-com-ubuntu-server-jammy",
        "22_04-lts-gen2",
    ),
    ("ubuntu", "24.04", "Canonical", "ubuntu-24_04-lts", "server"),
];

/// The params of each common type this target takes, on any cloud.
pub fn params(name: &str) -> Vec<&'static str> {
    infra::common_params(name).iter().map(|(p, _)| *p).collect()
}

fn refuse(r: &Resource, rule: &rules::Rule, msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::for_resource(r, rule, msg)
    }
}

fn setting_error(msg: String) -> CompileError {
    CompileError {
        target: NAME.to_owned(),
        ..CompileError::at("", &Default::default(), &rules::INVALID_SETTING, msg)
    }
}

fn refuse_param(r: &Resource, name: &str, why: &str) -> CompileError {
    refuse(
        r,
        &rules::UNSUPPORTED_PARAM,
        format!(
            "param {name:?} of a {} cannot be expressed here: {why}",
            r.r#type
        ),
    )
}

/// The package a resource of the document already uses: `aws` for
/// `aws:ec2:Instance` or a config value `aws:region`.
fn package_of(r: &Resource) -> Option<&str> {
    let token = match r.r#type.as_str() {
        "config" => match r.params.get("name") {
            Some(Value::String(n)) => n.as_str(),
            _ => return None,
        },
        t => t.strip_prefix("invoke.").unwrap_or(t),
    };
    token
        .strip_prefix("pulumi:providers:")
        .or_else(|| token.split(':').next().filter(|_| token.contains(':')))
}

/// Which cloud the document's common resources map to.
fn cloud(graph: &ResourceGraph, first: &Resource) -> Result<&'static str, CompileError> {
    if let Some(value) = graph.settings.get("cloud") {
        return match CLOUDS.iter().find(|(c, _)| value.as_str() == Some(c)) {
            Some((c, _)) => Ok(c),
            None => Err(setting_error(format!(
                "spec.settings.cloud must be {} (the {} package), not {}",
                list(CLOUDS.iter().map(|(c, _)| *c), "or"),
                list(CLOUDS.iter().map(|(_, p)| *p), "and"),
                value.canonical()
            ))),
        };
    }
    let used: BTreeSet<&'static str> = graph
        .resources
        .iter()
        .filter_map(package_of)
        .filter_map(|p| CLOUDS.iter().find(|(_, pkg)| *pkg == p).map(|(c, _)| *c))
        .collect();
    match used.len() {
        1 => Ok(used.into_iter().next().expect("one")),
        n => Err(refuse(
            first,
            &rules::MISSING_RESOURCE,
            format!(
                "a {} is mapped to one cloud's resources, and this document {} the {} \
                 packages. Say which in spec.settings.cloud ({})",
                first.r#type,
                if n == 0 {
                    "uses none of"
                } else {
                    "uses more than one of"
                },
                list(CLOUDS.iter().map(|(_, p)| *p), "or"),
                list(CLOUDS.iter().map(|(c, _)| *c), "or"),
            ),
        )),
    }
}

/// `a, b or c`.
fn list<'a>(items: impl Iterator<Item = &'a str>, last: &str) -> String {
    let items: Vec<&str> = items.collect();
    match items.split_last() {
        Some((tail, head)) if !head.is_empty() => format!("{} {last} {tail}", head.join(", ")),
        _ => items.join(""),
    }
}

fn map(pairs: Vec<(&str, Value)>) -> BTreeMap<String, Value> {
    pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
}

fn reference(id: &str, attribute: &str) -> Value {
    Value::String(format!("${{{id}.{attribute}}}"))
}

fn param(r: &Resource, name: &str) -> Value {
    r.params.get(name).cloned().unwrap_or(Value::Null)
}

fn ref_param(r: &Resource, name: &str) -> Option<String> {
    r.params.get(name).and_then(referenced_id)
}

fn outputs(pairs: &[(&str, String)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn expansion(resources: Vec<Resource>, reads: &[(&str, String)]) -> Expansion {
    Expansion {
        resources,
        outputs: outputs(reads),
        order: Vec::new(),
    }
}

fn too_big(r: &Resource, cpus: u32, memory: f64, table: &[(&str, u32, f64)]) -> CompileError {
    let (largest, c, m) = table.last().expect("a size table is not empty");
    refuse(
        r,
        &rules::INVALID_PARAM,
        format!(
            "no size in the table has {cpus} processors and {memory} GB; the largest is \
             {largest} ({c} processors, {m} GB). Write the cloud's own size as text for a \
             larger machine"
        ),
    )
}

fn size(r: &Resource, table: &'static [(&'static str, u32, f64)]) -> Result<Value, CompileError> {
    let size = param(r, "size");
    Ok(match asked_size(&size) {
        Some((cpus, memory)) => Value::from(
            closest_size(table, cpus, memory).ok_or_else(|| too_big(r, cpus, memory, table))?,
        ),
        None => size,
    })
}

#[derive(Default)]
struct State {
    cloud: Option<&'static str>,
    gateways: BTreeSet<String>,
}

/// Replaces the common resources of the tree with the cloud's own.
pub(crate) fn lower(graph: &ResourceGraph) -> Result<ResourceGraph, CompileError> {
    let stamp = |e: CompileError| CompileError {
        target: NAME.to_owned(),
        ..e
    };
    let mut state = State::default();
    let lowered = infra::lower(graph, |r, graph| {
        infra::check_common(r).map_err(stamp)?;
        let cloud = match state.cloud {
            Some(c) => c,
            None => {
                let c = cloud(graph, r)?;
                state.cloud = Some(c);
                c
            }
        };
        match cloud {
            "aws" => aws(r, graph, &mut state),
            "gcp" => gcp(r, graph),
            _ => azure(r, graph),
        }
    })
    .map_err(stamp)?;
    if state.cloud.is_none() {
        for key in ["location", "resourceGroup"] {
            if graph.settings.contains_key(key) {
                return Err(setting_error(format!(
                    "spec.settings.{key} is read only for the common infrastructure types, and \
                     this document has none"
                )));
            }
        }
    }
    let mut seen = BTreeSet::new();
    for r in &lowered.resources {
        if !seen.insert(r.id.as_str()) {
            return Err(refuse(
                r,
                &rules::DUPLICATE_RESOURCE,
                format!(
                    "resource id {:?} is taken twice: a common type adds a resource under it. \
                     Rename the document's own resource",
                    r.id
                ),
            ));
        }
    }
    Ok(lowered)
}

// ---- AWS ----

/// Tags with the resource's name added under `Name`, the way the AWS
/// console shows a resource.
fn aws_tags(r: &Resource) -> Value {
    let mut tags = match r.params.get("tags") {
        Some(Value::Map(m)) => m.clone(),
        _ => BTreeMap::new(),
    };
    tags.entry("Name".to_owned())
        .or_insert_with(|| cloud_name(r));
    Value::Map(tags)
}

fn aws(r: &Resource, graph: &ResourceGraph, state: &mut State) -> Result<Expansion, CompileError> {
    if r.params.contains_key("location") && r.r#type != "subnet" && r.r#type != "disk" {
        return Err(refuse_param(
            r,
            "location",
            "on AWS a resource is in the region its provider is configured for (aws:region); \
             only a subnet and a disk take a location, an availability zone",
        ));
    }
    let id = r.id.as_str();
    let own_id = || vec![("id", format!("${{{id}.id}}"))];
    Ok(match r.r#type.as_str() {
        "network" => expansion(
            vec![primary(
                r,
                "aws:ec2:Vpc",
                map(vec![
                    ("cidrBlock", param(r, "cidr")),
                    ("enableDnsHostnames", Value::Bool(true)),
                    ("tags", aws_tags(r)),
                ]),
            )],
            &own_id(),
        ),
        "subnet" => {
            let network = ref_param(r, "network").unwrap_or_default();
            let public = matches!(r.params.get("public"), Some(Value::Bool(true)));
            let mut body = map(vec![
                ("vpcId", reference(&network, "id")),
                ("cidrBlock", param(r, "cidr")),
                ("mapPublicIpOnLaunch", Value::Bool(public)),
                ("tags", aws_tags(r)),
            ]);
            if let Some(zone) = r.params.get("location") {
                body.insert("availabilityZone".to_owned(), zone.clone());
            }
            let mut resources = Vec::new();
            if public {
                // One internet gateway per network; giving it the VPC
                // attaches it, so no ordering beyond the references is needed.
                let gateway = format!("{network}_gateway");
                if state.gateways.insert(network.clone()) {
                    let owner = graph
                        .resources
                        .iter()
                        .find(|n| n.id == network)
                        .unwrap_or(r);
                    let mut gw = helper(
                        owner,
                        "gateway",
                        "aws:ec2:InternetGateway",
                        map(vec![("vpcId", reference(&network, "id"))]),
                    );
                    gw.id = gateway.clone();
                    resources.push(gw);
                }
                resources.push(primary(r, "aws:ec2:Subnet", body));
                resources.push(helper(
                    r,
                    "routes",
                    "aws:ec2:RouteTable",
                    map(vec![
                        ("vpcId", reference(&network, "id")),
                        ("tags", aws_tags(r)),
                    ]),
                ));
                resources.push(helper(
                    r,
                    "routes_internet",
                    "aws:ec2:Route",
                    map(vec![
                        ("routeTableId", reference(&format!("{id}_routes"), "id")),
                        ("destinationCidrBlock", Value::from("0.0.0.0/0")),
                        ("gatewayId", reference(&gateway, "id")),
                    ]),
                ));
                resources.push(helper(
                    r,
                    "routes_link",
                    "aws:ec2:RouteTableAssociation",
                    map(vec![
                        ("subnetId", reference(id, "id")),
                        ("routeTableId", reference(&format!("{id}_routes"), "id")),
                    ]),
                ));
            } else {
                resources.push(primary(r, "aws:ec2:Subnet", body));
            }
            expansion(resources, &own_id())
        }
        "firewall" => {
            let network = ref_param(r, "network").unwrap_or_default();
            let mut resources = vec![primary(
                r,
                "aws:ec2:SecurityGroup",
                map(vec![
                    ("name", cloud_name(r)),
                    ("vpcId", reference(&network, "id")),
                    ("tags", aws_tags(r)),
                ]),
            )];
            let mut any_out = false;
            for (i, rule) in firewall_rules(r).iter().enumerate() {
                let (kind, suffix) = if rule.direction == "out" {
                    any_out = true;
                    ("aws:vpc:SecurityGroupEgressRule", format!("out_{i}"))
                } else {
                    ("aws:vpc:SecurityGroupIngressRule", format!("in_{i}"))
                };
                let mut body = map(vec![("securityGroupId", reference(id, "id"))]);
                let cidr_key = if rule.cidr.contains(':') {
                    "cidrIpv6"
                } else {
                    "cidrIpv4"
                };
                body.insert(cidr_key.to_owned(), Value::from(rule.cidr.as_str()));
                match (rule.protocol.as_str(), rule.ports) {
                    ("any", _) => {
                        body.insert("ipProtocol".to_owned(), Value::from("-1"));
                    }
                    ("icmp", _) => {
                        body.insert("ipProtocol".to_owned(), Value::from("icmp"));
                        body.insert("fromPort".to_owned(), Value::Int(-1));
                        body.insert("toPort".to_owned(), Value::Int(-1));
                    }
                    (protocol, ports) => {
                        let (from, to) = ports.unwrap_or((0, 65535));
                        body.insert("ipProtocol".to_owned(), Value::from(protocol));
                        body.insert("fromPort".to_owned(), Value::Int(from.into()));
                        body.insert("toPort".to_owned(), Value::Int(to.into()));
                    }
                }
                resources.push(helper(r, &suffix, kind, body));
            }
            if !any_out {
                // Pulumi, like Terraform, removes the allow-all rule AWS
                // gives a new security group, so the cloud's default is
                // written back.
                resources.push(helper(
                    r,
                    "out_all",
                    "aws:vpc:SecurityGroupEgressRule",
                    map(vec![
                        ("securityGroupId", reference(id, "id")),
                        ("cidrIpv4", Value::from("0.0.0.0/0")),
                        ("ipProtocol", Value::from("-1")),
                    ]),
                ));
            }
            expansion(resources, &own_id())
        }
        "address" => {
            if r.params.contains_key("name") {
                return Err(refuse_param(
                    r,
                    "name",
                    "an AWS elastic IP has no name; it is shown by its Name tag, which is the \
                     resource's id unless tags.Name is given",
                ));
            }
            expansion(
                vec![primary(
                    r,
                    "aws:ec2:Eip",
                    map(vec![("domain", Value::from("vpc")), ("tags", aws_tags(r))]),
                )],
                &[
                    ("address", format!("${{{id}.publicIp}}")),
                    ("id", format!("${{{id}.id}}")),
                ],
            )
        }
        "disk" => aws_disk(r, graph)?,
        "dnsRecord" => {
            let zone = param(r, "zone");
            let domain = zone.as_str().unwrap_or_default().to_owned();
            let (kind, values) = infra::dns_record(r);
            let records = if kind == "TXT" {
                infra::quoted_txt(&values)
            } else {
                values
            };
            expansion(
                vec![
                    helper(
                        r,
                        "zone",
                        "invoke.aws:route53:getZone",
                        map(vec![("name", zone)]),
                    ),
                    primary(
                        r,
                        "aws:route53:Record",
                        map(vec![
                            ("zoneId", reference(&format!("{id}_zone"), "zoneId")),
                            ("name", infra::dns_full_name(r, &domain)),
                            ("type", Value::String(kind)),
                            ("ttl", Value::Uint(infra::dns_ttl(r))),
                            ("records", Value::List(records)),
                        ]),
                    ),
                ],
                &own_id(),
            )
        }
        "objectStore" => {
            let mut resources = vec![primary(
                r,
                "aws:s3:BucketV2",
                map(vec![("bucket", cloud_name(r)), ("tags", aws_tags(r))]),
            )];
            if infra::versioning(r) {
                resources.push(helper(
                    r,
                    "versioning",
                    "aws:s3:BucketVersioningV2",
                    map(vec![
                        ("bucket", reference(id, "id")),
                        (
                            "versioningConfiguration",
                            Value::Map(map(vec![("status", Value::from("Enabled"))])),
                        ),
                    ]),
                ));
            }
            expansion(resources, &own_id())
        }
        "kubernetesCluster" => aws_cluster(r)?,
        _ => aws_vm(r)?,
    })
}

/// The device names an AWS data disk is attached as, in order.
const AWS_DEVICES: &str = "fghijklmnop";

fn aws_disk(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    let id = r.id.as_str();
    let vm = ref_param(r, "vm");
    let zone = match (r.params.get("location"), &vm) {
        (Some(zone), _) => zone.clone(),
        (None, Some(vm)) => reference(vm, "availabilityZone"),
        (None, None) => {
            return Err(refuse(
                r,
                &rules::MISSING_PARAM,
                "a disk on AWS is in an availability zone: give the param vm, or location \
                 (such as eu-west-1a)"
                    .to_owned(),
            ))
        }
    };
    let mut resources = vec![primary(
        r,
        "aws:ebs:Volume",
        map(vec![
            ("availabilityZone", zone),
            ("size", Value::Uint(infra::disk_size(r))),
            ("type", Value::from("gp3")),
            ("tags", aws_tags(r)),
        ]),
    )];
    if let Some(vm) = vm {
        let i = infra::disks_of(graph, &vm)
            .iter()
            .position(|d| d.id == r.id)
            .unwrap_or(0);
        let letter = AWS_DEVICES.chars().nth(i).ok_or_else(|| {
            refuse(
                r,
                &rules::INVALID_PARAM,
                format!(
                    "vm {vm:?} has more than {} disks; AWS names them /dev/sdf to /dev/sdp",
                    AWS_DEVICES.len()
                ),
            )
        })?;
        resources.push(helper(
            r,
            "attachment",
            "aws:ec2:VolumeAttachment",
            map(vec![
                ("deviceName", Value::String(format!("/dev/sd{letter}"))),
                ("volumeId", reference(id, "id")),
                ("instanceId", reference(&vm, "id")),
            ]),
        ));
    }
    Ok(expansion(resources, &[("id", format!("${{{id}.id}}"))]))
}

fn aws_vm(r: &Resource) -> Result<Expansion, CompileError> {
    if r.params.contains_key("user") {
        return Err(refuse_param(
            r,
            "user",
            "on AWS the image decides the login (ubuntu for Ubuntu, admin for Debian)",
        ));
    }
    let id = r.id.as_str();
    let mut resources = Vec::new();
    let mut body = map(vec![
        (
            "subnetId",
            reference(&ref_param(r, "subnet").unwrap_or_default(), "id"),
        ),
        ("instanceType", size(r, AWS_SIZES)?),
        ("tags", aws_tags(r)),
    ]);
    let image = param(r, "image");
    match asked_image(&image) {
        Some((family, version)) => {
            let (_, _, owner, pattern) = AWS_IMAGES
                .iter()
                .find(|(f, v, _, _)| *f == family && *v == version)
                .expect("the SDK accepts only images every cloud maps");
            resources.push(helper(
                r,
                "image",
                "invoke.aws:ec2:getAmi",
                map(vec![
                    ("mostRecent", Value::Bool(true)),
                    ("owners", Value::List(vec![Value::from(*owner)])),
                    (
                        "filters",
                        Value::List(vec![
                            Value::Map(map(vec![
                                ("name", Value::from("name")),
                                ("values", Value::List(vec![Value::from(*pattern)])),
                            ])),
                            Value::Map(map(vec![
                                ("name", Value::from("architecture")),
                                ("values", Value::List(vec![Value::from("x86_64")])),
                            ])),
                        ]),
                    ),
                ]),
            ));
            body.insert("ami".to_owned(), reference(&format!("{id}_image"), "id"));
        }
        None => {
            body.insert("ami".to_owned(), image);
        }
    }
    if let Some(Value::List(firewalls)) = r.params.get("firewalls") {
        body.insert(
            "vpcSecurityGroupIds".to_owned(),
            Value::List(
                firewalls
                    .iter()
                    .filter_map(referenced_id)
                    .map(|f| reference(&f, "id"))
                    .collect(),
            ),
        );
    }
    if let Some(key) = r.params.get("sshKey") {
        resources.push(helper(
            r,
            "key",
            "aws:ec2:KeyPair",
            map(vec![("keyName", cloud_name(r)), ("publicKey", key.clone())]),
        ));
        body.insert(
            "keyName".to_owned(),
            reference(&format!("{id}_key"), "keyName"),
        );
    }
    resources.push(primary(r, "aws:ec2:Instance", body));
    let public = match ref_param(r, "address") {
        Some(address) => {
            resources.push(helper(
                r,
                "address",
                "aws:ec2:EipAssociation",
                map(vec![
                    ("instanceId", reference(id, "id")),
                    ("allocationId", reference(&address, "id")),
                ]),
            ));
            format!("${{{address}.publicIp}}")
        }
        None => format!("${{{id}.publicIp}}"),
    };
    Ok(expansion(
        resources,
        &[
            ("id", format!("${{{id}.id}}")),
            ("privateAddress", format!("${{{id}.privateIp}}")),
            ("publicAddress", public),
        ],
    ))
}

// ---- Azure ----

// ---- kubernetesCluster ----

/// The cloud's own size for a node pool.
fn pool_size(
    r: &Resource,
    pool: &infra::NodePool,
    table: &'static [(&'static str, u32, f64)],
) -> Result<Value, CompileError> {
    Ok(match asked_size(&pool.size) {
        Some((cpus, memory)) => Value::from(
            closest_size(table, cpus, memory).ok_or_else(|| too_big(r, cpus, memory, table))?,
        ),
        None => pool.size.clone(),
    })
}

/// The AWS managed policies an EKS cluster's role and its nodes' role
/// carry: the same as on the Terraform and CloudFormation targets.
pub const EKS_CLUSTER_POLICIES: &[&str] = &["AmazonEKSClusterPolicy"];
pub const EKS_NODE_POLICIES: &[&str] = &[
    "AmazonEKSWorkerNodePolicy",
    "AmazonEKS_CNI_Policy",
    "AmazonEC2ContainerRegistryReadOnly",
];

/// An EKS cluster: its role, the cluster, a role for its nodes and one
/// managed node group per pool, as on the Terraform target. The identity
/// that runs `pulumi up` is the cluster's first administrator.
fn aws_cluster(r: &Resource) -> Result<Expansion, CompileError> {
    let id = r.id.as_str();
    let subnets = infra::cluster_subnets(r);
    if subnets.len() < 2 {
        return Err(refuse(
            r,
            &rules::MISSING_PARAM,
            "an EKS cluster is placed in at least two subnets in different availability zones: \
             give subnet as a list of two or more references"
                .to_owned(),
        ));
    }
    let subnet_ids = Value::List(subnets.iter().map(|s| reference(s, "id")).collect());
    let base = match r.params.get("name") {
        Some(Value::String(n)) => n.replace('_', "-"),
        _ => r.id.replace('_', "-"),
    };
    let role = |suffix: &str, service: &str| {
        helper(
            r,
            suffix,
            "aws:iam:Role",
            map(vec![
                ("name", Value::String(format!("{base}-{suffix}"))),
                (
                    "assumeRolePolicy",
                    Value::String(format!(
                        "{{\"Version\":\"2012-10-17\",\"Statement\":[{{\"Effect\":\"Allow\",\
                         \"Principal\":{{\"Service\":\"{service}\"}},\"Action\":\"sts:AssumeRole\"}}]}}"
                    )),
                ),
                ("tags", aws_tags(r)),
            ]),
        )
    };
    let attach = |suffix: &str, role: &str, policy: &str| {
        helper(
            r,
            suffix,
            "aws:iam:RolePolicyAttachment",
            map(vec![
                ("role", reference(&format!("{id}_{role}"), "name")),
                (
                    "policyArn",
                    Value::String(format!("arn:aws:iam::aws:policy/{policy}")),
                ),
            ]),
        )
    };
    let mut resources = vec![role("cluster", "eks.amazonaws.com")];
    let mut order = Vec::new();
    for (i, policy) in EKS_CLUSTER_POLICIES.iter().enumerate() {
        let suffix = format!("cluster_policy_{i}");
        resources.push(attach(&suffix, "cluster", policy));
        order.push((format!("{id}_{suffix}"), id.to_owned()));
    }
    let mut body = map(vec![
        ("name", cloud_name(r)),
        ("roleArn", reference(&format!("{id}_cluster"), "arn")),
        (
            "vpcConfig",
            Value::Map(map(vec![
                ("subnetIds", subnet_ids.clone()),
                ("endpointPrivateAccess", Value::Bool(true)),
                (
                    "endpointPublicAccess",
                    Value::Bool(!infra::private_cluster(r)),
                ),
            ])),
        ),
        (
            "accessConfig",
            Value::Map(map(vec![
                ("authenticationMode", Value::from("API")),
                ("bootstrapClusterCreatorAdminPermissions", Value::Bool(true)),
            ])),
        ),
        ("tags", aws_tags(r)),
    ]);
    if let Some(version) = r.params.get("version") {
        body.insert("version".to_owned(), version.clone());
    }
    resources.push(primary(r, "aws:eks:Cluster", body));
    resources.push(role("nodes", "ec2.amazonaws.com"));
    let mut node_policies = Vec::new();
    for (i, policy) in EKS_NODE_POLICIES.iter().enumerate() {
        let suffix = format!("nodes_policy_{i}");
        resources.push(attach(&suffix, "nodes", policy));
        node_policies.push(format!("{id}_{suffix}"));
    }
    for pool in infra::node_pools(r) {
        let (min, max) = pool.scale.unwrap_or((pool.count, pool.count));
        let suffix = format!("pool_{}", pool.name);
        resources.push(helper(
            r,
            &suffix,
            "aws:eks:NodeGroup",
            map(vec![
                ("clusterName", reference(id, "name")),
                ("nodeGroupName", Value::String(pool.name.clone())),
                ("nodeRoleArn", reference(&format!("{id}_nodes"), "arn")),
                ("subnetIds", subnet_ids.clone()),
                (
                    "instanceTypes",
                    Value::List(vec![pool_size(r, &pool, AWS_SIZES)?]),
                ),
                (
                    "scalingConfig",
                    Value::Map(map(vec![
                        ("desiredSize", Value::Uint(pool.count)),
                        ("minSize", Value::Uint(min)),
                        ("maxSize", Value::Uint(max)),
                    ])),
                ),
                ("tags", aws_tags(r)),
            ]),
        ));
        for attachment in &node_policies {
            order.push((attachment.clone(), format!("{id}_{suffix}")));
        }
    }
    // Pulumi YAML reads no region from a resource, so `location` is not
    // read here; the stack's aws:region is where the cluster is.
    Ok(Expansion {
        resources,
        outputs: outputs(&[
            ("ca", format!("${{{id}.certificateAuthority.data}}")),
            ("endpoint", format!("${{{id}.endpoint}}")),
            ("id", format!("${{{id}.id}}")),
            ("name", format!("${{{id}.name}}")),
        ]),
        order,
    })
}

/// An AKS cluster with Microsoft Entra ID sign-in and Azure RBAC, as on
/// the Bicep target: every pool is an agent pool profile, the first the
/// system pool, and nobody is made its administrator.
fn azure_cluster(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    let id = r.id.as_str();
    let subnets = infra::cluster_subnets(r);
    if subnets.len() > 1 {
        return Err(refuse_param(
            r,
            "subnet",
            "a cluster on Azure places its nodes in one subnet; give one reference, not a list",
        ));
    }
    let mut pools = Vec::new();
    for (i, pool) in infra::node_pools(r).iter().enumerate() {
        let mut profile = map(vec![
            ("name", Value::String(pool.name.clone())),
            ("mode", Value::from(if i == 0 { "System" } else { "User" })),
            ("osType", Value::from("Linux")),
            ("vmSize", pool_size(r, pool, AZURE_SIZES)?),
            ("count", Value::Uint(pool.count)),
        ]);
        if let Some((min, max)) = pool.scale {
            profile.insert("enableAutoScaling".to_owned(), Value::Bool(true));
            profile.insert("minCount".to_owned(), Value::Uint(min));
            profile.insert("maxCount".to_owned(), Value::Uint(max));
        }
        if let Some(subnet) = subnets.first() {
            profile.insert("vnetSubnetID".to_owned(), reference(subnet, "id"));
        }
        pools.push(Value::Map(profile));
    }
    let dns_prefix = match r.params.get("name") {
        Some(Value::String(n)) => n.replace('_', "-"),
        _ => r.id.replace('_', "-"),
    };
    let private = infra::private_cluster(r);
    let mut body = with(
        azure_place(r, graph, true)?,
        vec![
            ("resourceName", cloud_name(r)),
            (
                "identity",
                Value::Map(map(vec![("type", Value::from("SystemAssigned"))])),
            ),
            ("dnsPrefix", Value::String(dns_prefix)),
            ("enableRBAC", Value::Bool(true)),
            ("disableLocalAccounts", Value::Bool(true)),
            (
                "aadProfile",
                Value::Map(map(vec![
                    ("managed", Value::Bool(true)),
                    ("enableAzureRBAC", Value::Bool(true)),
                ])),
            ),
            (
                "apiServerAccessProfile",
                Value::Map(map(vec![("enablePrivateCluster", Value::Bool(private))])),
            ),
            ("agentPoolProfiles", Value::List(pools)),
        ],
    );
    if let Some(version) = r.params.get("version") {
        body.insert("kubernetesVersion".to_owned(), version.clone());
    }
    let fqdn = if private { "privateFQDN" } else { "fqdn" };
    // The certificate authority is only in the credentials Azure lists for
    // the cluster, which the stack's outputs would keep, so `ca` is not read.
    Ok(expansion(
        vec![primary(
            r,
            "azure-native:containerservice:ManagedCluster",
            body,
        )],
        &[
            ("endpoint", format!("https://${{{id}.{fqdn}}}:443")),
            ("id", format!("${{{id}.id}}")),
            ("location", format!("${{{id}.location}}")),
            ("name", format!("${{{id}.name}}")),
        ],
    ))
}

fn text_setting(graph: &ResourceGraph, key: &str) -> Result<Option<Value>, CompileError> {
    match graph.settings.get(key) {
        None => Ok(None),
        Some(v @ Value::String(_)) => Ok(Some(v.clone())),
        Some(other) => Err(setting_error(format!(
            "spec.settings.{key} must be text, not {}",
            other.describe()
        ))),
    }
}

/// The resource group, and the location unless `located` is false: where
/// every Azure resource goes. A resource with no location of its own and no
/// `spec.settings.location` is placed at its resource group's location, as
/// azure-native does when none is given.
fn azure_place(
    r: &Resource,
    graph: &ResourceGraph,
    located: bool,
) -> Result<BTreeMap<String, Value>, CompileError> {
    let group = text_setting(graph, "resourceGroup")?.ok_or_else(|| {
        refuse(
            r,
            &rules::MISSING_RESOURCE,
            format!(
                "a {} on Azure is created in a resource group: name it in \
                 spec.settings.resourceGroup",
                r.r#type
            ),
        )
    })?;
    let mut body = map(vec![("resourceGroupName", group)]);
    if located {
        let location = match r.params.get("location") {
            Some(l) => Some(l.clone()),
            None => text_setting(graph, "location")?,
        };
        if let Some(location) = location {
            body.insert("location".to_owned(), location);
        }
        if let Some(tags) = r.params.get("tags") {
            body.insert("tags".to_owned(), tags.clone());
        }
    }
    Ok(body)
}

fn with(mut body: BTreeMap<String, Value>, more: Vec<(&str, Value)>) -> BTreeMap<String, Value> {
    for (k, v) in more {
        body.insert(k.to_owned(), v);
    }
    body
}

fn azure(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    let id = r.id.as_str();
    let own_id = || vec![("id", format!("${{{id}.id}}"))];
    Ok(match r.r#type.as_str() {
        "network" => expansion(
            vec![primary(
                r,
                "azure-native:network:VirtualNetwork",
                with(
                    azure_place(r, graph, true)?,
                    vec![
                        ("virtualNetworkName", cloud_name(r)),
                        (
                            "addressSpace",
                            Value::Map(map(vec![(
                                "addressPrefixes",
                                Value::List(vec![param(r, "cidr")]),
                            )])),
                        ),
                    ],
                ),
            )],
            &own_id(),
        ),
        "subnet" => {
            if matches!(r.params.get("public"), Some(Value::Bool(true))) {
                return Err(refuse_param(
                    r,
                    "public",
                    "an Azure subnet gives no machine a public address of its own; attach an \
                     address resource to the vm instead",
                ));
            }
            if meridian_sdk::infra::authored_tags(r, graph) {
                return Err(refuse_param(r, "tags", "an Azure subnet carries no tags"));
            }
            if r.params.contains_key("location") {
                return Err(refuse_param(
                    r,
                    "location",
                    "an Azure subnet is wherever its network is; give the network the location",
                ));
            }
            let network = ref_param(r, "network").unwrap_or_default();
            expansion(
                vec![primary(
                    r,
                    "azure-native:network:Subnet",
                    with(
                        azure_place(r, graph, false)?,
                        vec![
                            ("subnetName", cloud_name(r)),
                            ("virtualNetworkName", reference(&network, "name")),
                            ("addressPrefix", param(r, "cidr")),
                        ],
                    ),
                )],
                &own_id(),
            )
        }
        "firewall" => {
            let rules: Vec<Value> = firewall_rules(r)
                .iter()
                .enumerate()
                .map(|(i, rule)| Value::Map(azure_rule(i, rule)))
                .collect();
            expansion(
                vec![primary(
                    r,
                    "azure-native:network:NetworkSecurityGroup",
                    with(
                        azure_place(r, graph, true)?,
                        vec![
                            ("networkSecurityGroupName", cloud_name(r)),
                            ("securityRules", Value::List(rules)),
                        ],
                    ),
                )],
                &own_id(),
            )
        }
        "address" => expansion(
            vec![primary(
                r,
                "azure-native:network:PublicIPAddress",
                with(
                    azure_place(r, graph, true)?,
                    vec![
                        ("publicIpAddressName", cloud_name(r)),
                        (
                            "sku",
                            Value::Map(map(vec![("name", Value::from("Standard"))])),
                        ),
                        ("publicIPAllocationMethod", Value::from("Static")),
                    ],
                ),
            )],
            &[
                ("address", format!("${{{id}.ipAddress}}")),
                ("id", format!("${{{id}.id}}")),
            ],
        ),
        "dnsRecord" => {
            let (kind, values) = infra::dns_record(r);
            let (key, answers) = match kind.as_str() {
                "CNAME" => (
                    "cnameRecord",
                    Value::Map(map(vec![(
                        "cname",
                        values.into_iter().next().unwrap_or(Value::Null),
                    )])),
                ),
                "TXT" => (
                    "txtRecords",
                    Value::List(
                        values
                            .into_iter()
                            .map(|v| Value::Map(map(vec![("value", Value::List(vec![v]))])))
                            .collect(),
                    ),
                ),
                "AAAA" => (
                    "aaaaRecords",
                    Value::List(
                        values
                            .into_iter()
                            .map(|v| Value::Map(map(vec![("ipv6Address", v)])))
                            .collect(),
                    ),
                ),
                _ => (
                    "aRecords",
                    Value::List(
                        values
                            .into_iter()
                            .map(|v| Value::Map(map(vec![("ipv4Address", v)])))
                            .collect(),
                    ),
                ),
            };
            expansion(
                vec![primary(
                    r,
                    "azure-native:network:RecordSet",
                    with(
                        azure_place(r, graph, false)?,
                        vec![
                            ("zoneName", param(r, "zone")),
                            ("relativeRecordSetName", param(r, "name")),
                            ("recordType", Value::String(kind)),
                            ("ttl", Value::Uint(infra::dns_ttl(r))),
                            (key, answers),
                        ],
                    ),
                )],
                &own_id(),
            )
        }
        "objectStore" => {
            let account = || reference(id, "name");
            let mut resources = vec![
                primary(
                    r,
                    "azure-native:storage:StorageAccount",
                    with(
                        azure_place(r, graph, true)?,
                        vec![
                            ("accountName", infra::storage_account_name(r)),
                            ("kind", Value::from("StorageV2")),
                            (
                                "sku",
                                Value::Map(map(vec![("name", Value::from("Standard_LRS"))])),
                            ),
                        ],
                    ),
                ),
                helper(
                    r,
                    "objects",
                    "azure-native:storage:BlobContainer",
                    with(
                        azure_place(r, graph, false)?,
                        vec![
                            ("accountName", account()),
                            ("containerName", Value::from("objects")),
                        ],
                    ),
                ),
            ];
            if infra::versioning(r) {
                resources.push(helper(
                    r,
                    "versioning",
                    "azure-native:storage:BlobServiceProperties",
                    with(
                        azure_place(r, graph, false)?,
                        vec![
                            ("accountName", account()),
                            ("blobServicesName", Value::from("default")),
                            ("isVersioningEnabled", Value::Bool(true)),
                        ],
                    ),
                ));
            }
            expansion(resources, &own_id())
        }
        "disk" => expansion(
            vec![primary(
                r,
                "azure-native:compute:Disk",
                with(
                    azure_place(r, graph, true)?,
                    vec![
                        ("diskName", cloud_name(r)),
                        (
                            "sku",
                            Value::Map(map(vec![("name", Value::from("StandardSSD_LRS"))])),
                        ),
                        (
                            "creationData",
                            Value::Map(map(vec![("createOption", Value::from("Empty"))])),
                        ),
                        ("diskSizeGB", Value::Uint(infra::disk_size(r))),
                    ],
                ),
            )],
            &own_id(),
        ),
        "kubernetesCluster" => azure_cluster(r, graph)?,
        _ => azure_vm(r, graph)?,
    })
}

/// One security rule. Priorities follow the order the document lists the
/// rules in, from 100 up, as on every Azure target.
fn azure_rule(i: usize, rule: &infra::FirewallRule) -> BTreeMap<String, Value> {
    let inbound = rule.direction != "out";
    let ports = match rule.ports {
        None => "*".to_owned(),
        Some((a, b)) if a == b => a.to_string(),
        Some((a, b)) => format!("{a}-{b}"),
    };
    let protocol = match rule.protocol.as_str() {
        "tcp" => "Tcp",
        "udp" => "Udp",
        "icmp" => "Icmp",
        _ => "*",
    };
    let (source, destination) = if inbound {
        (rule.cidr.as_str(), "*")
    } else {
        ("*", rule.cidr.as_str())
    };
    map(vec![
        ("name", Value::String(format!("rule-{i}"))),
        ("priority", Value::Int(100 + i as i64)),
        (
            "direction",
            Value::from(if inbound { "Inbound" } else { "Outbound" }),
        ),
        ("access", Value::from("Allow")),
        ("protocol", Value::from(protocol)),
        ("sourcePortRange", Value::from("*")),
        ("destinationPortRange", Value::String(ports)),
        ("sourceAddressPrefix", Value::from(source)),
        ("destinationAddressPrefix", Value::from(destination)),
    ])
}

fn azure_vm(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    let id = r.id.as_str();
    let Some(key) = r.params.get("sshKey").cloned() else {
        return Err(refuse(
            r,
            &rules::MISSING_PARAM,
            "a vm on Azure needs sshKey: an Azure Linux machine is created with password login \
             off, so a key is the only way in"
                .to_owned(),
        ));
    };
    let firewalls: Vec<String> = match r.params.get("firewalls") {
        Some(Value::List(items)) => items.iter().filter_map(referenced_id).collect(),
        _ => Vec::new(),
    };
    if firewalls.len() > 1 {
        return Err(refuse_param(
            r,
            "firewalls",
            "an Azure network interface takes one network security group; put the rules in one \
             firewall",
        ));
    }
    let user = r
        .params
        .get("user")
        .cloned()
        .unwrap_or_else(|| Value::from("azureuser"));
    let user_text = match &user {
        Value::String(u) => u.clone(),
        _ => "azureuser".to_owned(),
    };
    let name_text = match cloud_name(r) {
        Value::String(n) => n,
        _ => r.id.clone(),
    };

    let mut configuration = map(vec![
        ("name", Value::from("primary")),
        ("privateIPAllocationMethod", Value::from("Dynamic")),
        (
            "subnet",
            Value::Map(map(vec![(
                "id",
                reference(&ref_param(r, "subnet").unwrap_or_default(), "id"),
            )])),
        ),
    ]);
    let address = ref_param(r, "address");
    if let Some(address) = &address {
        configuration.insert(
            "publicIPAddress".to_owned(),
            Value::Map(map(vec![("id", reference(address, "id"))])),
        );
    }
    let mut nic = with(
        azure_place(r, graph, true)?,
        vec![
            (
                "networkInterfaceName",
                Value::String(format!("{name_text}-nic")),
            ),
            (
                "ipConfigurations",
                Value::List(vec![Value::Map(configuration)]),
            ),
        ],
    );
    if let Some(firewall) = firewalls.first() {
        nic.insert(
            "networkSecurityGroup".to_owned(),
            Value::Map(map(vec![("id", reference(firewall, "id"))])),
        );
    }
    let nic_id = format!("{id}_nic");
    let nic = helper(r, "nic", "azure-native:network:NetworkInterface", nic);

    let image = param(r, "image");
    let image_reference = match asked_image(&image) {
        Some((family, version)) => {
            let (_, _, publisher, offer, sku) = AZURE_IMAGES
                .iter()
                .find(|(f, v, _, _, _)| *f == family && *v == version)
                .expect("the SDK accepts only images every cloud maps");
            map(vec![
                ("publisher", Value::from(*publisher)),
                ("offer", Value::from(*offer)),
                ("sku", Value::from(*sku)),
                ("version", Value::from("latest")),
            ])
        }
        None => map(vec![("id", image)]),
    };
    let mut storage = map(vec![
        ("imageReference", Value::Map(image_reference)),
        (
            "osDisk",
            Value::Map(map(vec![("createOption", Value::from("FromImage"))])),
        ),
    ]);
    // An Azure machine lists its data disks itself: each disk whose vm is
    // this one, numbered in document order.
    let disks = infra::disks_of(graph, &r.id);
    if !disks.is_empty() {
        storage.insert(
            "dataDisks".to_owned(),
            Value::List(
                disks
                    .iter()
                    .enumerate()
                    .map(|(lun, d)| {
                        Value::Map(map(vec![
                            ("lun", Value::Uint(lun as u64)),
                            ("createOption", Value::from("Attach")),
                            (
                                "managedDisk",
                                Value::Map(map(vec![("id", reference(&d.id, "id"))])),
                            ),
                        ]))
                    })
                    .collect(),
            ),
        );
    }
    let machine = primary(
        r,
        "azure-native:compute:VirtualMachine",
        with(
            azure_place(r, graph, true)?,
            vec![
                ("vmName", Value::String(name_text.clone())),
                (
                    "hardwareProfile",
                    Value::Map(map(vec![("vmSize", size(r, AZURE_SIZES)?)])),
                ),
                ("storageProfile", Value::Map(storage)),
                (
                    "osProfile",
                    Value::Map(map(vec![
                        ("computerName", Value::String(name_text)),
                        ("adminUsername", user),
                        (
                            "linuxConfiguration",
                            Value::Map(map(vec![
                                ("disablePasswordAuthentication", Value::Bool(true)),
                                (
                                    "ssh",
                                    Value::Map(map(vec![(
                                        "publicKeys",
                                        Value::List(vec![Value::Map(map(vec![
                                            (
                                                "path",
                                                Value::String(format!(
                                                    "/home/{user_text}/.ssh/authorized_keys"
                                                )),
                                            ),
                                            ("keyData", key),
                                        ]))]),
                                    )])),
                                ),
                            ])),
                        ),
                    ])),
                ),
                (
                    "networkProfile",
                    Value::Map(map(vec![(
                        "networkInterfaces",
                        Value::List(vec![Value::Map(map(vec![(
                            "id",
                            reference(&nic_id, "id"),
                        )]))]),
                    )])),
                ),
            ],
        ),
    );
    let mut reads = vec![
        ("id", format!("${{{id}.id}}")),
        (
            "privateAddress",
            format!("${{{nic_id}.ipConfigurations[0].privateIPAddress}}"),
        ),
    ];
    if let Some(address) = &address {
        reads.push(("publicAddress", format!("${{{address}.ipAddress}}")));
    }
    Ok(expansion(vec![nic, machine], &reads))
}

// ---- Google Cloud ----

/// Google Cloud machine types, smallest first. The same table the Terraform
/// target uses, so a document picks the same machine.
pub const GCP_SIZES: &[(&str, u32, f64)] = &[
    ("e2-micro", 2, 1.0),
    ("e2-small", 2, 2.0),
    ("e2-medium", 2, 4.0),
    ("e2-standard-2", 2, 8.0),
    ("e2-standard-4", 4, 16.0),
    ("e2-standard-8", 8, 32.0),
    ("e2-standard-16", 16, 64.0),
    ("e2-standard-32", 32, 128.0),
];

/// The public image family of each image, as `<project>/<family>`: the
/// newest image of the family is used. The same as the Terraform target's.
pub const GCP_IMAGES: &[(&str, &str, &str)] = &[
    ("debian", "11", "debian-cloud/debian-11"),
    ("debian", "12", "debian-cloud/debian-12"),
    ("ubuntu", "22.04", "ubuntu-os-cloud/ubuntu-2204-lts"),
    ("ubuntu", "24.04", "ubuntu-os-cloud/ubuntu-2404-lts-amd64"),
];

/// A param the document gives, or nothing.
fn given(r: &Resource, name: &str) -> Option<Value> {
    r.params.get(name).cloned()
}

/// A Google Cloud name: lower case letters, digits and hyphens, so an
/// underscore of the id becomes a hyphen. A name given as text is used as
/// written, and the cloud says if it is not one.
fn gcp_name(r: &Resource) -> Value {
    match r.params.get("name") {
        Some(_) => cloud_name(r),
        None => Value::String(r.id.replace('_', "-")),
    }
}

/// The name as text with hyphens for underscores, for the names Meridian
/// derives more names from (a firewall's rules) or that must be text.
fn gcp_name_text(r: &Resource) -> String {
    match cloud_name(r) {
        Value::String(n) => n.replace('_', "-"),
        _ => r.id.replace('_', "-"),
    }
}

fn gcp_labels(r: &Resource, body: &mut BTreeMap<String, Value>) -> Result<(), CompileError> {
    infra::check_gcp_labels(r).map_err(|e| CompileError {
        target: NAME.to_owned(),
        ..e
    })?;
    if let Some(tags) = given(r, "tags") {
        body.insert("labels".to_owned(), tags);
    }
    Ok(())
}

/// The network tag a firewall's rules apply to, and that a vm the firewall
/// protects carries.
fn gcp_target_tag(id: &str) -> Value {
    Value::String(format!("meridian-{}", id.replace('_', "-")))
}

/// The region a regional resource is in: its `location`, or
/// `spec.settings.location`.
fn gcp_region(r: &Resource, graph: &ResourceGraph) -> Result<Value, CompileError> {
    if let Some(location) = given(r, "location") {
        return Ok(location);
    }
    text_setting(graph, "location")?.ok_or_else(|| {
        refuse(
            r,
            &rules::MISSING_PARAM,
            format!(
                "a {} on Google Cloud is in a region: give the param location, or \
                 spec.settings.location for the whole document",
                r.r#type
            ),
        )
    })
}

/// The zone of a vm or a disk with no vm: its `location`, or zone `b` of
/// the region in `spec.settings.location`.
fn gcp_zone(r: &Resource, graph: &ResourceGraph, why: &str) -> Result<Value, CompileError> {
    if let Some(zone) = given(r, "location") {
        return Ok(zone);
    }
    match text_setting(graph, "location")? {
        Some(Value::String(region)) => Ok(Value::String(format!("{region}-b"))),
        _ => Err(refuse(r, &rules::MISSING_PARAM, why.to_owned())),
    }
}

fn gcp(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    if graph.settings.contains_key("resourceGroup") {
        return Err(setting_error(
            "spec.settings.resourceGroup is Azure's; on Google Cloud the gcp provider's \
             project (gcp:project) decides where resources go"
                .to_owned(),
        ));
    }
    let id = r.id.as_str();
    let own_id = || vec![("id", format!("${{{id}.id}}"))];
    Ok(match r.r#type.as_str() {
        "network" => {
            if r.params.contains_key("location") {
                return Err(refuse_param(
                    r,
                    "location",
                    "a Google Cloud network is global; give its subnets a region",
                ));
            }
            if infra::authored_tags(r, graph) {
                return Err(refuse_param(
                    r,
                    "tags",
                    "a Google Cloud network carries no labels",
                ));
            }
            let mut body = map(vec![
                ("name", gcp_name(r)),
                ("autoCreateSubnetworks", Value::Bool(false)),
            ]);
            // No range of its own: the cidr is kept as the description, so
            // the document's value is visible.
            if let Some(cidr) = given(r, "cidr") {
                body.insert("description".to_owned(), cidr);
            }
            expansion(vec![primary(r, "gcp:compute:Network", body)], &own_id())
        }
        "subnet" => {
            if matches!(r.params.get("public"), Some(Value::Bool(true))) {
                return Err(refuse_param(
                    r,
                    "public",
                    "a Google Cloud subnet gives no machine a public address of its own; attach \
                     an address resource to the vm instead",
                ));
            }
            if infra::authored_tags(r, graph) {
                return Err(refuse_param(
                    r,
                    "tags",
                    "a Google Cloud subnet carries no labels",
                ));
            }
            let network = ref_param(r, "network").unwrap_or_default();
            expansion(
                vec![primary(
                    r,
                    "gcp:compute:Subnetwork",
                    map(vec![
                        ("name", gcp_name(r)),
                        ("network", reference(&network, "id")),
                        ("ipCidrRange", param(r, "cidr")),
                        ("region", gcp_region(r, graph)?),
                    ]),
                )],
                &own_id(),
            )
        }
        "firewall" => gcp_firewall(r, graph)?,
        "address" => {
            let mut body = map(vec![
                ("name", gcp_name(r)),
                ("region", gcp_region(r, graph)?),
            ]);
            gcp_labels(r, &mut body)?;
            expansion(
                vec![primary(r, "gcp:compute:Address", body)],
                &[
                    ("address", format!("${{{id}.address}}")),
                    ("id", format!("${{{id}.id}}")),
                ],
            )
        }
        "disk" => gcp_disk(r, graph)?,
        "kubernetesCluster" => {
            return Err(refuse(
                r,
                &rules::UNSUPPORTED_RESOURCE_TYPE,
                "a kubernetesCluster on Google Cloud is not yet made by this target; \
                 use terraform or opentofu for GKE"
                    .to_owned(),
            ))
        }
        "dnsRecord" => {
            let (kind, values) = infra::dns_record(r);
            let rrdatas = if kind == "TXT" {
                infra::quoted_txt(&values)
            } else {
                values
            };
            let zone = format!("{id}_zone");
            expansion(
                vec![
                    helper(
                        r,
                        "zone",
                        "invoke.gcp:dns:getManagedZone",
                        map(vec![("name", param(r, "zone"))]),
                    ),
                    primary(
                        r,
                        "gcp:dns:RecordSet",
                        map(vec![
                            ("managedZone", reference(&zone, "name")),
                            (
                                "name",
                                infra::dns_full_name(r, &format!("${{{zone}.dnsName}}")),
                            ),
                            ("type", Value::String(kind)),
                            ("ttl", Value::Uint(infra::dns_ttl(r))),
                            ("rrdatas", Value::List(rrdatas)),
                        ]),
                    ),
                ],
                &own_id(),
            )
        }
        "objectStore" => {
            let mut body = map(vec![
                ("name", gcp_name(r)),
                ("location", gcp_region(r, graph)?),
                ("uniformBucketLevelAccess", Value::Bool(true)),
            ]);
            if infra::versioning(r) {
                body.insert(
                    "versioning".to_owned(),
                    Value::Map(map(vec![("enabled", Value::Bool(true))])),
                );
            }
            gcp_labels(r, &mut body)?;
            expansion(vec![primary(r, "gcp:storage:Bucket", body)], &own_id())
        }
        _ => gcp_vm(r, graph)?,
    })
}

/// A Google Cloud firewall rule is one direction and one source or
/// destination, so each rule of the common firewall is a rule of its own,
/// applied to the machines that carry the firewall's network tag. The first
/// stands for the firewall.
fn gcp_firewall(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    if r.params.contains_key("location") {
        return Err(refuse_param(
            r,
            "location",
            "a Google Cloud firewall rule is global, like its network",
        ));
    }
    if infra::authored_tags(r, graph) {
        return Err(refuse_param(
            r,
            "tags",
            "a Google Cloud firewall rule carries no labels",
        ));
    }
    let rules = firewall_rules(r);
    if rules.is_empty() {
        return Err(refuse(
            r,
            &rules::MISSING_PARAM,
            "a firewall on Google Cloud is its rules: give at least one. A machine with no \
             firewall already may send anything and receive nothing"
                .to_owned(),
        ));
    }
    let id = r.id.as_str();
    let network = ref_param(r, "network").unwrap_or_default();
    let tag = gcp_target_tag(id);
    let name = gcp_name_text(r);
    let mut resources = Vec::new();
    let mut any_out = false;
    for (i, rule) in rules.iter().enumerate() {
        let inbound = rule.direction != "out";
        any_out |= !inbound;
        let mut allow = map(vec![(
            "protocol",
            Value::from(match rule.protocol.as_str() {
                "any" => "all",
                p => p,
            }),
        )]);
        if let Some((a, b)) = rule.ports {
            let ports = if a == b {
                a.to_string()
            } else {
                format!("{a}-{b}")
            };
            allow.insert("ports".to_owned(), Value::List(vec![Value::String(ports)]));
        }
        let body = map(vec![
            ("name", Value::String(format!("{name}-{i}"))),
            ("network", reference(&network, "id")),
            (
                "direction",
                Value::from(if inbound { "INGRESS" } else { "EGRESS" }),
            ),
            ("priority", Value::Int(1000 + i as i64)),
            (
                if inbound {
                    "sourceRanges"
                } else {
                    "destinationRanges"
                },
                Value::List(vec![Value::from(rule.cidr.as_str())]),
            ),
            ("targetTags", Value::List(vec![tag.clone()])),
            ("allows", Value::List(vec![Value::Map(allow)])),
        ]);
        resources.push(if i == 0 {
            primary(r, "gcp:compute:Firewall", body)
        } else {
            helper(r, &format!("rule_{i}"), "gcp:compute:Firewall", body)
        });
    }
    if any_out {
        // Google Cloud lets every machine send anything; an outbound rule
        // narrows that only with a deny below it, for the firewall's
        // machines alone.
        resources.push(helper(
            r,
            "out_deny",
            "gcp:compute:Firewall",
            map(vec![
                ("name", Value::String(format!("{name}-out-deny"))),
                ("network", reference(&network, "id")),
                ("direction", Value::from("EGRESS")),
                ("priority", Value::Int(65534)),
                (
                    "destinationRanges",
                    Value::List(vec![Value::from("0.0.0.0/0")]),
                ),
                ("targetTags", Value::List(vec![tag])),
                (
                    "denies",
                    Value::List(vec![Value::Map(map(vec![(
                        "protocol",
                        Value::from("all"),
                    )]))]),
                ),
            ]),
        ));
    }
    Ok(expansion(resources, &[("id", format!("${{{id}.id}}"))]))
}

fn gcp_disk(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    let id = r.id.as_str();
    let vm = ref_param(r, "vm");
    let zone = match (r.params.contains_key("location"), &vm) {
        (false, Some(vm)) => reference(vm, "zone"),
        _ => gcp_zone(
            r,
            graph,
            "a disk on Google Cloud is in a zone: give the param vm, location (such as \
             europe-west1-b), or spec.settings.location for its region",
        )?,
    };
    let mut body = map(vec![
        ("name", gcp_name(r)),
        ("zone", zone),
        ("size", Value::Uint(infra::disk_size(r))),
        ("type", Value::from("pd-balanced")),
    ]);
    gcp_labels(r, &mut body)?;
    let mut resources = vec![primary(r, "gcp:compute:Disk", body)];
    if let Some(vm) = vm {
        resources.push(helper(
            r,
            "attachment",
            "gcp:compute:AttachedDisk",
            map(vec![
                ("disk", reference(id, "id")),
                ("instance", reference(&vm, "id")),
            ]),
        ));
    }
    Ok(expansion(resources, &[("id", format!("${{{id}.id}}"))]))
}

fn gcp_vm(r: &Resource, graph: &ResourceGraph) -> Result<Expansion, CompileError> {
    let id = r.id.as_str();
    let zone = gcp_zone(
        r,
        graph,
        "a vm on Google Cloud is in a zone: give the param location (such as europe-west1-b), \
         or spec.settings.location for its region",
    )?;
    let image = param(r, "image");
    let image = match asked_image(&image) {
        Some((family, version)) => {
            let (_, _, path) = GCP_IMAGES
                .iter()
                .find(|(f, v, _)| *f == family && *v == version)
                .expect("the SDK accepts only images every cloud maps");
            Value::from(*path)
        }
        None => image,
    };
    let mut interface = map(vec![(
        "subnetwork",
        reference(&ref_param(r, "subnet").unwrap_or_default(), "id"),
    )]);
    let address = ref_param(r, "address");
    if let Some(address) = &address {
        interface.insert(
            "accessConfigs".to_owned(),
            Value::List(vec![Value::Map(map(vec![(
                "natIp",
                reference(address, "address"),
            )]))]),
        );
    }
    let mut body = map(vec![
        ("name", Value::String(gcp_name_text(r))),
        ("machineType", size(r, GCP_SIZES)?),
        ("zone", zone),
        (
            "bootDisk",
            Value::Map(map(vec![(
                "initializeParams",
                Value::Map(map(vec![("image", image)])),
            )])),
        ),
        (
            "networkInterfaces",
            Value::List(vec![Value::Map(interface)]),
        ),
    ]);
    if let Some(Value::List(firewalls)) = r.params.get("firewalls") {
        body.insert(
            "tags".to_owned(),
            Value::List(
                firewalls
                    .iter()
                    .filter_map(referenced_id)
                    .map(|f| gcp_target_tag(&f))
                    .collect(),
            ),
        );
    }
    if let Some(key) = given(r, "sshKey") {
        let user = match given(r, "user") {
            Some(Value::String(u)) => u,
            _ => "gceuser".to_owned(),
        };
        let entry = match key {
            Value::String(k) => Value::String(format!("{user}:{k}")),
            // A secret is joined to its user by Pulumi, from the secret
            // configuration value it is handed over as.
            Value::Secret(at) => match graph.secrets.iter().find(|n| n.secret == at) {
                Some(named) => {
                    Value::String(format!("{user}:{}", crate::secret_reference(&named.name)))
                }
                None => Value::from(meridian_sdk::SENSITIVE),
            },
            other => other,
        };
        body.insert(
            "metadata".to_owned(),
            Value::Map(map(vec![("ssh-keys", entry)])),
        );
    } else if r.params.contains_key("user") {
        return Err(refuse_param(
            r,
            "user",
            "on Google Cloud the user is the login an sshKey is for; give the key too",
        ));
    }
    gcp_labels(r, &mut body)?;
    let mut reads = vec![
        ("id", format!("${{{id}.id}}")),
        (
            "privateAddress",
            format!("${{{id}.networkInterfaces[0].networkIp}}"),
        ),
    ];
    if let Some(address) = &address {
        reads.push(("publicAddress", format!("${{{address}.address}}")));
    }
    // A disk the document attaches is the AttachedDisk's, not the instance's:
    // a refresh would otherwise read it as drift and plan to detach it.
    if !infra::disks_of(graph, id).is_empty() {
        body.insert(
            crate::RESOURCE_OPTIONS.to_owned(),
            Value::Map(map(vec![(
                "ignoreChanges",
                Value::List(vec![Value::from("attachedDisks")]),
            )])),
        );
    }
    Ok(expansion(
        vec![primary(r, "gcp:compute:Instance", body)],
        &reads,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_image_the_sdk_accepts_is_mapped_on_both_clouds() {
        for (family, versions) in infra::IMAGE_FAMILIES {
            for version in *versions {
                assert!(AWS_IMAGES
                    .iter()
                    .any(|(f, v, _, _)| f == family && v == version));
                assert!(AZURE_IMAGES
                    .iter()
                    .any(|(f, v, _, _, _)| f == family && v == version));
            }
        }
    }
}
