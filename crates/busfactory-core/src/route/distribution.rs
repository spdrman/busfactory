//! #500: how the work of a compiled plan is spread over its stops and drivers, and the tree it is
//! shown as. Everything here reads the plan (and, for a live journey, the `route scheduler` object of
//! `execution_status`), so the MCP tools, the session panel and the screen all print the same numbers.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{json, Value};

/// The stop graph of a plan: keys in plan order, the stops each one hands over to (sequence and
/// route connections, never a loop or retry back connection), and how many earlier stops each one waits for.
pub(super) fn shape(plan: &Value) -> (Vec<&str>, Vec<Vec<usize>>, Vec<usize>) {
    let keys: Vec<&str> = plan["stops"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter_map(|s| s["key"].as_str())
        .collect();
    let at = |k: &str| keys.iter().position(|x| *x == k);
    let mut next = vec![Vec::new(); keys.len()];
    let mut waits = vec![0; keys.len()];
    for e in plan["connections"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
    {
        if !matches!(e["kind"].as_str(), Some("sequence" | "connection")) {
            continue;
        }
        if let (Some(f), Some(t)) = (
            e["from"].as_str().and_then(at),
            e["to"].as_str().and_then(at),
        ) {
            if !next[f].contains(&t) {
                next[f].push(t);
                waits[t] += 1;
            }
        }
    }
    (keys, next, waits)
}

/// Longest-path depth of every stop (a source is 0), and the longest path itself. A native
/// subagent runs inside its parent's stop, so it is on neither.
fn levels(plan: &Value) -> (Vec<usize>, Vec<usize>) {
    let (keys, next, mut waits) = shape(plan);
    let stops = plan["stops"].as_array().map_or(&[][..], Vec::as_slice);
    let native = |i: usize| stops[i]["invocation"]["kind"] == "native_subagent";
    let (mut depth, mut best, mut via) = (
        vec![0; keys.len()],
        vec![1; keys.len()],
        vec![None; keys.len()],
    );
    let mut ready: Vec<usize> = (0..keys.len()).filter(|&i| waits[i] == 0).collect();
    while let Some(i) = ready.pop() {
        for &t in &next[i] {
            depth[t] = depth[t].max(depth[i] + 1);
            if best[i] + 1 > best[t] || (best[i] + 1 == best[t] && via[t].is_some_and(|v| i < v)) {
                best[t] = best[i] + 1;
                via[t] = Some(i);
            }
            waits[t] -= 1;
            if waits[t] == 0 {
                ready.push(t);
            }
        }
    }
    let end = (0..keys.len())
        .filter(|&i| !native(i))
        .fold(None, |m: Option<usize>, i| match m {
            Some(b) if best[b] >= best[i] => Some(b),
            _ => Some(i),
        });
    let mut path: Vec<usize> = std::iter::successors(end, |&i| via[i]).collect();
    path.reverse();
    let depth = (0..keys.len())
        .map(|i| if native(i) { usize::MAX } else { depth[i] })
        .collect();
    (depth, path)
}

/// The numbers of a plan: stops per driver, model and runtime, the widest level and how many of its
/// stops can run at once, the leaves nobody reads, the critical path and the attached sessions it
/// needs against the ones attached (`attached_sessions.available`, when the plan carries it).
pub fn distribution(plan: &Value) -> Value {
    let stops = plan["stops"].as_array().map_or(&[][..], Vec::as_slice);
    let mut by = [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()];
    for s in stops {
        let driver = s["driver"].as_str().unwrap_or("?");
        let model = s["model"]
            .as_str()
            .or_else(|| plan["drivers"][driver]["model"].as_str())
            .filter(|m| !m.is_empty())
            .unwrap_or("unset");
        let runtime = s["runtime"].as_str().unwrap_or("?");
        for (map, key) in by.iter_mut().zip([driver, model, runtime]) {
            *map.entry(key.to_owned()).or_insert(0usize) += 1;
        }
    }
    let (keys, ..) = shape(plan);
    let (depth, path) = levels(plan);
    let mut per_level: BTreeMap<usize, usize> = BTreeMap::new();
    for &d in depth.iter().filter(|&&d| d != usize::MAX) {
        *per_level.entry(d).or_insert(0) += 1;
    }
    let (level, widest) = per_level
        .iter()
        .fold((0, 0), |m, (&l, &n)| if n > m.1 { (l, n) } else { m });
    // The journey takes `max_parallel` stops at a time (one when the route names none), and never
    // more than the journeys it may start in all.
    let parallel = plan["envelope"]["max_parallel"]
        .as_u64()
        .map_or(1, |n| n.max(1) as usize);
    let journeys = plan["envelope"]["max_driver_shifts"]
        .as_u64()
        .map(|n| n as usize);
    let at_once = widest.min(parallel).min(journeys.unwrap_or(usize::MAX));
    let capped_by = if at_once == widest {
        Value::Null
    } else if at_once == parallel {
        json!("max_parallel")
    } else {
        json!("max_driver_shifts")
    };
    // A leaf is a stop no other stop follows, reads or delegates to.
    let handed = |k: &str| {
        plan["connections"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .any(|e| {
                e["from"] == k
                    && e["to"] != k
                    && matches!(
                        e["kind"].as_str(),
                        Some("sequence" | "connection" | "loop" | "data" | "delegation")
                    )
            })
    };
    let leaves: Vec<&str> = keys
        .iter()
        .copied()
        .filter(|k| !handed(k))
        // `output = "none"` says the stop ends a branch on purpose.
        .filter(|k| {
            !stops
                .iter()
                .any(|s| s["key"] == *k && s["output"] == "none")
        })
        .collect();
    let attached = plan["attached_sessions"].as_object().map(|a| {
        let needed = a.get("needed").and_then(Value::as_u64).unwrap_or(0);
        let there = a.get("available").and_then(Value::as_u64);
        json!({ "needed": needed, "attached": there, "short_by": there.map(|n| needed.saturating_sub(n)) })
    });
    json!({
        "stops": stops.len(),
        "drivers": by[0],
        "models": by[1],
        "runtimes": by[2],
        "widest_level": { "level": level, "stops": widest, "at_once": at_once, "capped_by": capped_by },
        "leaves_unread": { "count": leaves.len(), "stops": leaves },
        "critical_path": path.iter().map(|&i| keys[i]).collect::<Vec<_>>(),
        "attached_sessions": attached,
    })
}

/// The lanes a fan-out splits into: each head with the stops that follow it one by one (a stop
/// with one successor, which has no other predecessor). Three heads or more make a group, which is
/// a list of lanes of stop indexes.
pub(super) fn lanes(plan: &Value) -> Vec<Vec<Vec<usize>>> {
    let (keys, next, waits) = shape(plan);
    let mut taken = BTreeSet::new();
    let mut groups = Vec::new();
    for f in plan["fan_out"].as_array().map_or(&[][..], Vec::as_slice) {
        let heads: Vec<usize> = f["to"]
            .as_array()
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .filter_map(|k| keys.iter().position(|x| Some(*x) == k.as_str()))
            .collect();
        if heads.len() < 3 {
            continue;
        }
        let group: Vec<Vec<usize>> = heads
            .iter()
            .map(|&h| {
                let mut lane = vec![h];
                while let [only] = next[*lane.last().unwrap_or(&h)][..] {
                    if waits[only] != 1 || lane.contains(&only) {
                        break;
                    }
                    lane.push(only);
                }
                lane
            })
            .collect();
        if group.iter().flatten().all(|i| taken.insert(*i)) {
            groups.push(group);
        }
    }
    groups
}

/// What the session screen draws as a diagram (#518): the stops with their driver and model, the
/// connections between them (`when` only if it is not "the stop before completed"), the fan-out groups
/// with how many of their lanes run at once, and the critical path as stop indexes. With `run`
/// (the `route scheduler` object of `execution_status`) each stop also has its state and session.
pub fn flow(plan: &Value, journey: Option<&Value>) -> Value {
    let stops = plan["stops"].as_array().map_or(&[][..], Vec::as_slice);
    let live = |key: &Value, field: &str| {
        journey
            .and_then(|r| r["stops"].as_array())
            .and_then(|all| all.iter().find(|s| s["stop"] == *key))
            .map_or(Value::Null, |s| s[field].clone())
    };
    let nodes: Vec<Value> = stops
        .iter()
        .map(|s| {
            let model = match s["model"].as_str() {
                Some(m) => json!(m),
                None => plan["drivers"][s["driver"].as_str().unwrap_or("?")]["model"].clone(),
            };
            json!({
                "key": s["key"], "driver": s["driver"], "model": model,
                "status": live(&s["key"], "status"), "session": live(&s["key"], "session"),
                "since_ms": live(&s["key"], "since_ms"), "attempts": live(&s["key"], "attempts"),
            })
        })
        .collect();
    let connections: Vec<Value> = plan["connections"]
        .as_array()
        .map_or(&[][..], Vec::as_slice)
        .iter()
        .filter(|e| e["kind"] != "data")
        .map(|e| {
            let usual = format!("{}.completed", e["from"].as_str().unwrap_or(""));
            let when = e["when"].as_str().filter(|w| *w != usual);
            json!({ "from": e["from"], "to": e["to"], "when": when, "times": e["max_iterations"] })
        })
        .collect();
    let at_once = |lanes: usize| {
        let cap = |k: &str| plan["envelope"][k].as_u64().map(|n| n as usize);
        lanes
            .min(cap("max_parallel").unwrap_or(1).max(1))
            .min(cap("max_driver_shifts").unwrap_or(usize::MAX))
    };
    let groups: Vec<Value> = lanes(plan)
        .iter()
        .map(|g| json!({ "lanes": g, "at_once": at_once(g.len()) }))
        .collect();
    json!({
        "name": plan["route"]["name"],
        "state": journey.map_or(Value::Null, |r| r["state"].clone()),
        "stops": nodes,
        "connections": connections,
        "groups": groups,
        "path": levels(plan).1,
    })
}

/// Names the attached session each running attached stop of a scheduled journey is on, as the
/// session's pool says (`queue`, its `attached_queue`), into the `session` of the stop's row in
/// `rows`. The pool keys a stop by its driver, so the running rows of a driver go to the running
/// stops of that driver in plan order. A running stop the pool does not list gets null.
pub fn place_sessions(rows: &mut [Value], plan: &Value, queue: Vec<Value>) {
    let attached = |row: &Value| {
        plan["stops"]
            .as_array()
            .and_then(|all| all.iter().find(|p| p["key"] == row["stop"]))
            .is_some_and(|p| p["runtime"] == "attached")
    };
    let (mut held, mut waiting): (Vec<Value>, Vec<Value>) =
        queue.into_iter().partition(|q| q["state"] == "running");
    waiting.retain(|q| q["state"] == "queued");
    for row in rows.iter_mut().filter(|r| r["status"] == "running") {
        if !attached(row) {
            continue;
        }
        let at = held.iter().position(|q| q["stop"] == row["driver"]);
        row["session"] = at.map_or(Value::Null, |i| held.remove(i)["session"].clone());
        if row["session"].is_null() {
            if let Some(i) = waiting.iter().position(|q| q["stop"] == row["driver"]) {
                waiting.remove(i);
                row["status"] = "queued".into();
            }
        }
    }
}

/// The plan of a route text when only the names of the drivers are known, as on the session's
/// screen: it is compiled against stand-ins that carry the name (so model and tool grants are the
/// defaults), and `None` says the text has no plan.
pub fn plan_with_roster(text: &str, stem: &str, roster: &[crate::DriverName]) -> Option<Value> {
    use crate::driver::{def, DefSource, Scope};
    let wf = crate::route::Route::parse(stem, text).ok()?;
    let drivers = roster
        .iter()
        .filter_map(|n| {
            let source = DefSource {
                path: None,
                scope: Scope::Builtin,
            };
            let (stand_in, _) =
                def::parse(&format!("---\nname: {n}\ndescription: {n}\n---\n"), source).ok()?;
            Some((n.clone(), stand_in))
        })
        .collect();
    crate::route::compile::compile(&wf, text, &drivers, &crate::Redactor::new()).ok()
}

/// The panel a client or the screen shows: `{title, message, columns, rows}`. The rows are the tree
/// by `parent`, a fan-out of three lanes or more collapsed to one row, the critical path marked
/// with `*`. `run` is the `route scheduler` object of `execution_status` for a live journey: it adds each stop's
/// state. `message` is the summary of the numbers.
pub fn panel(plan: &Value, journey: Option<&Value>) -> Value {
    let stops = plan["stops"].as_array().map_or(&[][..], Vec::as_slice);
    let (keys, ..) = shape(plan);
    let (_, path) = levels(plan);
    // A live journey shows every stop, since its state is what is asked for.
    let groups = if journey.is_some() {
        Vec::new()
    } else {
        lanes(plan)
    };
    let member: HashMap<usize, usize> = groups
        .iter()
        .enumerate()
        .flat_map(|(g, lanes)| lanes.iter().flatten().map(move |&i| (i, g)))
        .collect();
    let state_of = |k: &str| {
        journey
            .and_then(|r| r["stops"].as_array())
            .and_then(|all| all.iter().find(|s| s["stop"] == k))
            .and_then(|s| s["status"].as_str())
            .unwrap_or("-")
            .to_owned()
    };
    let text = |s: &Value, k: &str| s[k].as_str().unwrap_or("-").to_owned();
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut shown = BTreeSet::new();
    // Depth-first over the parent tree, siblings in plan order.
    fn walk<'a>(
        parent: Option<&'a str>,
        depth: usize,
        stops: &'a [Value],
        visit: &mut dyn FnMut(usize, usize),
    ) {
        for (i, s) in stops.iter().enumerate() {
            if s["parent"].as_str() == parent {
                visit(i, depth);
                walk(s["key"].as_str(), depth + 1, stops, visit);
            }
        }
    }
    let mut order = Vec::new();
    walk(None, 0, stops, &mut |i, d| order.push((i, d)));
    for (i, depth) in order {
        let pad = "  ".repeat(depth);
        if let Some(&g) = member.get(&i) {
            if !shown.insert(g) {
                continue;
            }
            let lanes = &groups[g];
            let all: Vec<usize> = lanes.iter().flatten().copied().collect();
            let uniq = |k: &str| {
                let mut v: Vec<String> = all.iter().map(|&j| text(&stops[j], k)).collect();
                v.sort();
                v.dedup();
                v.join(", ")
            };
            let mut counts: BTreeMap<String, usize> = BTreeMap::new();
            for &j in &all {
                *counts.entry(state_of(keys[j])).or_insert(0) += 1;
            }
            let state = if journey.is_some() {
                counts
                    .iter()
                    .map(|(s, n)| format!("{s} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            } else {
                String::new()
            };
            let first = keys[lanes[0][0]];
            let last = keys[*lanes[lanes.len() - 1].last().unwrap_or(&lanes[0][0])];
            rows.push(vec![
                format!(
                    "{pad}{first} to {last}: {} stops, one runs per lane",
                    all.len()
                ),
                uniq("driver"),
                uniq("model"),
                uniq("runtime"),
                String::new(),
                String::new(),
                if all.iter().any(|j| path.contains(j)) {
                    "*"
                } else {
                    ""
                }
                .to_owned(),
                state,
            ]);
            continue;
        }
        let s = &stops[i];
        rows.push(vec![
            format!("{pad}{}", keys[i]),
            text(s, "driver"),
            s["model"]
                .as_str()
                .or_else(|| plan["drivers"][text(s, "driver")]["model"].as_str())
                .unwrap_or("-")
                .to_owned(),
            text(s, "runtime"),
            text(s, "isolation"),
            s["attach_to"].as_str().unwrap_or("").to_owned(),
            if path.contains(&i) { "*" } else { "" }.to_owned(),
            if journey.is_some() {
                // A running attached stop says which session it is on (`execution_status` has it).
                let on = journey
                    .and_then(|r| r["stops"].as_array())
                    .and_then(|all| all.iter().find(|s| s["stop"] == keys[i]))
                    .and_then(|s| s["session"].as_str());
                match on {
                    Some(name) => format!("{} on {name}", state_of(keys[i])),
                    None => state_of(keys[i]),
                }
            } else {
                String::new()
            },
        ]);
    }
    let d = distribution(plan);
    let pairs = |v: &Value| {
        v.as_object()
            .map(|m| {
                m.iter()
                    .map(|(k, n)| format!("{k} {n}"))
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    };
    let w = &d["widest_level"];
    let mut message = vec![
        format!(
            "{} stops. Per driver: {}.",
            d["stops"],
            pairs(&d["drivers"])
        ),
        format!(
            "Per model: {}. Per runtime: {}.",
            pairs(&d["models"]),
            pairs(&d["runtimes"])
        ),
        format!(
            "Widest level: {} stops, {} run at once{}.",
            w["stops"],
            w["at_once"],
            w["capped_by"]
                .as_str()
                .map_or(String::new(), |c| format!(" (capped by {c})"))
        ),
        format!("Leaves nobody reads: {}.", d["leaves_unread"]["count"]),
    ];
    if let Some(a) = d["attached_sessions"].as_object() {
        message.push(match a["attached"].as_u64() {
            Some(n) => format!("Attached sessions: needs {}, {n} attached.", a["needed"]),
            None => format!(
                "Attached sessions: needs {}, how many are attached is not known here.",
                a["needed"]
            ),
        });
    }
    message.push("Critical path marked with *.".to_owned());
    if let Some(r) = journey {
        message.push(format!(
            "Run state: {}. A running attached stop shows its session; the host a gate runs on is not reported by execution_status.",
            r["state"].as_str().unwrap_or("unknown")
        ));
    }
    json!({
        "title": format!("route {}", plan["route"]["name"].as_str().unwrap_or("?")),
        "message": message.join("\n"),
        "columns": ["stop", "driver", "model", "runtime", "isolation", "attach_to", "path", "state"],
        "rows": rows,
    })
}
