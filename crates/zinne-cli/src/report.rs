//! JUnit XML and JSON reports.

use std::fmt::Write as _;

use serde_json::{Value, json};

use crate::record::{RunRecord, StepRecord};

pub fn json(run: &RunRecord) -> Value {
    json!({
        "collection": run.collection,
        "folder": run.folder,
        "env": run.env,
        "iterations": run.iterations,
        "result": run.result(),
        "duration_ms": run.duration.as_millis() as u64,
        "totals": {
            "steps": run.steps.len(),
            "passed": run.steps.len() - run.failed_steps(),
            "failed": run.failed_steps(),
            "skipped_files": run.skipped.len(),
        },
        "steps": run.steps.iter().map(StepRecord::to_json).collect::<Vec<_>>(),
        "skipped": run.skipped.iter().map(|s| json!({
            "path": s.path,
            "error": s.error,
        })).collect::<Vec<_>>(),
    })
}

/// One `<testsuite>` per iteration with a `<testcase>` per step, then one for
/// the request files that could not be loaded.
pub fn junit(run: &RunRecord) -> String {
    let mut suites = String::new();
    for k in 1..=run.iterations {
        let steps: Vec<&StepRecord> = run.steps.iter().filter(|s| s.iteration == k).collect();
        if steps.is_empty() {
            continue;
        }
        let name = if run.iterations > 1 {
            format!("{} #{k}", run.title())
        } else {
            run.title()
        };
        let failures = steps.iter().filter(|s| !s.passed).count();
        let time: f64 = steps.iter().map(|s| s.duration.as_secs_f64()).sum();
        let _ = writeln!(
            suites,
            "  <testsuite name=\"{}\" tests=\"{}\" failures=\"{failures}\" errors=\"0\" time=\"{time:.3}\">",
            esc(&name),
            steps.len(),
        );
        for s in steps {
            let classname = match s.folder() {
                "" => run.collection.as_str(),
                folder => folder,
            };
            let _ = write!(
                suites,
                "    <testcase classname=\"{}\" name=\"{}\" time=\"{:.3}\"",
                esc(classname),
                esc(&s.name),
                s.duration.as_secs_f64(),
            );
            let problems = s.problems();
            if s.passed {
                suites.push_str("/>\n");
            } else {
                let first = problems.first().map_or("failed", String::as_str);
                let _ = writeln!(
                    suites,
                    ">\n      <failure message=\"{}\">{}</failure>\n    </testcase>",
                    esc(first),
                    esc(&problems.join("\n")),
                );
            }
        }
        suites.push_str("  </testsuite>\n");
    }
    if !run.skipped.is_empty() {
        let _ = writeln!(
            suites,
            "  <testsuite name=\"{} (files not loaded)\" tests=\"{n}\" failures=\"0\" errors=\"{n}\" time=\"0\">",
            esc(&run.title()),
            n = run.skipped.len(),
        );
        for s in &run.skipped {
            let _ = writeln!(
                suites,
                "    <testcase classname=\"{}\" name=\"{}\" time=\"0\">\n      <error message=\"{}\"/>\n    </testcase>",
                esc(&run.collection),
                esc(&s.path),
                esc(&s.error),
            );
        }
        suites.push_str("  </testsuite>\n");
    }
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites name=\"{}\" tests=\"{}\" failures=\"{}\" errors=\"{}\" time=\"{:.3}\">\n{suites}</testsuites>\n",
        esc(&run.title()),
        run.steps.len() + run.skipped.len(),
        run.failed_steps(),
        run.skipped.len(),
        run.duration.as_secs_f64(),
    )
}

/// Escapes text for an XML attribute or element, dropping the control
/// characters XML 1.0 cannot hold.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\t' | '\r' => out.push(c),
            c if (c as u32) < 0x20 || c == '\u{FFFE}' || c == '\u{FFFF}' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::esc;

    #[test]
    fn escapes_markup_and_drops_control_characters() {
        assert_eq!(
            esc("a<b>&\"c\"'d'\u{1}\u{FFFF}"),
            "a&lt;b&gt;&amp;&quot;c&quot;&apos;d&apos;"
        );
        assert_eq!(esc("x\ny"), "x&#10;y");
    }
}
