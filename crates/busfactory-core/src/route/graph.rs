//! The definition graph of a route (#283, spec section 4.2): connection conditions, and the static
//! checks `Route::parse` makes before anything can run. A chain needs little of this; connections,
//! parents, native stops and loops need all of it.
//!
//! The graph is the stops busfactory schedules (every stop but a native subagent) joined by the connections.
//! A connection with `max_iterations` goes back to an earlier stop and is a loop; every other connection goes
//! forward, and the forward connections must make a DAG that starts at the first stop and reaches every
//! scheduled stop.

use std::fmt;

use super::{jev, reads, var, Mode, Output, Route, RouteError, StopIsolation, Var};

/// The most stops a route that uses any field added in #283 may have.
pub const MAX_STOPS: usize = 256;

/// What a connection condition can say about a stop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pred {
    Completed,
    Failed,
    /// The stop's JSON artifact parsed; only a stop with `output = "json"` has one.
    ArtifactValid,
}

/// A connection's `when`: `<stop>.<completed|failed|artifact_valid>` joined with `!`, `&&` and `||`
/// (`&&` binds tighter; there are no parentheses).
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Cond {
    Is { stop: String, what: Pred },
    Not(Box<Cond>),
    All(Vec<Cond>),
    Any(Vec<Cond>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tok<'a> {
    Not,
    And,
    Or,
    Word(&'a str),
}

impl Cond {
    pub fn parse(text: &str) -> Result<Self, String> {
        // The longest `when` a connection may have.
        const MAX_WHEN_BYTES: usize = 256;
        if text.len() > MAX_WHEN_BYTES {
            return Err(format!(
                "{} bytes, the most is {MAX_WHEN_BYTES}",
                text.len()
            ));
        }
        let bytes = text.as_bytes();
        let mut toks = Vec::new();
        let mut i = 0;
        while i < bytes.len() {
            let c = bytes[i];
            let word = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"_-.".contains(&c);
            match c {
                b' ' | b'\t' => i += 1,
                b'!' => {
                    toks.push(Tok::Not);
                    i += 1;
                }
                b'&' if bytes.get(i + 1) == Some(&b'&') => {
                    toks.push(Tok::And);
                    i += 2;
                }
                b'|' if bytes.get(i + 1) == Some(&b'|') => {
                    toks.push(Tok::Or);
                    i += 2;
                }
                c if word(c) => {
                    let start = i;
                    while i < bytes.len() && word(bytes[i]) {
                        i += 1;
                    }
                    toks.push(Tok::Word(&text[start..i]));
                }
                _ => {
                    let ch = text[i..].chars().next().unwrap_or('?');
                    return Err(format!("unexpected `{}` at byte {i}", ch.escape_default()));
                }
            }
        }
        any(&toks)
    }

    /// Every `<stop>.<pred>` in the condition, in order.
    pub fn atoms(&self) -> Vec<(&str, Pred)> {
        match self {
            Cond::Is { stop, what } => vec![(stop.as_str(), *what)],
            Cond::Not(c) => c.atoms(),
            Cond::All(cs) | Cond::Any(cs) => cs.iter().flat_map(Cond::atoms).collect(),
        }
    }
}

fn any(toks: &[Tok<'_>]) -> Result<Cond, String> {
    let parts = toks
        .split(|t| *t == Tok::Or)
        .map(all)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(one_or(parts, Cond::Any))
}

fn all(toks: &[Tok<'_>]) -> Result<Cond, String> {
    let parts = toks
        .split(|t| *t == Tok::And)
        .map(unary)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(one_or(parts, Cond::All))
}

fn one_or(mut parts: Vec<Cond>, many: fn(Vec<Cond>) -> Cond) -> Cond {
    if parts.len() == 1 {
        parts.remove(0)
    } else {
        many(parts)
    }
}

fn unary(toks: &[Tok<'_>]) -> Result<Cond, String> {
    const WANT: &str =
        "want <stop>.completed, <stop>.failed or <stop>.artifact_valid, joined with !, && and ||";
    match toks {
        [Tok::Not, rest @ ..] => Ok(Cond::Not(Box::new(unary(rest)?))),
        [Tok::Word(w)] => {
            let (stop, what) = w.rsplit_once('.').ok_or_else(|| format!("`{w}`: {WANT}"))?;
            let what = match what {
                "completed" => Pred::Completed,
                "failed" => Pred::Failed,
                "artifact_valid" => Pred::ArtifactValid,
                _ => return Err(format!("`{w}`: {WANT}")),
            };
            crate::ids::DriverName::new(stop).map_err(|_| format!("`{w}`: {WANT}"))?;
            Ok(Cond::Is {
                stop: stop.to_owned(),
                what,
            })
        }
        _ => Err(WANT.to_owned()),
    }
}

/// The canonical spelling, which is what a plan records.
impl fmt::Display for Cond {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Cond::Is { stop, what } => {
                let what = match what {
                    Pred::Completed => "completed",
                    Pred::Failed => "failed",
                    Pred::ArtifactValid => "artifact_valid",
                };
                write!(f, "{stop}.{what}")
            }
            Cond::Not(c) => write!(f, "!{c}"),
            Cond::All(cs) | Cond::Any(cs) => {
                let join = if matches!(self, Cond::All(_)) {
                    " && "
                } else {
                    " || "
                };
                let parts: Vec<String> = cs.iter().map(ToString::to_string).collect();
                f.write_str(&parts.join(join))
            }
        }
    }
}

/// The forward connections as adjacency, and for every stop the stops that run before it
/// (`before[i][j]`: `j` is an ancestor of `i` through forward connections). Only meaningful for a
/// route with connections.
pub struct Dag {
    pub next: Vec<Vec<usize>>,
    pub before: Vec<Vec<bool>>,
    /// The stops in an order where every forward connection goes forward. Shorter than the stops when
    /// the connections have a cycle: what is missing is on or after it, and `before` is then empty.
    pub order: Vec<usize>,
}

impl Dag {
    pub fn of(wf: &Route) -> Self {
        let n = wf.stops.len();
        let mut next = vec![Vec::new(); n];
        let mut into = vec![0usize; n];
        for r in wf.connections.iter().filter(|r| r.max_iterations.is_none()) {
            if let (Some(f), Some(t)) = (wf.index(&r.from), wf.index(&r.to)) {
                if !next[f].contains(&t) {
                    next[f].push(t);
                    into[t] += 1;
                }
            }
        }
        // Kahn's algorithm, smallest index first so the order is the file's where it can be.
        let mut ready: std::collections::BTreeSet<usize> =
            (0..n).filter(|&i| into[i] == 0).collect();
        let mut order = Vec::with_capacity(n);
        while let Some(i) = ready.pop_first() {
            order.push(i);
            for &t in &next[i] {
                into[t] -= 1;
                if into[t] == 0 {
                    ready.insert(t);
                }
            }
        }
        let mut before = Vec::new();
        if order.len() == n {
            before = vec![vec![false; n]; n];
            for &i in &order {
                let row = before[i].clone();
                for &t in &next[i] {
                    for (b, r) in before[t].iter_mut().zip(&row) {
                        *b |= *r;
                    }
                    before[t][i] = true;
                }
            }
        }
        Dag {
            next,
            before,
            order,
        }
    }
}

/// Everything about the file as a whole that `parse` can't see one stop at a time.
pub(super) fn check(wf: &Route) -> Result<(), RouteError> {
    let n = wf.stops.len();
    let stop = |i: usize, why: String| RouteError::Stop { stop: i + 1, why };
    let file = RouteError::Invalid;
    let routed = !wf.connections.is_empty();

    let new_fields = routed
        || wf.revision.is_some()
        || wf.limits.is_some()
        || !wf.approvals.is_empty()
        || wf.stops.iter().any(|s| {
            s.id.is_some()
                || s.parent.is_some()
                || s.mode != Mode::BusfactoryManaged
                || s.runtime != super::Runtime::Busfactory
                || !s.requires.is_empty()
                || s.isolation != StopIsolation::None
                || s.output != Output::Summary
        });
    if new_fields && n > MAX_STOPS {
        return Err(file(format!(
            "{n} stops: a route that uses connections, ids or the other fields added in #283 has at most {MAX_STOPS}"
        )));
    }
    if let Some(r) = &wf.revision {
        let ok = !r.is_empty()
            && r.len() <= 64
            && r.chars()
                .all(|c| c.is_ascii_alphanumeric() || "._+-".contains(c));
        if !ok {
            return Err(file(format!(
                "revision {:?}: want up to 64 letters, digits, `.`, `_`, `+` or `-`",
                r.chars().take(80).collect::<String>()
            )));
        }
    }
    for (i, s) in wf.stops.iter().enumerate() {
        if let Some(id) = &s.id {
            if let Some(j) = (0..i).find(|&j| wf.stops[j].id.as_ref() == Some(id)) {
                return Err(stop(
                    i,
                    format!("id `{id}` is already the id of stop {}", j + 1),
                ));
            }
            if let Some(j) = (0..n).find(|&j| j != i && wf.stops[j].driver == *id) {
                return Err(stop(
                    i,
                    format!(
                        "id `{id}` is the driver of stop {}, so `stops.{id}.summary` could mean either",
                        j + 1
                    ),
                ));
            }
        }
        for (k, c) in s.requires.iter().enumerate() {
            if s.requires[..k].contains(c) {
                return Err(stop(i, format!("requires lists {} twice", c.as_str())));
            }
        }
    }
    let native: Vec<bool> = (0..n).map(|i| wf.native(i)).collect();
    for (i, s) in wf.stops.iter().enumerate() {
        let parent = match &s.parent {
            None => None,
            Some(p) => match (0..i).find(|&j| wf.key(j) == p) {
                None => {
                    return Err(stop(
                        i,
                        format!(
                            "parent `{}` is not a stop that comes before this one",
                            p.chars().take(80).collect::<String>()
                        ),
                    ))
                }
                Some(j) if native[j] => {
                    return Err(stop(
                        i,
                        format!(
                        "parent `{p}` is a native subagent; busfactory does not nest under those"
                    ),
                    ))
                }
                Some(j) => Some(j),
            },
        };
        if s.mode == Mode::Native {
            let info = jev::runtime_info(s.runtime);
            if !info.capabilities.contains(&"native_child_lineage") {
                return Err(stop(
                    i,
                    format!(
                        "mode native needs a runtime with native_child_lineage, and {} has none",
                        info.id
                    ),
                ));
            }
            let Some(p) = parent else {
                return Err(stop(
                    i,
                    "a native subagent needs a parent stop that launches it".into(),
                ));
            };
            if wf.stops[p].runtime != s.runtime {
                return Err(stop(
                    i,
                    format!(
                        "a native subagent runs in its parent's process, so it needs its parent's runtime ({})",
                        wf.stops[p].runtime.as_str()
                    ),
                ));
            }
        }
        if native[i] {
            if wf.key(i).contains('#') {
                return Err(stop(
                    i,
                    format!(
                        "two stops run driver {} as native subagents; give them ids, which become their names",
                        s.driver
                    ),
                ));
            }
            if s.gate.is_some() {
                return Err(stop(
                    i,
                    "a gate runs after a stop busfactory schedules; a native subagent is not one"
                        .into(),
                ));
            }
            if s.retries > 0 {
                return Err(stop(
                    i,
                    "on_fail retries a stop busfactory schedules; a native subagent is not one"
                        .into(),
                ));
            }
            if !reads(&s.prompt).is_empty() {
                return Err(stop(
                    i,
                    "a native subagent takes its task from its parent, so its prompt can't use {{...}}".into(),
                ));
            }
            if s.isolation != StopIsolation::None {
                return Err(stop(
                    i,
                    "isolation = \"git_worktree\" needs a busfactory-managed stop; a native subagent shares its parent's process".into(),
                ));
            }
            if s.output == Output::Json {
                return Err(stop(
                    i,
                    "output = \"json\" is for a stop busfactory schedules; a native subagent reports to its parent".into(),
                ));
            }
        }
        if routed && s.retries > 0 {
            return Err(stop(
                i,
                "on_fail retries the stop before in a chain; with connections, write a connection back with max_iterations".into(),
            ));
        }
        // Nobody reads a native subagent's summary: busfactory never gets one of its own.
        for key in reads(&s.prompt) {
            let Some(Var::Stop(name)) = var(&key) else {
                continue;
            };
            let j = if routed {
                wf.index(&name)
            } else {
                (0..i).rev().find(|&j| wf.stops[j].answers_to(&name))
            };
            if j.is_some_and(|j| native[j]) {
                return Err(stop(
                    i,
                    format!(
                        "`{key}` is a native subagent's; it reports to its parent, not to busfactory"
                    ),
                ));
            }
        }
    }
    /// The checks a route with connections needs: connection ends, cycles, loops, conditions,
    /// reachability and what each stop reads.
    fn connections(wf: &Route, native: &[bool]) -> Result<(), RouteError> {
        /// The most connections a route may have.
        const MAX_CONNECTIONS: usize = 1024;
        /// The most times one connection back may be taken in a journey.
        const MAX_ITERATIONS: u32 = 10;
        let n = wf.stops.len();
        let at =
            |r: usize, why: String| RouteError::Invalid(format!("connection {}: {why}", r + 1));
        let short = |s: &str| s.chars().take(80).collect::<String>();
        if wf.connections.len() > MAX_CONNECTIONS {
            return Err(RouteError::Invalid(format!(
                "{} connections, the most is {MAX_CONNECTIONS}",
                wf.connections.len()
            )));
        }
        let mut ends = Vec::new();
        for (ri, r) in wf.connections.iter().enumerate() {
            let f = wf
                .index(&r.from)
                .ok_or_else(|| at(ri, format!("`from` names no stop: {}", short(&r.from))))?;
            let t = wf
                .index(&r.to)
                .ok_or_else(|| at(ri, format!("`to` names no stop: {}", short(&r.to))))?;
            for (end, i) in [("from", f), ("to", t)] {
                if native[i] {
                    return Err(at(
                        ri,
                        format!(
                            "`{end}` is a native subagent ({}); busfactory does not schedule those, its parent does",
                            wf.key(i)
                        ),
                    ));
                }
            }
            if let Some(k) = r
                .max_iterations
                .filter(|k| !(1..=MAX_ITERATIONS).contains(k))
            {
                return Err(at(
                    ri,
                    format!("max_iterations {k}: want 1 to {MAX_ITERATIONS}"),
                ));
            }
            if let Some(other) = ends.iter().position(|e| *e == (f, t)) {
                return Err(at(
                    ri,
                    format!(
                        "goes from {} to {} like connection {}",
                        r.from,
                        r.to,
                        other + 1
                    ),
                ));
            }
            ends.push((f, t));
        }
        // The first stop is where a journey starts; nothing but a loop goes back into it.
        if let Some(ri) = wf
            .connections
            .iter()
            .position(|r| r.max_iterations.is_none() && wf.index(&r.to) == Some(0))
        {
            return Err(at(
                ri,
                "the first stop is where the route starts; only a loop (max_iterations) may go back to it".into(),
            ));
        }
        let dag = Dag::of(wf);
        if dag.order.len() < n {
            // What Kahn's algorithm could not order: the stops on or after a cycle.
            let names: Vec<&str> = (0..n)
                .filter(|i| !dag.order.contains(i))
                .take(8)
                .map(|i| wf.key(i))
                .collect();
            return Err(RouteError::Invalid(format!(
                "the connections make a cycle through {}; a loop needs max_iterations on the connection that goes back",
                names.join(", ")
            )));
        }
        for (ri, r) in wf.connections.iter().enumerate() {
            let (f, t) = ends[ri];
            if r.max_iterations.is_some() && !(f == t || dag.before[f][t]) {
                return Err(at(
                    ri,
                    "max_iterations is for a connection that goes back to an earlier stop".into(),
                ));
            }
            for (name, what) in r.when.atoms() {
                let Some(j) = wf.index(name) else {
                    return Err(at(ri, format!("when: `{name}` names no stop")));
                };
                if native[j] {
                    return Err(at(
                        ri,
                        format!("when: `{name}` is a native subagent; busfactory sees no outcome of its own for it"),
                    ));
                }
                if j != f && !dag.before[f][j] {
                    return Err(at(
                        ri,
                        format!("when: `{name}` does not run before this connection"),
                    ));
                }
                if what == Pred::ArtifactValid && wf.stops[j].output != Output::Json {
                    return Err(at(
                        ri,
                        format!(
                            "when: `{name}.artifact_valid` needs output = \"json\" on stop {name}"
                        ),
                    ));
                }
            }
        }
        // Every scheduled stop is reached from the first one.
        let mut seen = vec![false; n];
        let mut stack = vec![0];
        while let Some(i) = stack.pop() {
            if !std::mem::replace(&mut seen[i], true) {
                stack.extend(dag.next[i].iter().copied());
            }
        }
        if let Some(i) = (0..n).find(|&i| !seen[i] && !native[i]) {
            return Err(RouteError::Invalid(format!(
                "no connection reaches stop {} from the first stop",
                wf.key(i)
            )));
        }
        for (i, s) in wf.stops.iter().enumerate().filter(|(i, _)| !native[*i]) {
            let bad = |why: String| RouteError::Stop { stop: i + 1, why };
            for key in reads(&s.prompt) {
                match var(&key) {
                    Some(Var::Prev) => {
                        let into = dag.next.iter().filter(|next| next.contains(&i)).count();
                        if into != 1 {
                            return Err(bad(
                                "`{{prev.summary}}` needs exactly one connection into this stop; name the stop with {{stops.<key>.summary}}".into(),
                            ));
                        }
                    }
                    Some(Var::Stop(name)) => match wf.index(&name) {
                        Some(j) if dag.before[i][j] => {}
                        _ => {
                            return Err(bad(format!(
                                "`{key}` names a stop that does not run before this one"
                            )))
                        }
                    },
                    _ => {}
                }
            }
            if let Some(p) = s.parent.as_deref().and_then(|p| wf.index(p)) {
                if !dag.before[i][p] {
                    return Err(bad(format!(
                        "parent `{}` does not run before this stop",
                        wf.key(p)
                    )));
                }
            }
        }
        Ok(())
    }
    if routed {
        connections(wf, &native)?;
    }
    if let Some(l) = &wf.limits {
        for (name, value, max) in [
            ("max_driver_shifts", l.max_driver_shifts, 1000),
            ("max_parallel", l.max_parallel, 64),
            ("max_wall_seconds", l.max_wall_seconds, 604_800),
        ] {
            if let Some(v) = value.filter(|v| !(1..=max).contains(v)) {
                return Err(file(format!("limits.{name} = {v}: want 1 to {max}")));
            }
        }
    }
    for (k, c) in wf.approvals.iter().enumerate() {
        if wf.approvals[..k].contains(c) {
            return Err(file(format!(
                "approvals.required_for lists {} twice",
                c.as_str()
            )));
        }
    }
    if let Some(max) = wf.limits.and_then(|l| l.max_driver_shifts) {
        let worst = worst_case_shifts(wf);
        if worst > u64::from(max) {
            return Err(file(format!(
                "the route can start up to {worst} driver shifts, more than limits.max_driver_shifts = {max}"
            )));
        }
    }
    Ok(())
}

/// The most driver journeys busfactory can start for the route: every scheduled stop once, plus for a
/// chain two journeys per retry (the stop and the one before it), and for connections, every time a connection
/// back may be taken, everything from the stop it goes back to onwards. Each connection's
/// `max_iterations` counts every time that connection is taken in a journey. Native subagents are not
/// counted: they run inside their parent's process, where the vendor bounds them.
pub fn worst_case_shifts(wf: &Route) -> u64 {
    let n = wf.stops.len();
    let scheduled: Vec<bool> = (0..n).map(|i| !wf.native(i)).collect();
    let mut total = scheduled.iter().filter(|s| **s).count() as u64;
    if wf.connections.is_empty() {
        for (i, s) in wf.stops.iter().enumerate().filter(|(i, _)| scheduled[*i]) {
            let pair = if (0..i).any(|j| scheduled[j]) { 2 } else { 1 };
            total = total.saturating_add(u64::from(s.retries) * pair);
        }
        return total;
    }
    let dag = Dag::of(wf);
    for r in &wf.connections {
        let (Some(k), Some(to)) = (r.max_iterations, wf.index(&r.to)) else {
            continue;
        };
        let after = (0..n)
            .filter(|&j| scheduled[j] && (j == to || dag.before.get(j).is_some_and(|b| b[to])))
            .count() as u64;
        total = total.saturating_add(u64::from(k).saturating_mul(after));
    }
    total
}
