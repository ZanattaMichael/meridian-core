//! Stage four: the jobs become their files. Nothing here can fail, and the
//! same jobs give the same bytes: every map is sorted.

use std::collections::BTreeMap;

use meridian_sdk::Value;

use crate::{Jobs, OutputPart};

/// The runner's index: each job in apply order, where it is registered, and
/// how to read each output. Nomad never reads it.
pub const INDEX_PATH: &str = "jobs.json";

/// Where the job of resource `id` is written: Nomad's JSON job
/// specification, `{"Job": {...}}`, which `nomad job run -json` reads.
pub fn job_path(id: &str) -> String {
    format!("jobs/{id}.json")
}

fn string(text: &str) -> Value {
    Value::String(text.to_owned())
}

fn map<const N: usize>(pairs: [(&str, Value); N]) -> Value {
    Value::Map(pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
}

pub(crate) fn serialise(jobs: &Jobs) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut index = Vec::new();
    for job in &jobs.jobs {
        let spec = map([("Job", Value::Map(job.body.clone()))]);
        files.insert(job_path(&job.id), spec.pretty());
        index.push(map([
            ("file", string(&job_path(&job.id))),
            ("id", string(&job.id)),
            ("job", string(&job.job_id)),
            ("namespace", string(&job.namespace)),
            ("region", string(&job.region)),
        ]));
    }
    let outputs = jobs
        .outputs
        .iter()
        .map(|(name, parts)| {
            let parts = parts
                .iter()
                .map(|part| match part {
                    OutputPart::Text(text) => map([("text", string(text))]),
                    OutputPart::Read { job, path } => {
                        map([("job", string(&jobs.jobs[*job].id)), ("path", string(path))])
                    }
                })
                .collect();
            map([("name", string(name)), ("parts", Value::List(parts))])
        })
        .collect();
    let index = map([
        ("jobs", Value::List(index)),
        ("outputs", Value::List(outputs)),
    ]);
    files.insert(INDEX_PATH.to_owned(), index.pretty());
    files
}
