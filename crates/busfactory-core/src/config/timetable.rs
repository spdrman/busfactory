//! `[[timetable]]` (#391): a shift a route scheduler outside busfactory starts. busfactory only prints the crontab
//! line, launchd plist and systemd units for it (`busfactory timetable print`); it never installs one.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::ids::DriverName;
use crate::route::valid_name;

#[derive(Clone, PartialEq, Debug, Serialize, Deserialize)]
pub struct Timetable {
    /// Names the timetable, the launchd label and the systemd units.
    pub name: String,
    pub driver: String,
    pub prompt: String,
    /// Five fields: minute hour day-of-month month day-of-week (numbers, `*`, `a-b`, `a,b`, `*/n`).
    pub cron: String,
    /// Absolute path of the project the shift works in (`--cwd`).
    pub project: PathBuf,
    /// Handed to the shift as `BUSFACTORY_MAX_COST_USD`.
    pub max_cost_usd: Option<f64>,
}

/// The five cron fields as sorted values; `None` is `*`. Day of week is 0 (Sunday) to 6.
#[derive(Clone, PartialEq, Debug)]
pub struct Cron {
    pub minute: Option<Vec<u32>>,
    pub hour: Option<Vec<u32>>,
    pub day: Option<Vec<u32>>,
    pub month: Option<Vec<u32>>,
    pub weekday: Option<Vec<u32>>,
}

impl Timetable {
    /// The cron field sets, or why the expression is not one busfactory can print for all three forms.
    pub fn cron_fields(&self) -> Result<Cron, String> {
        // The most launchd `StartCalendarInterval` entries one schedule may expand to.
        const MAX_ENTRIES: usize = 128;

        fn field(text: &str, lo: u32, hi: u32, what: &str) -> Result<Option<Vec<u32>>, String> {
            let bad = |why: &str| format!("cron {what} {text:?}: {why}");
            let num = |s: &str| {
                s.parse::<u32>()
                    .ok()
                    .filter(|n| (lo..=hi).contains(n))
                    .ok_or_else(|| bad(&format!("want a number from {lo} to {hi}")))
            };
            let mut out = Vec::new();
            for item in text.split(',') {
                let (range, step) = match item.split_once('/') {
                    Some((r, s)) => (
                        r,
                        Some(
                            s.parse::<u32>()
                                .ok()
                                .filter(|s| *s > 0)
                                .ok_or_else(|| bad("the step is a number above 0"))?,
                        ),
                    ),
                    None => (item, None),
                };
                let (from, to) = match range {
                    "*" => (lo, hi),
                    r => match r.split_once('-') {
                        Some((a, b)) => (num(a)?, num(b)?),
                        None => {
                            let n = num(r)?;
                            (n, if step.is_some() { hi } else { n })
                        }
                    },
                };
                if from > to {
                    return Err(bad("the range runs backwards"));
                }
                out.extend((from..=to).step_by(step.unwrap_or(1) as usize));
            }
            out.sort_unstable();
            out.dedup();
            Ok(Some(out).filter(|v| v.len() as u32 != hi - lo + 1))
        }

        let parts: Vec<&str> = self.cron.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts[..] else {
            return Err(format!(
                "cron {:?}: want five fields, minute hour day-of-month month day-of-week",
                self.cron
            ));
        };
        let mut weekday = field(weekday, 0, 7, "day of week")?;
        if let Some(w) = &mut weekday {
            // 7 is Sunday too.
            w.iter_mut().for_each(|d| *d %= 7);
            w.sort_unstable();
            w.dedup();
            if w.len() == 7 {
                weekday = None;
            }
        }
        let cron = Cron {
            minute: field(minute, 0, 59, "minute")?,
            hour: field(hour, 0, 23, "hour")?,
            day: field(day, 1, 31, "day of month")?,
            month: field(month, 1, 12, "month")?,
            weekday,
        };
        if cron.day.is_some() && cron.weekday.is_some() {
            return Err("cron sets a day of month and day of week; cron runs on either, launchd and systemd only on both, so use one of them".into());
        }
        let n = [
            &cron.minute,
            &cron.hour,
            &cron.day,
            &cron.month,
            &cron.weekday,
        ]
        .iter()
        .map(|f| f.as_ref().map_or(1, Vec::len))
        .product::<usize>();
        if n > MAX_ENTRIES {
            return Err(format!(
                "cron expands to {n} launchd entries, at most {MAX_ENTRIES}; use shorter lists"
            ));
        }
        Ok(cron)
    }

    /// Field, message pairs for the config check.
    pub fn problems(&self) -> Vec<(&'static str, String)> {
        let mut out = Vec::new();
        if !valid_name(&self.name) {
            out.push(("name", "want [a-z0-9][a-z0-9_-]{0,63}".into()));
        }
        if DriverName::new(&self.driver).is_err() {
            out.push((
                "driver",
                "want a driver name, [a-z0-9][a-z0-9_-]{0,63}".into(),
            ));
        }
        if self.prompt.trim().is_empty() {
            out.push(("prompt", "must not be empty".into()));
        } else if self.prompt.chars().any(char::is_control) {
            out.push(("prompt", "no line breaks or control characters (a crontab line and a unit file hold one line)".into()));
        }
        if let Err(why) = self.cron_fields() {
            out.push(("cron", why));
        }
        let path = self.project.to_string_lossy();
        if !self.project.is_absolute() || path.chars().any(char::is_control) {
            out.push((
                "project",
                "want an absolute path without control characters".into(),
            ));
        }
        if self
            .max_cost_usd
            .is_some_and(|c| !c.is_finite() || c <= 0.0)
        {
            out.push(("max_cost_usd", "want a number above 0".into()));
        }
        out
    }
}

/// The command a timetable runs, the binary first.
pub fn argv(s: &Timetable, bin: &str) -> Vec<String> {
    [
        bin,
        "shift",
        "--agent",
        &s.driver,
        "--permission-mode",
        "dont-ask",
        "--cwd",
        &s.project.to_string_lossy(),
        "--",
        &s.prompt,
    ]
    .map(str::to_owned)
    .into()
}

pub fn env(s: &Timetable) -> BTreeMap<&'static str, String> {
    s.max_cost_usd
        .map(|c| ("BUSFACTORY_MAX_COST_USD", c.to_string()))
        .into_iter()
        .collect()
}

pub fn crontab(s: &Timetable, argv: &[String]) -> String {
    /// One word for a POSIX shell: bare when it is plain, else in single quotes.
    fn shell_word(w: &str) -> String {
        if !w.is_empty()
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_@%+=:,./-".contains(c))
        {
            return w.to_owned();
        }
        format!("'{}'", w.replace('\'', "'\\''"))
    }

    let when = s.cron.split_whitespace().collect::<Vec<_>>().join(" ");
    let env: String = env(s)
        .iter()
        .map(|(k, v)| format!("{k}={} ", shell_word(v)))
        .collect();
    let words: Vec<String> = argv.iter().map(|w| shell_word(w)).collect();
    // A `%` in a crontab line is a newline unless it is escaped.
    format!("{when} {env}{}\n", words.join(" ")).replace('%', "\\%")
}

pub fn launchd(s: &Timetable, argv: &[String], cron: &Cron) -> String {
    fn xml(t: &str) -> String {
        t.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    }

    let mut out = String::new();
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n");
    out.push_str("<plist version=\"1.0\">\n<dict>\n");
    let _ = writeln!(
        out,
        "  <key>Label</key>\n  <string>busfactory.{}</string>\n  <key>ProgramArguments</key>\n  <array>",
        xml(&s.name)
    );
    for a in argv {
        let _ = writeln!(out, "    <string>{}</string>", xml(a));
    }
    out.push_str("  </array>\n");
    let env = env(s);
    if !env.is_empty() {
        out.push_str("  <key>EnvironmentVariables</key>\n  <dict>\n");
        for (k, v) in env {
            let _ = writeln!(out, "    <key>{k}</key>\n    <string>{}</string>", xml(&v));
        }
        out.push_str("  </dict>\n");
    }
    out.push_str("  <key>StartCalendarInterval</key>\n  <array>\n");
    let each = |f: &Option<Vec<u32>>| {
        f.as_ref()
            .map_or_else(|| vec![None], |v| v.iter().map(|n| Some(*n)).collect())
    };
    for month in each(&cron.month) {
        for day in each(&cron.day) {
            for weekday in each(&cron.weekday) {
                for hour in each(&cron.hour) {
                    for minute in each(&cron.minute) {
                        out.push_str("    <dict>\n");
                        for (key, n) in [
                            ("Month", month),
                            ("Day", day),
                            ("Weekday", weekday),
                            ("Hour", hour),
                            ("Minute", minute),
                        ] {
                            if let Some(n) = n {
                                let _ = writeln!(
                                    out,
                                    "      <key>{key}</key>\n      <integer>{n}</integer>"
                                );
                            }
                        }
                        out.push_str("    </dict>\n");
                    }
                }
            }
        }
    }
    out.push_str("  </array>\n</dict>\n</plist>\n");
    out
}

pub fn systemd(s: &Timetable, argv: &[String], cron: &Cron) -> (String, String) {
    /// One word of a systemd `ExecStart=`: `%` and `$` are specifiers there, so they double.
    fn unit_word(w: &str) -> String {
        if !w.is_empty()
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || "_@+=:,./-".contains(c))
        {
            return w.to_owned();
        }
        let escaped = w
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('$', "$$");
        format!("\"{escaped}\"")
    }

    let mut service = format!(
        "[Unit]\nDescription=busfactory scheduled shift {}\n\n[Service]\nType=oneshot\n",
        s.name
    );
    for (k, v) in env(s) {
        let _ = writeln!(service, "Environment={}", unit_word(&format!("{k}={v}")));
    }
    let words: Vec<String> = argv.iter().map(|w| unit_word(w)).collect();
    let _ = writeln!(service, "ExecStart={}", words.join(" "));

    let list = |f: &Option<Vec<u32>>| {
        f.as_ref().map_or_else(
            || "*".to_owned(),
            |v| {
                v.iter()
                    .map(|n| format!("{n:02}"))
                    .collect::<Vec<_>>()
                    .join(",")
            },
        )
    };
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let weekdays = cron.weekday.as_ref().map(|v| {
        v.iter()
            .map(|d| DAYS[*d as usize])
            .collect::<Vec<_>>()
            .join(",")
    });
    let on = format!(
        "{}*-{}-{} {}:{}:00",
        weekdays.map_or_else(String::new, |w| format!("{w} ")),
        list(&cron.month),
        list(&cron.day),
        list(&cron.hour),
        list(&cron.minute)
    );
    let timer = format!(
        "[Unit]\nDescription=busfactory timetable {}\n\n[Timer]\nOnCalendar={on}\n\n[Install]\nWantedBy=timers.target\n",
        s.name
    );
    (service, timer)
}
