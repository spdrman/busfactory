use std::collections::BTreeMap;

pub fn bound_env(
    jobs: u32,
    inherited: &BTreeMap<String, String>,
    jobserver: bool,
) -> BTreeMap<String, String> {
    let _ = (jobs, inherited, jobserver);
    unimplemented!()
}

pub fn bound_args(jobs: u32, args: &[String]) -> Vec<String> {
    let _ = (jobs, args);
    unimplemented!()
}
