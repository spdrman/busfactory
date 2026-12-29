use std::path::Path;

use crate::spec::LaunchSpec;

pub fn supervise(spec: &LaunchSpec, report: &Path) -> i32 {
    let _ = (spec, report);
    unimplemented!()
}

pub fn enter(
    procs: Option<&Path>,
    jobserver: Option<&Path>,
    parent: i32,
    command: &[String],
) -> i32 {
    let _ = (procs, jobserver, parent, command);
    unimplemented!()
}
