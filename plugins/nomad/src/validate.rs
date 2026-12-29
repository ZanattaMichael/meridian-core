//! Stage three: what Nomad would refuse about the jobs taken together, or
//! about a job's name.

use std::collections::BTreeMap;

use meridian_sdk::rules;
use meridian_sdk::CompileError;

use crate::{refuse_at, Jobs};

pub(crate) fn validate(jobs: &Jobs) -> Result<(), CompileError> {
    let mut seen: BTreeMap<(&str, &str), &str> = BTreeMap::new();
    for job in &jobs.jobs {
        // Nomad refuses an empty ID and one with a space or a null. Meridian
        // also refuses a leading `-`, which a CLI could read as a flag.
        if job.job_id.is_empty()
            || job.job_id.starts_with('-')
            || job
                .job_id
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(refuse_at(
                &job.id,
                &job.pos,
                &rules::INVALID_NAME,
                format!(
                    "has the job ID {:?}; a job ID must not be empty, hold a space or start with -",
                    job.job_id
                ),
            ));
        }
        let namespace = if job.namespace.is_empty() {
            "default"
        } else {
            &job.namespace
        };
        if let Some(first) = seen.insert((namespace, &job.job_id), &job.id) {
            return Err(refuse_at(
                &job.id,
                &job.pos,
                &rules::DUPLICATE_RESOURCE,
                format!(
                    "is the job {:?} in namespace {namespace:?}, which resource {first:?} \
                     already is",
                    job.job_id
                ),
            ));
        }
    }
    Ok(())
}
