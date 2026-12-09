//! `skill list` and `skill show`.

use busfactory_core::skill;
use rmcp::model::Tool;
use serde_json::{json, Value};

use super::{needs, tool, Answer};
use crate::read::{failed, take};
use crate::Server;

use crate::read::scope_name;

pub(super) fn tools() -> Vec<Tool> {
    let row = json!({ "name": { "type": "string" }, "scope": { "type": "string" }, "path": { "type": "string" }, "description": { "type": "string" }, "shadowed": { "type": "array", "items": { "type": "string" } } });
    let mut shown = row.clone();
    shown["body"] = json!({ "type": "string" });
    vec![
        tool(
            "skill_list",
            "The skills of the project and the user, the winner of each name, with the paths they shadow.",
            json!({}),
            &[],
            json!({ "skills": { "type": "array", "items": { "type": "object", "properties": row } } }),
            &["skills"],
        ),
        tool(
            "skill_show",
            "One skill: where it is, its description and its body.",
            json!({ "name": { "type": "string" } }),
            &["name"],
            shown,
            &["name", "scope", "path", "description", "body"],
        ),
    ]
}

pub(super) fn call(server: &Server, name: &str, args: &Value) -> Answer {
    if !matches!(name, "skill_list" | "skill_show") {
        return None;
    }
    Some((|| {
        let map = take(
            args,
            name,
            if name == "skill_show" { &["name"] } else { &[] },
        )?;
        let set = skill::discover(&server.project, Some(&server.config.join("skills")), &[]);
        let row = |n: &str| {
            let s = &set.skills[n];
            let shown = |p: &Value| p.as_str().map(|p| server.shorten(p));
            json!({
                "name": s.name,
                "scope": scope_name(&s.scope),
                "path": shown(&json!(s.path)),
                "description": s.description,
                "shadowed": set.shadowed.iter().filter(|o| o.name == n).map(|o| shown(&json!(o.path))).collect::<Vec<_>>(),
            })
        };
        if name == "skill_list" {
            let rows: Vec<Value> = set.skills.keys().map(|n| row(n)).collect();
            return Ok(server.data_result("the list of skills", json!({ "skills": rows })));
        }
        let wanted = needs(&map, name, "name")?;
        let Some(body) = set.body(wanted) else {
            return Ok(failed(
                server,
                &format!("no skill named {wanted} (skill_list shows what exists)"),
            ));
        };
        let mut v = row(wanted);
        v["body"] = json!(body);
        Ok(server.data_result("a skill", v))
    })())
}
