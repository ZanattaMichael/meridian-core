# Lab report: nightly, run l0000abcd

4 cells, 2 passed, 1 failed, 1 flaky, 1 leaked; not a pass.

| environment | provider=aws, target=terraform | provider=aws, target=opentofu | provider=gcp, target=terraform | provider=gcp, target=opentofu |
| --- | --- | --- | --- | --- |
| site: network | pass | fail | flaky | pass |

## By phase

| cell | provision | verify | destroy |
| --- | --- | --- | --- |
| site: network [provider=aws, target=terraform] | pass | pass | pass |
| site: network [provider=aws, target=opentofu] | pass | fail | pass |
| site: network [provider=gcp, target=terraform] | fail | skip | pass |
| site: network [provider=gcp, target=opentofu] | pass | pass | pass |

## Why

- **site: network [provider=aws, target=opentofu]**: fail
  - verify: stages.network.outputs.address is 10.0.0.6, not 10.0.0.5
  - rerun: fail
    - verify: stages.network.outputs.address is 10.0.0.7, not 10.0.0.5
- **site: network [provider=gcp, target=terraform]**: flaky
  - provision: the tool could not be reached
  - rerun: pass

## Swept

- **swept**: site: network [provider=aws, target=opentofu] — .meridian/lab/nightly/l0000abcd/2-network
- **not due**: site: network [provider=gcp, target=opentofu] — .meridian/lab/nightly/l0000abcd/4-network

