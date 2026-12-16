#!/usr/bin/env python3
"""Writes a large Meridian project, or a lab fleet, for scale tests.

    tools/lab/generate.py --resources N --endpoints M --stages S [--seed K] OUT
    tools/lab/generate.py --fleet [--ssh-endpoints N] [--kwok-nodes N]
                          [--cfn-stacks N] [--seed K] OUT

The project form writes `stages/stage-<i>.yaml` (S Infrastructure documents),
and `hosts/host-<j>.yaml` (M ResourceSets, each on its own endpoint, whose
`targetHost` is an output of one stage). Endpoints take 2 resources each and
the stages share the rest; within a stage every third resource refers to the
one before it.

The fleet form (tier 2 of issue 240) writes `fleet/endpoints/endpoint-<j>.yaml`
(one ResourceSet per host, reached over `ssh` by `ansible`),
`fleet/nodes/kwok-nodes.yaml` (one Kubernetes document of `v1/Node` objects
annotated for KWOK) and `fleet/stacks/stack-<i>.yaml` (CloudFormation
documents, one stack each). Its defaults are 500 endpoints, 5 000 nodes and
200 stacks, and a count of 0 leaves that part out. OUT/fleet must be empty or
absent, so no file of an earlier fleet is left beside the new one.

The same arguments and seed write the same files, both forms. Each fleet part
draws from its own seeded generator, so a part is the same whether or not the
others are written.
"""

import argparse
import random
import sys
from pathlib import Path

PER_ENDPOINT = 2

# The default fleet of tier 2 (issue 240): 500 hosts reached over ssh, a
# 5 000-node KWOK cluster and 200 CloudFormation stacks.
FLEET_ENDPOINTS = 500
FLEET_NODES = 5000
FLEET_STACKS = 200

# The fleet's addresses, and the one region every stack is deployed to. Both
# are fixed rather than seeded: an address is the endpoint's index, so a cell
# measured twice is measured against the same host.
FLEET_NETWORK = "10.44"
FLEET_REGION = "us-east-1"

# Endpoint j is 10.44.<j // 250>.<j % 250 + 1>; the third octet stops at 255.
MAX_ENDPOINTS = 250 * 256


def stage(i: int, count: int, rng: random.Random) -> str:
    lines = [
        "apiVersion: meridian/v1",
        "kind: Infrastructure",
        "metadata:",
        f"  name: stage-{i}",
        "spec:",
        "  target: fake",
        "  resources:",
    ]
    for r in range(count):
        lines += [f"    - id: r{r}", "      type: file", "      params:"]
        if r % 3 == 2:
            lines.append(f'        content: "${{r{r - 1}.content}}-{r}"')
        else:
            lines.append(f"        content: v{rng.randrange(10**6)}")
    lines += [
        "  outputs:",
        "    - name: address",
        f"      value: 10.{i // 250}.{i % 250}.1",
    ]
    return "\n".join(lines) + "\n"


def host(j: int, stages: int, rng: random.Random) -> str:
    lines = [
        "apiVersion: meridian/v1",
        "kind: ResourceSet",
        "metadata:",
        f"  name: host-{j}",
        "spec:",
        "  target: fake",
        "  targetHost:",
        "    from: infrastructure",
        f"    ref: stage-{j % stages}",
        "    output: address",
        "  resources:",
    ]
    for r in range(PER_ENDPOINT):
        lines += [
            f"    - id: f{r}",
            "      type: file",
            "      params:",
            f"        content: host-{j}-{rng.randrange(10**6)}",
        ]
    return "\n".join(lines) + "\n"


def endpoint(j: int, rng: random.Random) -> str:
    """One host of the fleet: a package, its file, and the service."""
    package = rng.randrange(200)
    lines = [
        "apiVersion: meridian/v1",
        "kind: ResourceSet",
        "metadata:",
        f"  name: endpoint-{j}",
        "spec:",
        "  target: ansible",
        "  targetHost:",
        "    from: inline",
        f"    host: {FLEET_NETWORK}.{j // 250}.{j % 250 + 1}",
        "  resources:",
        "    - id: package",
        "      type: package",
        "      params:",
        f"        name: lab-package-{package}",
        "    - id: config",
        "      type: file",
        "      params:",
        f"        path: /etc/lab/fleet-{j}.conf",
        f'        content: "endpoint-{j}-{rng.randrange(10**6)}\\n"',
        '        mode: "0644"',
        "      dependsOn:",
        "        - resource: package",
        "    - id: service",
        "      type: service",
        "      params:",
        f"        name: lab-service-{package}",
        "        enabled: true",
        "      dependsOn:",
        "        - resource: package",
        "        - resource: config",
    ]
    return "\n".join(lines) + "\n"


def kwok_nodes(count: int) -> str:
    """One Kubernetes document holding the fleet's simulated nodes."""
    lines = [
        "apiVersion: meridian/v1",
        "kind: Infrastructure",
        "metadata:",
        "  name: kwok-nodes",
        "spec:",
        "  target: kubernetes",
        "  resources:",
        "    - id: target",
        "      type: cluster",
        "      params:",
        "        context: kwok",
    ]
    for k in range(count):
        lines += [
            f"    - id: kwok-node-{k}",
            "      type: v1/Node",
            "      params:",
            "        metadata:",
            f"          name: kwok-node-{k}",
            # KWOK's documented selector,
            # --manage-nodes-with-annotation-selector=kwok.x-k8s.io/node=fake,
            # reads an annotation, not a label.
            "          annotations:",
            "            kwok.x-k8s.io/node: fake",
            '            node.alpha.kubernetes.io/ttl: "0"',
            "          labels:",
            "            lab.meridian/fleet: kwok",
        ]
    return "\n".join(lines) + "\n"


def stack(i: int, rng: random.Random) -> str:
    """One CloudFormation stack of the fleet, with a bucket to create."""
    lines = [
        "apiVersion: meridian/v1",
        "kind: Infrastructure",
        "metadata:",
        f"  name: stack-{i}",
        "spec:",
        "  target: cloudformation",
        "  resources:",
        "    - id: deployment",
        "      type: stack",
        "      params:",
        f"        name: lab-fleet-{i}",
        f"        region: {FLEET_REGION}",
        "    - id: bucket",
        "      type: AWS::S3::Bucket",
        "      params:",
        f"        BucketName: lab-fleet-{i}-{rng.randrange(10**6)}",
        "        Tags:",
        "          - Key: lab.meridian/fleet",
        "            Value: cloudformation",
    ]
    return "\n".join(lines) + "\n"


def fleet(a: argparse.Namespace) -> int:
    """Writes the fleet, and returns what was written."""
    endpoints = FLEET_ENDPOINTS if a.ssh_endpoints is None else a.ssh_endpoints
    nodes = FLEET_NODES if a.kwok_nodes is None else a.kwok_nodes
    stacks = FLEET_STACKS if a.cfn_stacks is None else a.cfn_stacks
    for count, name in (
        (endpoints, "--ssh-endpoints"),
        (nodes, "--kwok-nodes"),
        (stacks, "--cfn-stacks"),
    ):
        if count < 0:
            print(f"generate.py: error: {name} cannot be negative", file=sys.stderr)
            return 2
    if endpoints > MAX_ENDPOINTS:
        print(
            f"generate.py: error: --ssh-endpoints is at most {MAX_ENDPOINTS}, "
            f"the addresses of {FLEET_NETWORK}.0.0/16",
            file=sys.stderr,
        )
        return 2
    if endpoints + nodes + stacks == 0:
        print(
            "generate.py: error: the fleet is empty; give one of "
            "--ssh-endpoints, --kwok-nodes, --cfn-stacks",
            file=sys.stderr,
        )
        return 2
    root = a.out / "fleet"
    if root.exists() and any(root.iterdir()):
        print(
            f"generate.py: error: {root} is not empty; remove it first, or an "
            "earlier fleet's files are applied with this one",
            file=sys.stderr,
        )
        return 2
    if endpoints:
        rng = random.Random(f"{a.seed}:endpoints")
        (a.out / "fleet/endpoints").mkdir(parents=True, exist_ok=True)
        for j in range(endpoints):
            path = a.out / "fleet/endpoints" / f"endpoint-{j}.yaml"
            path.write_text(endpoint(j, rng))
    if nodes:
        (a.out / "fleet/nodes").mkdir(parents=True, exist_ok=True)
        (a.out / "fleet/nodes/kwok-nodes.yaml").write_text(kwok_nodes(nodes))
    if stacks:
        rng = random.Random(f"{a.seed}:stacks")
        (a.out / "fleet/stacks").mkdir(parents=True, exist_ok=True)
        for i in range(stacks):
            path = a.out / "fleet/stacks" / f"stack-{i}.yaml"
            path.write_text(stack(i, rng))
    print(
        f"wrote {endpoints} endpoints, {nodes} nodes and {stacks} stacks to "
        f"{a.out / 'fleet'}"
    )
    return 0


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--resources",
        type=int,
        default=0,
        help="resources of the project form; required unless --fleet is given",
    )
    parser.add_argument("--endpoints", type=int, default=None)
    parser.add_argument("--stages", type=int, default=None)
    parser.add_argument(
        "--fleet",
        action="store_true",
        help="write the tier 2 fleet (endpoints, KWOK nodes, CloudFormation "
        f"stacks) instead of a project; {FLEET_ENDPOINTS} / {FLEET_NODES} / "
        f"{FLEET_STACKS} unless a count is given",
    )
    parser.add_argument(
        "--ssh-endpoints",
        type=int,
        default=None,
        help=f"fleet endpoints (default {FLEET_ENDPOINTS}; 0 leaves them out)",
    )
    parser.add_argument(
        "--kwok-nodes",
        type=int,
        default=None,
        help=f"KWOK nodes (default {FLEET_NODES}; 0 leaves them out)",
    )
    parser.add_argument(
        "--cfn-stacks",
        type=int,
        default=None,
        help=f"CloudFormation stacks (default {FLEET_STACKS}; 0 leaves them out)",
    )
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("out", type=Path)
    a = parser.parse_args()
    if a.fleet:
        given = [
            name
            for name, value in (
                ("--resources", a.resources or None),
                ("--endpoints", a.endpoints),
                ("--stages", a.stages),
            )
            if value is not None
        ]
        if given:
            parser.error(
                f"{', '.join(given)} belong to the project form; the fleet takes "
                "--ssh-endpoints, --kwok-nodes and --cfn-stacks"
            )
        return fleet(a)
    a.endpoints = 0 if a.endpoints is None else a.endpoints
    a.stages = 1 if a.stages is None else a.stages
    rng = random.Random(a.seed)
    if any(count is not None for count in (a.ssh_endpoints, a.kwok_nodes, a.cfn_stacks)):
        parser.error("--ssh-endpoints, --kwok-nodes and --cfn-stacks need --fleet")
    if a.resources < 1:
        parser.error("--resources is required, unless --fleet is given")
    if a.stages < 1:
        parser.error("--stages must be at least 1")
    in_stages = a.resources - PER_ENDPOINT * a.endpoints
    if in_stages < a.stages:
        parser.error(
            f"--resources must be at least {PER_ENDPOINT} per endpoint and 1 per stage "
            f"({PER_ENDPOINT * a.endpoints + a.stages} here)"
        )
    for sub in ("stages", "hosts"):
        (a.out / sub).mkdir(parents=True, exist_ok=True)
    base, extra = divmod(in_stages, a.stages)
    for i in range(a.stages):
        count = base + (1 if i < extra else 0)
        (a.out / "stages" / f"stage-{i}.yaml").write_text(stage(i, count, rng))
    for j in range(a.endpoints):
        (a.out / "hosts" / f"host-{j}.yaml").write_text(host(j, a.stages, rng))
    print(
        f"wrote {a.stages} stages and {a.endpoints} endpoints, "
        f"{a.resources} resources, to {a.out}"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
