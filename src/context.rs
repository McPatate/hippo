//! The memory index an agent gets when a session starts, and again after its context is
//! compacted: what it can `recall` here, without having to think of searching first.

use crate::memory::{Memory, Visibility};
use crate::project::Scope;

/// Characters, header included: Claude Code moves hook output over 10,000 characters to a file
/// and shows the agent only a 2,000-character preview. Only the index is capped; memories
/// themselves can be any size.
pub const BUDGET: usize = 9500;

/// Handoffs not picked up for this long are marked stale.
const STALE_DAYS: i64 = 7;

/// Handoffs first (work to pick up), then how the user wants agents to work, then this project's
/// memories, then the rest; newest first within each group. Once `budget` is reached the rest is
/// listed by name only, so the rules are the last thing a big project pushes out. Other projects'
/// memories are only counted: an agent may read them, but they aren't this session's business.
pub fn index(memories: &[Memory], scope: &Scope, budget: usize) -> String {
    let (mut seen, others): (Vec<&Memory>, Vec<&Memory>) = memories
        .iter()
        .filter(|m| m.status() != Some("forget") && m.readable())
        .partition(|m| m.local_to(scope));
    let elsewhere = match others.len() {
        0 => String::new(),
        n => format!("- … {n} more in other projects: `search_memories` finds them\n"),
    };
    let budget = budget - elsewhere.len();
    let rank = |m: &Memory| match (m.visibility(), m.kind.as_str()) {
        (_, "handoff") => 0,
        (_, "feedback" | "user") => 1,
        (Visibility::Project(_), _) => 2,
        _ => 3,
    };
    seen.sort_by(|a, b| {
        rank(a)
            .cmp(&rank(b))
            .then(b.updated().cmp(&a.updated()))
            .then(a.name.cmp(&b.name))
    });
    if seen.is_empty() {
        return String::new();
    }
    let mut out = format!(
        "🦛 hippo: {} memories for this session{} (name [type] description). `recall` the ones relevant \
         to the task, `search_memories` for anything else. They are general guidance from past \
         sessions and can be outdated; what the user says now wins.\n",
        seen.len(),
        match scope.keys.as_slice() {
            [] => String::new(),
            [k] => format!(" in project `{k}`"),
            ks => format!(
                " in projects {}",
                ks.iter()
                    .map(|k| format!("`{k}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    );
    // What naming every memory from `i` on would take.
    let mut tail = vec![0; seen.len() + 1];
    for (i, m) in seen.iter().enumerate().rev() {
        tail[i] = tail[i + 1] + m.name.len() + 2;
    }
    for (i, m) in seen.iter().enumerate() {
        let line = format!(
            "- {} [{}]{} {}\n",
            m.name,
            label(m),
            if m.needs_review() {
                " (unconfirmed)"
            } else {
                ""
            },
            m.description
        );
        let rest = if i + 1 < seen.len() {
            MORE.len() + 12 + tail[i + 1].min(budget / 3)
        } else {
            0
        };
        if out.len() + line.len() + rest > budget {
            out += &format!("- … {} {MORE}", seen.len() - i);
            let mut names = seen[i..].iter().map(|m| m.name.as_str()).peekable();
            while let Some(name) = names.next_if(|n| out.len() + n.len() + 2 <= budget) {
                out += &format!(" {name}{}", if names.peek().is_some() { "," } else { "" });
            }
            out += if names.peek().is_some() {
                " …\n"
            } else {
                "\n"
            };
            break;
        }
        out += &line;
    }
    out + &elsewhere
}

const MORE: &str = "more, by name (`recall` them, or `search_memories`):";

/// The type, and for a handoff its age: `handoff, 3h ago` (`, stale` once it sat for a week).
fn label(m: &Memory) -> String {
    let Some(t) = m.updated().filter(|_| m.kind == "handoff") else {
        return m.kind.clone();
    };
    let age = crate::util::now() - t;
    let ago = match (age.num_days(), age.num_hours(), age.num_minutes()) {
        (d, _, _) if d > 0 => format!("{d}d ago"),
        (_, h, _) if h > 0 => format!("{h}h ago"),
        (_, _, min) if min > 0 => format!("{min}min ago"),
        _ => "just now".into(),
    };
    format!(
        "handoff, {ago}{}",
        if age.num_days() >= STALE_DAYS {
            ", stale"
        } else {
            ""
        }
    )
}

/// Has the index for this project changed since the last session start? Remembers it locally
/// (`.hippo/context.json`), written only on a change.
pub fn changed(vault: &crate::vault::Vault, scope: &Scope, names: &[&str]) -> bool {
    use sha2::Digest;
    let path = vault.meta_dir().join("context.json");
    let mut seen: std::collections::BTreeMap<String, String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    let key = scope
        .keys
        .first()
        .cloned()
        .unwrap_or_else(|| scope.dir.display().to_string());
    let hash = hex::encode(&sha2::Sha256::digest(names.join("\n").as_bytes())[..8]);
    if seen.get(&key) == Some(&hash) {
        return false;
    }
    seen.insert(key, hash);
    let _ = std::fs::write(&path, serde_json::to_string(&seen).unwrap_or_default());
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem(name: &str, kind: &str, vis: Option<&str>) -> Memory {
        let mut m = Memory {
            name: name.into(),
            kind: kind.into(),
            description: format!("about {name}"),
            ..Default::default()
        };
        if let Some(v) = vis {
            m.extra.insert("visibility".into(), v.into());
        }
        m
    }

    #[test]
    fn project_first_then_feedback_and_out_of_scope_hidden() {
        let scope = Scope {
            dir: "/w/st".into(),
            keys: vec!["st".into()],
        };
        let mut gone = mem("gone", "note", None);
        gone.extra.insert("status".into(), "forget".into());
        let ms = [
            mem("misc", "reference", None),
            mem("style", "feedback", None),
            mem("st-plan", "project", Some("project:st")),
            mem("other-plan", "project", Some("project:other")),
            mem("secret", "note", Some("private")),
            gone,
        ];
        let idx = index(&ms, &scope, BUDGET);
        assert!(idx.ends_with("- … 1 more in other projects: `search_memories` finds them\n"));
        let names: Vec<&str> = idx
            .lines()
            .skip(1)
            .filter(|l| !l.starts_with("- …"))
            .map(|l| l[2..].split(' ').next().unwrap())
            .collect();
        assert_eq!(names, ["style", "st-plan", "misc"]);
        assert!(idx.starts_with("🦛 hippo: 3 memories"));
    }

    #[test]
    fn handoffs_first_with_their_age() {
        let scope = Scope {
            dir: "/w/st".into(),
            keys: vec!["st".into()],
        };
        let ago = |days: i64| {
            (crate::util::now() - chrono::TimeDelta::days(days))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string()
        };
        let mut fresh = mem("st-handoff-release", "handoff", Some("project:st"));
        fresh.extra.insert(
            "updated".into(),
            (crate::util::now() - chrono::TimeDelta::hours(3))
                .format("%Y-%m-%dT%H:%M:%SZ")
                .to_string(),
        );
        let mut old = mem("st-handoff-ci", "handoff", Some("project:st"));
        old.extra.insert("updated".into(), ago(9));
        let mut plan = mem("st-plan", "project", Some("project:st"));
        plan.extra.insert("updated".into(), ago(0));
        let idx = index(
            &[plan, mem("style", "feedback", None), old, fresh],
            &scope,
            BUDGET,
        );
        let lines: Vec<&str> = idx.lines().skip(1).collect();
        assert_eq!(
            lines[0],
            "- st-handoff-release [handoff, 3h ago] about st-handoff-release"
        );
        assert_eq!(
            lines[1],
            "- st-handoff-ci [handoff, 9d ago, stale] about st-handoff-ci"
        );
        assert!(
            lines[2].starts_with("- style [feedback] ")
                && lines[3].starts_with("- st-plan [project] "),
            "{idx}"
        );
    }

    #[test]
    fn stays_within_budget() {
        let ms: Vec<Memory> = (0..100)
            .map(|i| mem(&format!("m{i}"), "note", None))
            .collect();
        let idx = index(&ms, &Scope::default(), 2000);
        assert!(
            idx.len() <= 2010 && idx.contains("more, by name") && idx.trim_end().ends_with("m99"),
            "{idx}"
        );
        // Too many to even name: as many names as fit.
        let idx = index(&ms, &Scope::default(), 400);
        assert!(idx.len() <= 410 && idx.trim_end().ends_with('…'), "{idx}");
        assert!(index(&[], &Scope::default(), BUDGET).is_empty());
    }
}
