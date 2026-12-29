use std::collections::BTreeMap;

const LONG_FLAGS: [&str; 3] = ["--jobs", "--test-threads", "--build-jobs"];

fn cut(value: &str, jobs: u32) -> u32 {
    match value.parse::<u32>() {
        Ok(n) if n >= 1 => n.min(jobs),
        _ => jobs,
    }
}

pub fn bound_env(
    jobs: u32,
    inherited: &BTreeMap<String, String>,
    pool: Option<u32>,
) -> BTreeMap<String, String> {
    const ENV_KEYS: [&str; 4] = [
        "CARGO_BUILD_JOBS",
        "RUST_TEST_THREADS",
        "NEXTEST_TEST_THREADS",
        "CMAKE_BUILD_PARALLEL_LEVEL",
    ];
    let mut env = BTreeMap::new();
    for key in ENV_KEYS {
        let value = inherited.get(key).map_or(jobs, |v| cut(v, jobs));
        env.insert(key.to_owned(), value.to_string());
    }
    if let Some(pool) = pool {
        let flags = format!(" -j{pool} --jobserver-auth=3,4");
        env.insert("MAKEFLAGS".to_owned(), flags.clone());
        env.insert("CARGO_MAKEFLAGS".to_owned(), flags);
        if inherited.contains_key("MFLAGS") {
            env.insert("MFLAGS".to_owned(), String::new());
        }
    }
    env
}

fn is_build_tool(args: &[String]) -> bool {
    const BUILD_TOOLS: [&str; 5] = ["cargo", "cargo-nextest", "make", "gmake", "ninja"];
    args.first()
        .and_then(|program| program.rsplit('/').next())
        .is_some_and(|name| BUILD_TOOLS.contains(&name))
}

pub fn pool_size(jobs: u32, env: &BTreeMap<String, String>, args: &[String]) -> u32 {
    let mut pool = env.get("CARGO_BUILD_JOBS").map_or(jobs, |v| cut(v, jobs));
    let build_tool = is_build_tool(args);
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let value = if arg == "--jobs" || (build_tool && arg == "-j") {
            i += 1;
            args.get(i).map(String::as_str)
        } else if let Some(v) = arg.strip_prefix("--jobs=") {
            Some(v)
        } else if build_tool {
            arg.strip_prefix("-j").filter(|d| !d.is_empty())
        } else {
            None
        };
        if let Some(n) = value.and_then(|v| v.parse::<u32>().ok()) {
            pool = pool.min(n.max(1));
        }
        i += 1;
    }
    pool
}

pub fn bound_args(jobs: u32, args: &[String]) -> Vec<String> {
    let build_tool = is_build_tool(args);
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        let takes_next = LONG_FLAGS.contains(&arg.as_str()) || (build_tool && arg == "-j");
        if takes_next && i + 1 < args.len() {
            out.push(arg.clone());
            out.push(cut(&args[i + 1], jobs).to_string());
            i += 2;
            continue;
        }
        if let Some((flag, value)) = arg.split_once('=') {
            if LONG_FLAGS.contains(&flag) {
                out.push(format!("{flag}={}", cut(value, jobs)));
                i += 1;
                continue;
            }
        }
        if build_tool {
            if let Some(digits) = arg.strip_prefix("-j") {
                if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                    out.push(format!("-j{}", cut(digits, jobs)));
                    i += 1;
                    continue;
                }
            }
        }
        out.push(arg.clone());
        i += 1;
    }
    out
}
