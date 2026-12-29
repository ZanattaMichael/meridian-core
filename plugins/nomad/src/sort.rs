//! Stage two: ordering, and what is left of a notify.
//!
//! The jobs arrive in an order that satisfies every `dependsOn`, and the
//! runner registers them one at a time in that order, waiting for each, so
//! the order of the index file is the whole of it.
//!
//! A `notifies` with the action `restart` on a job never reaches this stage:
//! the runner lists it in `acts`, and the host takes it out of the tree and
//! runs `nomad job restart` after the stage applies. Any notify still here
//! asks for an action Nomad has no command for.

use meridian_sdk::rules;
use meridian_sdk::{CompileError, EdgeKind, ResourceGraph, Warning};

use crate::{refuse_at, Jobs};

pub(crate) fn apply_ordering(
    graph: &ResourceGraph,
    _jobs: &mut Jobs,
) -> Result<Vec<Warning>, CompileError> {
    if let Some(edge) = graph.edges_of_kind(EdgeKind::Notify).next() {
        return Err(refuse_at(
            &edge.from,
            &edge.pos,
            &rules::UNSUPPORTED_ACTION,
            format!(
                "notifies job {:?} with the action {:?}, and the only action Meridian can run \
                 on a Nomad job is restart (nomad job restart)",
                edge.to, edge.action
            ),
        ));
    }
    Ok(Vec::new())
}
