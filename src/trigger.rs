//! Memories pushed to an agent instead of waiting for it to `recall` them.
//!
//! A memory's `triggers:` frontmatter is one regex (case-insensitive), matched against what the
//! agent is about to do (a tool's name and input) and against the user's prompts. On a match the
//! agent gets the memory itself; a prompt that shares rare words with a memory's name, description
//! or tags gets a one-line pointer to it. Each memory reaches a session once
//! (`<vault>/.hippo/pushed/<session>`), and only once the user approved it.

use crate::memory::Memory;
use anyhow::{Result, bail};
use regex::Regex;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::PathBuf;

pub const KEY: &str = "triggers";

/// Memories pushed in full per call, and how much of each.
const MAX_PUSHED: usize = 2;
const MAX_BODY: usize = 3000;
const MAX_POINTERS: usize = 2;

/// Tool input that is content being written, not what the agent is reaching for.
const CONTENT_KEYS: &[&str] = &[
    "content",
    "new_string",
    "old_string",
    "new_source",
    "prompt",
];

pub fn compile(pattern: &str) -> Result<Regex> {
    let re = regex::RegexBuilder::new(pattern)
        .case_insensitive(true)
        .size_limit(1 << 20)
        .build()?;
    if pattern.trim().len() < 3 || re.is_match("") {
        bail!("trigger `{pattern}` would match everything");
    }
    Ok(re)
}

/// One regex from the alternatives an agent gave.
pub fn join(patterns: &[String]) -> Result<String> {
    let patterns: Vec<&str> = patterns
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .collect();
    for p in &patterns {
        compile(p)?;
    }
    Ok(patterns.join("|"))
}

/// What a tool call reaches for: the tool's name and the strings of its input.
pub fn haystack(hook: &Value) -> String {
    fn strings(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) => out.push(s.clone()),
            Value::Array(a) => a.iter().for_each(|v| strings(v, out)),
            Value::Object(o) => o
                .iter()
                .filter(|(k, _)| !CONTENT_KEYS.contains(&k.as_str()))
                .for_each(|(_, v)| strings(v, out)),
            _ => {}
        }
    }
    let mut out = vec![hook["tool_name"].as_str().unwrap_or_default().to_string()];
    strings(&hook["tool_input"], &mut out);
    out.join("\n")
}

/// Approved memories visible in `scope`: what may be pushed.
pub fn eligible(memories: &[Memory]) -> Vec<&Memory> {
    memories
        .iter()
        .filter(|m| !m.needs_review() && m.readable())
        .collect()
}

/// Memories whose trigger matches `text`, with what matched.
pub fn fired<'a>(memories: &[&'a Memory], text: &str) -> Vec<(&'a Memory, String)> {
    memories
        .iter()
        .filter_map(|m| {
            let re = compile(m.extra.get(KEY)?).ok()?;
            Some((*m, re.find(text)?.as_str().to_string()))
        })
        .collect()
}

const COMMON: &[&str] = &[
    "about", "after", "again", "also", "avoid", "before", "being", "could", "does", "doing",
    "done", "each", "from", "have", "here", "into", "just", "keep", "like", "make", "more", "most",
    "much", "must", "need", "never", "only", "other", "over", "please", "should", "some", "such",
    "than", "that", "their", "them", "then", "there", "these", "they", "thing", "this", "those",
    "want", "what", "when", "where", "which", "while", "will", "with", "without", "would", "your",
];

fn words(s: &str) -> BTreeSet<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .map(|w| w.to_lowercase())
        .map(|w| {
            w.strip_suffix('s')
                .filter(|w| w.len() >= 4)
                .map(String::from)
                .unwrap_or(w)
        })
        .filter(|w| w.chars().count() >= 4 && !COMMON.contains(&w.as_str()))
        .collect()
}

/// Memories sharing at least two rare words (name, description, tags) with `prompt`, best first.
pub fn related<'a>(memories: &[&'a Memory], prompt: &str) -> Vec<&'a Memory> {
    let asked = words(prompt);
    if asked.len() < 2 {
        return vec![];
    }
    let terms: Vec<BTreeSet<String>> = memories
        .iter()
        .map(|m| {
            words(&format!(
                "{} {} {}",
                m.name,
                m.description,
                m.tags.join(" ")
            ))
        })
        .collect();
    let mut df: BTreeMap<&str, usize> = BTreeMap::new();
    for t in terms.iter().flatten() {
        *df.entry(t).or_default() += 1;
    }
    let (n, rare) = (memories.len() as f32, (memories.len() / 5).max(2));
    let mut scored: Vec<(f32, &Memory)> = memories
        .iter()
        .zip(&terms)
        .filter_map(|(m, t)| {
            let shared: Vec<&String> = t
                .intersection(&asked)
                .filter(|w| df[w.as_str()] <= rare)
                .collect();
            (shared.len() >= 2).then(|| {
                (
                    shared
                        .iter()
                        .map(|w| (n / df[w.as_str()] as f32).ln().max(0.1))
                        .sum(),
                    *m,
                )
            })
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.name.cmp(&b.1.name)));
    scored.into_iter().map(|(_, m)| m).collect()
}

/// What a session already got, so nothing reaches it twice.
pub struct Seen {
    path: PathBuf,
    names: BTreeSet<String>,
}

impl Seen {
    pub fn load(vault: &crate::vault::Vault, session: &str) -> Self {
        let session: String = session
            .chars()
            .filter(|c| c.is_alphanumeric() || *c == '-')
            .take(8)
            .collect();
        let path = vault.meta_dir().join("pushed").join(if session.is_empty() {
            "-".into()
        } else {
            session
        });
        let names = std::fs::read_to_string(&path)
            .unwrap_or_default()
            .lines()
            .map(String::from)
            .collect();
        Self { path, names }
    }

    /// The session has the memory itself.
    pub fn has(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    /// The session has it, or was pointed at it: a pointer is given once, and never stops the memory itself.
    fn knows(&self, name: &str) -> bool {
        self.has(name) || self.names.contains(&format!("?{name}"))
    }

    pub fn add(&mut self, push: &Push) {
        let pushed = push.memories.iter().map(|(m, _)| m.name.clone());
        self.write(
            pushed
                .chain(push.pointers.iter().map(|m| format!("?{}", m.name)))
                .collect(),
        );
    }

    /// The session's index described these: pointing at them would say it twice.
    pub fn indexed(&mut self, names: &[&str]) {
        self.write(names.iter().map(|n| format!("?{n}")).collect());
    }

    pub fn recalled(&mut self, name: &str) {
        self.write(vec![name.to_string()]);
    }

    fn write(&mut self, names: Vec<String>) {
        let new: Vec<String> = names
            .into_iter()
            .filter(|n| self.names.insert(n.clone()))
            .collect();
        if new.is_empty() {
            return;
        }
        let _ = std::fs::create_dir_all(self.path.parent().unwrap());
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
        {
            let _ = f.write_all(format!("{}\n", new.join("\n")).as_bytes());
        }
    }

    /// Keep text for the session's next hook that can give it to the model (this one can't).
    pub fn hold(&self, text: &str) {
        let _ = std::fs::create_dir_all(self.path.parent().unwrap());
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.held())
        {
            let _ = f.write_all(format!("{text}\n\n").as_bytes());
        }
    }

    pub fn take_held(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.held()).ok()?;
        let _ = std::fs::remove_file(self.held());
        Some(text.trim_end().to_string()).filter(|t| !t.is_empty())
    }

    fn held(&self) -> PathBuf {
        self.path.with_extension("held")
    }

    /// The session's context was compacted or cleared: what it got is gone.
    pub fn forget(self) {
        let _ = std::fs::remove_file(self.held());
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Drop the lists of sessions that ended long ago.
pub fn sweep(vault: &crate::vault::Vault) {
    let week = std::time::Duration::from_secs(7 * 24 * 3600);
    for entry in std::fs::read_dir(vault.meta_dir().join("pushed"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t.elapsed().is_ok_and(|age| age > week))
        {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

pub struct Push<'a> {
    /// Pushed in full, with what matched.
    pub memories: Vec<(&'a Memory, String)>,
    /// Pointed at by name.
    pub pointers: Vec<&'a Memory>,
}

/// What `hook` (a tool call, or a prompt when it has one) brings up that the session hasn't seen.
pub fn push<'a>(memories: &[&'a Memory], hook: &Value, seen: &Seen) -> Push<'a> {
    let prompt = hook["prompt"].as_str();
    let text = prompt.map(String::from).unwrap_or_else(|| haystack(hook));
    let mut pushed = fired(memories, &text);
    pushed.retain(|(m, _)| !seen.has(&m.name));
    pushed.truncate(MAX_PUSHED);
    let mut pointers = prompt.map(|p| related(memories, p)).unwrap_or_default();
    pointers.retain(|m| !seen.knows(&m.name) && pushed.iter().all(|(p, _)| p.name != m.name));
    pointers.truncate(MAX_POINTERS);
    Push {
        memories: pushed,
        pointers,
    }
}

impl Push<'_> {
    pub fn is_empty(&self) -> bool {
        self.memories.is_empty() && self.pointers.is_empty()
    }

    pub fn render(&self) -> String {
        let mut out: Vec<String> = self
            .memories
            .iter()
            .map(|(m, matched)| {
                let body = m.body.trim_end();
                let body = match body.char_indices().nth(MAX_BODY) {
                    Some((cut, _)) => format!("{}\n… `recall` `{}` for the rest", &body[..cut], m.name),
                    None => body.to_string(),
                };
                format!(
                    "🦛 hippo: your memory `{}` applies here (matched `{matched}`). It is guidance from past sessions and can be \
                     outdated; what the user says now wins.\n\n{body}",
                    m.name
                )
            })
            .collect();
        if !self.pointers.is_empty() {
            let list: Vec<String> = self
                .pointers
                .iter()
                .map(|m| format!("- {} [{}] {}", m.name, m.kind, m.description))
                .collect();
            out.push(format!(
                "🦛 hippo: possibly relevant to this request, `recall` them if so:\n{}",
                list.join("\n")
            ));
        }
        out.join("\n\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn mem(name: &str, description: &str, triggers: Option<&str>) -> Memory {
        let mut m = Memory {
            name: name.into(),
            description: description.into(),
            kind: "feedback".into(),
            body: format!("About {name}."),
            ..Default::default()
        };
        if let Some(t) = triggers {
            m.extra.insert(KEY.into(), t.into());
        }
        m
    }

    #[test]
    fn a_tool_call_fires_the_memory_it_reaches_for() {
        let ms = [
            mem(
                "laptop-access",
                "how to reach the GPU laptop",
                Some(r"pop-os|192\.168\.1\.157"),
            ),
            mem("secrets", "credentials", Some(r"huggingface/token")),
        ];
        let all: Vec<&Memory> = ms.iter().collect();
        let hook = json!({"tool_name": "Bash", "tool_input": {"command": "ssh POP-OS nvidia-smi"}});
        let hits = fired(&all, &haystack(&hook));
        assert_eq!(
            hits.iter()
                .map(|(m, s)| (m.name.as_str(), s.as_str()))
                .collect::<Vec<_>>(),
            [("laptop-access", "POP-OS")]
        );
        let written = json!({"tool_name": "Write", "tool_input": {"file_path": "notes.md", "content": "ssh pop-os"}});
        assert!(
            fired(&all, &haystack(&written)).is_empty(),
            "file content is not what the agent reaches for"
        );
    }

    #[test]
    fn triggers_that_match_everything_are_refused() {
        assert!(
            compile(".*").is_err()
                && compile("a|").is_err()
                && compile("ab").is_err()
                && compile("(").is_err()
        );
        assert_eq!(
            join(&["gh stack".into(), " force-with-lease ".into()]).unwrap(),
            "gh stack|force-with-lease"
        );
        assert!(join(&["ok-pattern".into(), "x*".into()]).is_err());
    }

    #[test]
    fn a_prompt_points_at_memories_sharing_rare_words() {
        let mut ms: Vec<Memory> = (0..20)
            .map(|i| {
                mem(
                    &format!("rule-{i}"),
                    "how the user wants code written",
                    None,
                )
            })
            .collect();
        ms.push(mem(
            "pr-reachability",
            "when reviewing PRs, check the fix is reachable from real callers",
            None,
        ));
        ms.push(mem("release-notes", "template for release notes", None));
        let all: Vec<&Memory> = ms.iter().collect();
        let names = |p: &str| {
            related(&all, p)
                .iter()
                .map(|m| m.name.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names("can you start reviewing whether this is reachable?"),
            ["pr-reachability"]
        );
        assert!(
            names("write the code the way the user wants").is_empty(),
            "words most memories share say nothing"
        );
        assert!(names("yes").is_empty());
    }

    #[test]
    fn drafts_and_private_memories_are_never_pushed() {
        let mut draft = mem("draft", "d", Some("zebra"));
        draft.extra.insert("status".into(), "draft".into());
        let mut other = mem("other", "o", Some("zebra"));
        other
            .extra
            .insert("visibility".into(), "project:elsewhere".into());
        let mut private = mem("private", "p", Some("zebra"));
        private.extra.insert("visibility".into(), "private".into());
        let ms = [draft, other, private, mem("ok", "k", Some("zebra"))];
        let names: Vec<&str> = eligible(&ms).iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, ["other", "ok"]);
    }
}
