use std::fs;
use std::path::Path;
use std::process::Command;

use busfactory_rigyard_journal::canon::canonical_json;
use busfactory_rigyard_journal::schema::{Digest, Toolchain};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Facts {
    pub project: String,
    pub input: Digest,
    pub commit: String,
    pub clean: bool,
    pub policy: Digest,
    pub steps: Vec<String>,
    pub toolchain: Toolchain,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Step {
    name: String,
    run: String,
}

#[derive(Default, Deserialize)]
struct ProjectKeys {
    name: Option<String>,
    main: Option<String>,
}

#[derive(Default, Deserialize)]
struct GateKeys {
    min_free_gb: Option<u64>,
    #[serde(default)]
    a: Vec<Step>,
    #[serde(default)]
    b: Vec<Step>,
}

#[derive(Default, Deserialize)]
struct Config {
    #[serde(default)]
    project: ProjectKeys,
    #[serde(default)]
    gate: GateKeys,
}

fn steps_of<'a>(config: &'a Config, part: &str) -> Result<&'a [Step]> {
    match part {
        "a" => Ok(&config.gate.a),
        "b" => Ok(&config.gate.b),
        other => Err(Error::Refused(format!("the gate has no part {other:?}"))),
    }
}

pub fn required_steps(config: &str, main_config: Option<&str>, part: &str) -> Result<Vec<String>> {
    let own: Config = toml::from_str(config)?;
    let own_steps = steps_of(&own, part)?;
    let mut names: Vec<String> = if part == "a" {
        vec!["known reds".into(), "notes".into()]
    } else {
        Vec::new()
    };
    names.extend(own_steps.iter().map(|step| step.name.clone()));
    if let Some(text) = main_config {
        let main: Config = toml::from_str(text)?;
        let branch = own.project.main.as_deref().unwrap_or("main");
        for step in steps_of(&main, part)? {
            if own_steps.iter().all(|own| own.run != step.run) {
                names.push(format!("{} (as on {branch})", step.name));
            }
        }
    }
    Ok(names)
}

pub fn gate_policy(config: &str, main_config: Option<&str>) -> Result<Digest> {
    let table = |config: &Config| json!({"a": config.gate.a, "b": config.gate.b, "min_free_gb": config.gate.min_free_gb});
    let own: Config = toml::from_str(config)?;
    let main = main_config.map(toml::from_str::<Config>).transpose()?;
    let value = json!({"own": table(&own), "main": main.as_ref().map(table)});
    Ok(Digest::of(canonical_json(&value)?.as_bytes()))
}

pub fn toolchain_here() -> Toolchain {
    let said = Command::new("rustc")
        .arg("-vV")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
        .unwrap_or_default();
    let field = |key: &str| said.lines().find_map(|line| line.strip_prefix(key));
    match (field("release: "), field("commit-hash: ")) {
        (Some(release), Some(hash)) => Toolchain {
            name: "rustc".into(),
            channel: Some(format!("{release} {hash}")),
            image_alias: None,
        },
        (Some(release), None) => Toolchain {
            name: "rustc".into(),
            channel: Some(release.into()),
            image_alias: None,
        },
        _ => Toolchain {
            name: "none".into(),
            channel: None,
            image_alias: None,
        },
    }
}

pub fn read(root: &Path, part: &str, toolchain: Toolchain) -> Result<Facts> {
    let git = |args: &[&str]| -> Result<String> {
        let out = Command::new("git").current_dir(root).args(args).output()?;
        if !out.status.success() {
            return Err(Error::Refused(format!(
                "git {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string())
    };
    let commit = git(&["rev-parse", "HEAD"])?;
    let tree = git(&["rev-parse", "HEAD^{tree}"])?;
    let clean = git(&["status", "--porcelain"])?.is_empty();
    let config = fs::read_to_string(root.join("wave-factory.toml"))?;
    let common = root.join(git(&["rev-parse", "--git-common-dir"])?);
    let main_root = common.parent().map(Path::to_path_buf).unwrap_or_default();
    let main_file = main_root.join("wave-factory.toml");
    let is_other_checkout = main_root.canonicalize()? != root.canonicalize()?;
    let main_config = if is_other_checkout && main_file.is_file() {
        Some(fs::read_to_string(main_file)?)
    } else {
        None
    };
    let parsed: Config = toml::from_str(&config)?;
    Ok(Facts {
        project: parsed.project.name.unwrap_or_default(),
        input: Digest::of(format!("git-tree {tree}\n").as_bytes()),
        commit,
        clean,
        policy: gate_policy(&config, main_config.as_deref())?,
        steps: required_steps(&config, main_config.as_deref(), part)?,
        toolchain,
    })
}
