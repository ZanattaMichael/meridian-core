//! Stage two: the order objects are made in.
//!
//! The script works through `hyperv.json` from top to bottom, and removes in
//! the reverse order. An object comes after everything it `dependsOn` and
//! everything it refers to (`switch: ${lan}`), otherwise in document order.

use std::collections::BTreeSet;

use meridian_sdk::rules;
use meridian_sdk::{CompileError, EdgeKind, ResourceGraph, Warning};

use crate::{refuse_at, Host};

pub(crate) fn apply_ordering(
    graph: &ResourceGraph,
    host: &mut Host,
) -> Result<Vec<Warning>, CompileError> {
    // Hyper-V has no way to react to a change, and nothing here restarts a
    // machine on another's behalf.
    if let Some(edge) = graph.edges_of_kind(EdgeKind::Notify).next() {
        return Err(refuse_at(
            &edge.from,
            &edge.pos,
            &rules::UNSUPPORTED_ACTION,
            format!(
                "notifies resource {:?} with action {:?}, which this target cannot express: \
                 Hyper-V has no way to act on one object because another changed",
                edge.to, edge.action
            ),
        ));
    }
    for edge in graph.edges_of_kind(EdgeKind::HardOrder) {
        if let Some(object) = host.objects.iter_mut().find(|o| o.id == edge.to) {
            if !object.after.contains(&edge.from) {
                object.after.push(edge.from.clone());
            }
        }
    }
    let mut left = std::mem::take(&mut host.objects);
    let mut placed: BTreeSet<String> = BTreeSet::new();
    while !left.is_empty() {
        let Some(next) = left
            .iter()
            .position(|o| o.after.iter().all(|a| placed.contains(a)))
        else {
            let stuck = &left[0];
            return Err(refuse_at(
                &stuck.id,
                &stuck.pos,
                &rules::DEPENDENCY_CYCLE,
                format!(
                    "refers to or depends on {}, which comes back to it",
                    stuck.after.join(", ")
                ),
            ));
        };
        let object = left.remove(next);
        placed.insert(object.id.clone());
        host.objects.push(object);
    }
    for object in &mut host.objects {
        object.after.sort();
    }
    Ok(Vec::new())
}
