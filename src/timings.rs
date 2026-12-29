//! One line of JSON per run in the main checkout, so anyone can see what made builds slow.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    checkout::{Checkout, path},
    util::{Result, git},
};

/// What Cargo's `--timings` report says about one run.
#[derive(Default)]
pub struct Report {
    units: Vec<Unit>,
    /// Percent, over the run.
    cpu: Vec<f64>,
}

#[derive(Deserialize)]
struct Unit {
    name: String,
    /// What it compiled of the crate, such as ` build-script (run)`. Empty for its library.
    #[serde(default)]
    target: String,
    /// Seconds. None when it was compiled already.
    duration: f64,
    #[serde(default)]
    sections: Option<Vec<(String, Span)>>,
}

#[derive(Deserialize)]
struct Span {
    start: f64,
    end: f64,
}

/// Reads the report Cargo left, then removes it: every run leaves another. Nothing when there is
/// none or its format changed, as a missing number never fails a build.
pub fn take_report(target: &Path) -> Report {
    let folder = target.join("cargo-timings");
    let report = fs::read_to_string(folder.join("cargo-timing.html"));
    let _ = fs::remove_dir_all(folder);
    report.map(|html| parse(&html)).unwrap_or_default()
}

fn parse(html: &str) -> Report {
    let constant = |name: &str| {
        let (_, rest) = html.split_once(&format!("const {name} = "))?;
        Some(rest.split_once("];\n")?.0.to_owned() + "]")
    };
    let units: Option<Vec<Unit>> =
        constant("UNIT_DATA").and_then(|units| serde_json::from_str(&units).ok());
    let cpu: Option<Vec<(f64, f64)>> =
        constant("CPU_USAGE").and_then(|cpu| serde_json::from_str(&cpu).ok());
    Report {
        units: units.unwrap_or_default().into_iter().filter(|unit| unit.duration > 0.0).collect(),
        cpu: cpu.unwrap_or_default().into_iter().map(|(_, percent)| percent).collect(),
    }
}

#[derive(Default, Serialize)]
struct Spent {
    seconds: f64,
    phases: BTreeMap<String, f64>,
}

impl Report {
    /// Seconds for each of the checkout's own crates, and one total for the others.
    fn summary(&self, own: impl Fn(&str) -> bool) -> Value {
        let mut units: BTreeMap<String, Spent> = BTreeMap::new();
        let (mut others, mut other_seconds) = (0, 0.0);
        for unit in &self.units {
            if !own(&unit.name) {
                others += 1;
                other_seconds += unit.duration;
                continue;
            }
            // Cargo repeats the crate's name in front of a program's (` copal "bin"`).
            let target = unit.target.trim();
            let target = target.strip_prefix(&format!("{} ", unit.name)).unwrap_or(target);
            let spent =
                units.entry(format!("{} {target}", unit.name).trim_end().to_owned()).or_default();
            spent.seconds = round(spent.seconds + unit.duration);
            for (phase, span) in unit.sections.iter().flatten() {
                let total = spent.phases.entry(phase.clone()).or_default();
                *total = round(*total + span.end - span.start);
            }
        }
        let mut summary = json!({
            "units": units,
            "thirdParty": { "units": others, "seconds": round(other_seconds) },
        });
        if !self.cpu.is_empty() {
            let mean = self.cpu.iter().sum::<f64>() / self.cpu.len() as f64;
            summary["cpuPercent"] = json!(mean.round());
        }
        summary
    }
}

fn round(seconds: f64) -> f64 {
    (seconds * 100.0).round() / 100.0
}

/// Adds a run to the log, when the settings name one. `details` is what this command alone knows.
pub fn record(checkout: &Checkout, kind: &str, ok: bool, report: Option<&Report>, details: Value) {
    let Some(file) = &checkout.config.timings else {
        return;
    };
    let write = || -> Result<()> {
        let mut line = json!({
            "at": timestamp(SystemTime::now()),
            "kind": kind,
            "worktree": checkout.root,
            "branch": git(&checkout.root, &["branch", "--show-current"])?,
            "result": if ok { "ok" } else { "failed" },
        });
        let summary = report.map(|report| {
            let crates = crate::crates::crates(&checkout.root).unwrap_or_default();
            report.summary(|name| crates.values().any(|krate| krate.member && krate.name == name))
        });
        for more in [Some(details.clone()), summary].into_iter().flatten() {
            if let (Value::Object(line), Value::Object(more)) = (&mut line, more) {
                line.extend(more);
            }
        }
        let file = path(&checkout.main, file);
        fs::create_dir_all(file.parent().unwrap_or(&checkout.main))?;
        let mut file = OpenOptions::new().create(true).append(true).open(file)?;
        // One write, as other checkouts add lines too.
        file.write_all(format!("{line}\n").as_bytes())?;
        Ok(())
    };
    // The run is done, whether or not it could be written down.
    let _ = write();
}

/// Such as `2026-12-29T21:05:26.681Z`.
fn timestamp(at: SystemTime) -> String {
    let since = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (days, seconds) = (since.as_secs() / 86_400, since.as_secs() % 86_400);
    // Howard Hinnant's `civil_from_days`, for days after 1970: years that start in March.
    let days = days + 719_468;
    let (era, day) = (days / 146_097, days % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let day = day - (153 * month + 2) / 5 + 1;
    let (month, next) = if month < 10 { (month + 3, 0) } else { (month - 9, 1) };
    format!(
        "{}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z",
        era * 400 + year + next,
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        since.subsec_millis(),
    )
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    #[test]
    fn times_are_written_as_dates() {
        for (seconds, expected) in [
            (0, "1970-01-01T00:00:00.000Z"),
            (951_782_400, "2000-02-29T00:00:00.000Z"),
            (1_798_578_326, "2026-12-29T21:05:26.000Z"),
        ] {
            assert_eq!(timestamp(UNIX_EPOCH + Duration::from_secs(seconds)), expected);
        }
    }

    #[test]
    fn a_report_gives_each_own_crate_and_one_total_for_the_rest() {
        let report = parse(
            "x\nconst UNIT_DATA = [\n\
             {\"name\":\"app\",\"target\":\" app \\\"bin\\\"\",\"duration\":2.5,\"sections\":[[\"frontend\",{\"start\":0,\"end\":1.25}]]},\n\
             {\"name\":\"app\",\"target\":\"\",\"duration\":0,\"sections\":null},\n\
             {\"name\":\"serde\",\"target\":\"\",\"duration\":1.111,\"sections\":null}];\n\
             const CPU_USAGE = [[0.1,50],[0.2,100]];\n",
        );
        assert_eq!(
            report.summary(|name| name == "app"),
            json!({
                "units": { "app \"bin\"": { "seconds": 2.5, "phases": { "frontend": 1.25 } } },
                "thirdParty": { "units": 1, "seconds": 1.11 },
                "cpuPercent": 75.0,
            })
        );
        assert!(parse("another format").units.is_empty());
    }
}
