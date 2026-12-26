use std::sync::Arc;

use crate::plan::{say, World};
use async_trait::async_trait;
use busfactory_depot_core::api::CacheDrop;
use busfactory_depot_core::config::{parse_duration_seconds, Role};
use busfactory_depot_core::{DepotError, ErrorCode};
use rmcp::model::{Tool, ToolAnnotations};
use serde_json::{json, Map, Value};

use crate::depot::{bad, flag, number, string, Depot, Refused};
use crate::{arguments, schema, text, DRAFT_2020_12};

const DEFAULT_WHY: &str = "via MCP";
const NAME_MAX: usize = 128;
const WHY_MAX: usize = 200;

const TOOLS: [(&str, bool, bool, &str); 7] = [
    ("depot_yard_maintain", false, true, "Take a bus out of placement for maintenance. By default it drains: no new passengers, the ones riding finish, then its label comes off and it waits in the yard until depot_bus_check_in. With now=true the label comes off at once and the passengers riding there are stopped. Needs an operator token."),
    ("depot_bus_check_in", false, false, "Put a bus in the fleet: its roster entry is set to in and its label goes on, so it takes passengers. Needs an operator token."),
    ("depot_bus_check_out", false, true, "Take a bus out of the fleet on purpose: its label is dropped, and so is its name in fleet.expected_buses of the depot config on the machine this server runs on. Needs an operator token."),
    ("depot_bus_role", false, false, "Set a bus's role in the roster: control keeps passengers off it, bus lets it take them. With for (a duration of at most 24h, such as 2h) the role is held that long and then the bus gets back the one it had; call again to renew. Needs an operator token."),
    ("depot_guard_update", false, false, "Update a bus's guard service in place to a guard image, without restarting the coordinator. It runs docker on the machine this server runs on, so it only works on the swarm manager. Without image, the one for the bus's architecture from setup.toml is used."),
    ("depot_cache_status", true, false, "One build cache key in detail: its pull request, state, generation, buses and sizes. Operators only."),
    ("depot_cache_drop", false, true, "Remove a build cache key's volumes on every bus, by key or by pull request; refused while a passenger holds the key. With forget_bus, forget the copies that bus held without asking it (for a bus gone for good). Needs an operator token."),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardPlan {
    pub image: String,
    pub command: String,
    pub service: String,
    pub found: bool,
}

#[async_trait]
pub trait Fleet: Send + Sync {
    async fn bus_standing(
        &self,
        name: &str,
        standing: &str,
        why: &str,
        now: bool,
    ) -> Result<Value, DepotError>;

    async fn bus_role(
        &self,
        name: &str,
        role: Role,
        why: &str,
        lease: Option<&str>,
    ) -> Result<Value, DepotError>;

    async fn drop_expected(&self, _name: &str) -> Result<bool, DepotError> {
        Ok(false)
    }

    async fn guard_resolve(
        &self,
        bus: &str,
        image: Option<&str>,
        gpu: Option<(&str, u32)>,
    ) -> Result<GuardPlan, DepotError>;

    async fn guard_apply(&self, bus: &str, plan: &GuardPlan) -> Result<Value, DepotError>;
}

pub(crate) fn is_ours(name: &str) -> bool {
    TOOLS.iter().any(|t| t.0 == name)
}

fn input_schema(tool: &str) -> Value {
    let string = json!({ "type": "string", "minLength": 1, "maxLength": NAME_MAX });
    let why = json!({ "type": "string", "maxLength": WHY_MAX, "default": DEFAULT_WHY, "description": "Why, kept in the roster and the audit." });
    let (props, required): (Value, &[&str]) = match tool {
        "depot_yard_maintain" => (
            json!({
                "name": string,
                "why": why,
                "now": { "type": "boolean", "default": false, "description": "Take the label off at once and stop the passengers riding there (the default is to drain)." },
            }),
            &["name"],
        ),
        "depot_bus_check_in" | "depot_bus_check_out" => {
            (json!({ "name": string, "why": why }), &["name"])
        }
        "depot_bus_role" => (
            json!({
                "name": string,
                "role": { "type": "string", "enum": ["control", "bus"] },
                "why": why,
                "for": { "type": "string", "description": "Hold the role this long (90, 45s, 30m, 2h; at most 24h), then put back the one the bus had." },
            }),
            &["name", "role"],
        ),
        "depot_guard_update" => (
            json!({
                "bus": string,
                "image": { "type": "string", "minLength": 1, "maxLength": 512, "description": "Default: guard_images for the bus's architecture in setup.toml next to the depot config, else guard_image." },
                "gpu_image": { "type": "string", "minLength": 1, "maxLength": 512, "description": "Also run the card probe from this guard: an image on the bus with nvidia-smi (gives the guard the engine socket and root)." },
                "gpu_expect": { "type": "integer", "minimum": 1, "maximum": 64, "default": 1, "description": "With gpu_image, how many cards the bus should list." },
            }),
            &["bus"],
        ),
        "depot_cache_status" => (json!({ "key": string }), &["key"]),
        _ => (
            json!({
                "key": string,
                "pr": { "type": "integer", "minimum": 1 },
                "repo": { "type": "string", "minLength": 1, "maxLength": NAME_MAX, "description": "owner/name of the repository of pr, when several repositories use the fleet." },
                "reason": { "type": "string", "maxLength": WHY_MAX, "default": DEFAULT_WHY, "description": "Why, kept in the audit." },
                "forget_bus": string,
            }),
            &[],
        ),
    };
    json!({
        "$schema": DRAFT_2020_12,
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

pub(crate) fn tools() -> impl Iterator<Item = Tool> {
    TOOLS.iter().map(|&(name, reads, destroys, about)| {
        Tool::new(name, about, schema(input_schema(name)))
            .with_raw_output_schema(schema(
                json!({ "$schema": DRAFT_2020_12, "type": "object" }),
            ))
            .with_annotations(
                ToolAnnotations::new()
                    .read_only(reads)
                    .destructive(destroys)
                    .idempotent(reads)
                    .open_world(false),
            )
    })
}

fn short(tool: &str, map: &Map<String, Value>, key: &str, max: usize) -> Result<String, Refused> {
    let value = text(tool, map, key)?;
    if value.is_empty() || value.chars().count() > max {
        return Err(bad(format!("{tool}: {key} is 1 to {max} characters")).into());
    }
    Ok(value.to_owned())
}

fn optional(
    tool: &str,
    map: &Map<String, Value>,
    key: &str,
    max: usize,
) -> Result<Option<String>, Refused> {
    map.contains_key(key)
        .then(|| short(tool, map, key, max))
        .transpose()
}

fn why(tool: &str, map: &Map<String, Value>, key: &str) -> Result<String, Refused> {
    let given = string(tool, map, key)?;
    match given {
        Some(text) if text.chars().count() > WHY_MAX => {
            Err(bad(format!("{tool}: {key} is at most {WHY_MAX} characters")).into())
        }
        Some(text) => Ok(text.to_owned()),
        None => Ok(DEFAULT_WHY.to_owned()),
    }
}

fn attached(fleet: Option<&Arc<dyn Fleet>>) -> Result<&Arc<dyn Fleet>, DepotError> {
    fleet.ok_or_else(|| {
        DepotError::new(
            ErrorCode::NotImplemented,
            "this server was started without a way to change the roster or the guards; start it with busfactory mcp --depot",
        )
    })
}

pub(crate) async fn answer(
    depot: &Depot,
    fleet: Option<&Arc<dyn Fleet>>,
    tool: &str,
    args: &Value,
    world: Option<&World>,
) -> Result<Value, Refused> {
    let approved_bus = world
        .and_then(|w| w.bus.as_ref())
        .map(|(_, host)| host.clone());
    Ok(match tool {
        "depot_yard_maintain" => {
            let m = arguments(tool, args, &["name"], &["why", "now"])?;
            let bus = approved_bus.map_or_else(|| short(tool, m, "name", NAME_MAX), Ok)?;
            let (why, now) = (why(tool, m, "why")?, flag(tool, m, "now")?);
            attached(fleet)?
                .bus_standing(&bus, "maintenance", &why, now)
                .await?
        }
        "depot_bus_check_in" | "depot_bus_check_out" => {
            let m = arguments(tool, args, &["name"], &["why"])?;
            let bus = approved_bus.map_or_else(|| short(tool, m, "name", NAME_MAX), Ok)?;
            let standing = if tool == "depot_bus_check_in" {
                "in"
            } else {
                "out"
            };
            let fleet = attached(fleet)?;
            let mut done = fleet
                .bus_standing(&bus, standing, &why(tool, m, "why")?, false)
                .await?;
            let given = short(tool, m, "name", NAME_MAX)?;
            if tool == "depot_bus_check_out" {
                let mut removed = Vec::new();
                if done["dropped_from_expected"].as_bool().unwrap_or(false) {
                    removed.push(bus.clone());
                }
                if !given.eq_ignore_ascii_case(&bus) && fleet.drop_expected(&given).await? {
                    removed.push(given.clone());
                }
                done["dropped_from_expected"] = json!(!removed.is_empty());
                done["expected_buses_removed"] = json!(removed);
            }
            done
        }
        "depot_bus_role" => {
            let m = arguments(tool, args, &["name", "role"], &["why", "for"])?;
            let bus = short(tool, m, "name", NAME_MAX)?;
            let role = match text(tool, m, "role")? {
                "control" => Role::Control,
                "bus" => Role::Bus,
                _ => return Err(bad(format!("{tool}: role is control or bus")).into()),
            };
            let lease = string(tool, m, "for")?;
            if let Some(lease) = lease {
                parse_duration_seconds(lease)?;
            }
            attached(fleet)?
                .bus_role(&bus, role, &why(tool, m, "why")?, lease)
                .await?
        }
        "depot_guard_update" => {
            let m = arguments(tool, args, &["bus"], &["image", "gpu_image", "gpu_expect"])?;
            let bus = short(tool, m, "bus", NAME_MAX)?;
            let image = optional(tool, m, "image", 512)?;
            let gpu_image = optional(tool, m, "gpu_image", 512)?;
            let expect = number(tool, m, "gpu_expect", 1, 64)?;
            if expect.is_some() && gpu_image.is_none() {
                return Err(bad(format!("{tool}: gpu_expect needs gpu_image")).into());
            }
            let gpu = gpu_image
                .as_deref()
                .map(|image| (image, expect.unwrap_or(1) as u32));
            let fleet = attached(fleet)?;
            let plan = match world.and_then(|w| w.guard.clone()) {
                Some(plan) => plan,
                None => fleet.guard_resolve(&bus, image.as_deref(), gpu).await?,
            };
            fleet.guard_apply(&bus, &plan).await?
        }
        "depot_cache_status" => {
            let m = arguments(tool, args, &["key"], &[])?;
            let key = short(tool, m, "key", NAME_MAX)?;
            json!(depot.client.cache_status().await?.only(&key)?)
        }
        _ => {
            let m = arguments(
                tool,
                args,
                &[],
                &["key", "pr", "repo", "reason", "forget_bus"],
            )?;
            let drop = CacheDrop {
                key: optional(tool, m, "key", NAME_MAX)?,
                pr: number(tool, m, "pr", 1, u64::MAX)?,
                repo: optional(tool, m, "repo", NAME_MAX)?,
                reason: Some(why(tool, m, "reason")?),
                forget_bus: match approved_bus {
                    Some(host) => Some(host),
                    None => optional(tool, m, "forget_bus", NAME_MAX)?,
                },
            };
            if drop.key.is_none() && drop.pr.is_none() && drop.forget_bus.is_none() {
                return Err(bad(format!("{tool} needs key, pr or forget_bus")).into());
            }
            json!(depot.client.cache_drop(&drop).await?)
        }
    })
}

pub(crate) fn target(tool: &str, args: &Value) -> Option<String> {
    let text = |key: &str| {
        args.get(key)
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(str::to_owned)
    };
    match tool {
        "depot_yard_maintain" | "depot_bus_check_out" => text("name"),
        "depot_guard_update" => text("bus"),
        "depot_cache_drop" => text("key")
            .or_else(|| {
                args.get("pr")
                    .and_then(Value::as_u64)
                    .map(|n| n.to_string())
            })
            .or_else(|| text("forget_bus")),
        _ => None,
    }
}

pub(crate) fn bus_named<'a>(tool: &str, args: &'a Value) -> Option<&'a str> {
    let key = match tool {
        "depot_yard_maintain" | "depot_bus_check_out" => "name",
        "depot_cache_drop" => "forget_bus",
        _ => return None,
    };
    args.get(key)
        .and_then(Value::as_str)
        .filter(|n| !n.is_empty())
}

pub(crate) fn confirm_message(tool: &str, args: &Value, target: &str) -> String {
    let field = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_owned);
    match tool {
        "depot_yard_maintain" if args["now"] == true => say("Confirm: take the bus {} out of placement now. Its label comes off at once and the passengers riding there are stopped.", &[target]),
        "depot_yard_maintain" => say("Confirm: drain the bus {}. It takes no new passengers, the ones riding finish, then its label comes off and it waits in the yard until it is checked in again.", &[target]),
        "depot_bus_check_out" => say("Confirm: take the bus {} out of the fleet. Its label is dropped, and each name it goes by that fleet.expected_buses lists in the depot config on this machine is taken out.", &[target]),
        "depot_guard_update" => {
            let image = field("image");
            let mut said = say(
                "Confirm: update the guard service of the bus {} in place to the image {}, running docker on this machine. The service carries the depot guard token.",
                &[target, image.as_deref().filter(|i| !i.is_empty()).unwrap_or("the guard image setup.toml names for the bus")],
            );
            if let Some(gpu) = field("gpu_image") {
                said.push_str(&say(" It also runs the card probe from {}: the guard service then gets the Docker socket and runs as root, which is control of the whole swarm.", &[&gpu]));
            }
            said
        }
        _ => match field("forget_bus") {
            Some(bus) => say("Confirm: forget the cache copies the bus {} held for {} without asking the bus. Do this only for a bus that is gone for good.", &[&bus, target]),
            None => say("Confirm: remove the build cache {} on every bus. It is refused while a passenger holds it.", &[target]),
        },
    }
}
