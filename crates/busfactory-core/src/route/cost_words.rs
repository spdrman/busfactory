use std::time::Duration;

use serde_json::Value;

pub const CLI_TRY: Duration = Duration::from_secs(30 * 60);

pub enum CostOf<'a> {
    Run { plan: &'a Value, headless: bool },
    LiveOnly(&'a Value),
    OneDriver,
    Unknown,
}

pub fn stops_once(amount: &str, of: &CostOf) -> String {
    let mut says = format!(
        "Stops once the cost it knows of reaches {amount}. Each working shift or CLI can go over by one message."
    );
    let (plan, headless) = match *of {
        CostOf::OneDriver => return says,
        CostOf::Unknown => {
            says.push_str(" Headless Claude Code stops can go over by the whole stop. Codex and Gemini stops report no cost, so this can't stop them.");
            return says;
        }
        CostOf::LiveOnly(plan) => (plan, false),
        CostOf::Run { plan, headless } => (plan, headless),
    };
    let stops: Vec<&Value> = plan["stops"].as_array().into_iter().flatten().collect();
    let live = |stop: &Value| stop["live"] == true && !headless;
    let named = |wanted: &dyn Fn(&Value) -> bool| {
        let found = stops.iter().filter(|stop| wanted(stop));
        let all: Vec<&str> = found.filter_map(|stop| stop["key"].as_str()).collect();
        let first = all.iter().take(3).copied().collect::<Vec<_>>().join(", ");
        let names = match all.len() {
            0..=3 => first,
            n => format!("{first} and {} more", n - 3),
        };
        (all.len(), names)
    };
    if matches!(of, CostOf::LiveOnly(_)) {
        let (others, names) = named(&|stop| !live(stop));
        if others > 0 {
            says.push_str(&format!(
                " Only live stops count for it, and it can't stop the others ({names})."
            ));
        }
        return says;
    }
    let (whole, by_stop) = named(&|stop| stop["runtime"] == "cli.claude" && !live(stop));
    let (silent, unheard) =
        named(&|stop| stop["runtime"] == "cli.codex" || stop["runtime"] == "cli.gemini");
    if silent > 0 && silent == stops.len() {
        let what = if amount == "this" {
            "This number"
        } else {
            amount
        };
        let minutes = CLI_TRY.as_secs() / 60;
        let last = plan["envelope"]["max_wall_seconds"].as_u64();
        let last = last.map_or(String::new(), |secs| {
            format!(", and no stop starts after {secs} seconds")
        });
        return format!(
            "{what} can't stop anything in this route: Codex and Gemini stops ({unheard}) report no cost. What does hold: each try of a stop ends after {minutes} minutes at most{last}."
        );
    }
    if whole > 0 {
        says.push_str(&format!(
            " Headless Claude Code stops ({by_stop}) can go over by the whole stop."
        ));
    }
    if silent > 0 {
        says.push_str(&format!(
            " Codex and Gemini stops ({unheard}) report no cost, so this can't stop them."
        ));
    }
    says
}
