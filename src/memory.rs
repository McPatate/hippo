//! Memory file format: Markdown with a small YAML-ish frontmatter.
//!
//! ```text
//! ---
//! name: likes-rust
//! description: Prefers Rust for side projects
//! type: user
//! tags: rust, languages
//! updated: 2026-11-07T01:00:00Z
//! ---
//! Free-form markdown body.
//! ```
//!
//! Parsing is deliberately lenient: unknown keys are preserved, files without frontmatter are
//! valid memories (the whole file is the body). Only `key: value` lines are understood.

use std::collections::BTreeMap;

pub const KINDS: &[&str] = &[
    "user",
    "feedback",
    "project",
    "reference",
    "note",
    "handoff",
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Memory {
    pub name: String,
    pub description: String,
    pub kind: String,
    pub tags: Vec<String>,
    pub extra: BTreeMap<String, String>,
    pub body: String,
}

impl Memory {
    pub fn parse(name_hint: &str, text: &str) -> Self {
        let mut m = Memory {
            name: name_hint.to_string(),
            kind: "note".into(),
            ..Default::default()
        };
        let normalized = text.replace("\r\n", "\n");
        let Some(rest) = normalized.strip_prefix("---\n") else {
            m.body = normalized;
            return m;
        };
        let Some(end) = rest
            .find("\n---\n")
            .map(|i| (i, i + 5))
            .or_else(|| rest.strip_suffix("\n---").map(|r| (r.len(), rest.len())))
        else {
            m.body = normalized;
            return m;
        };
        let (front, body) = (&rest[..end.0], &rest[end.1..]);
        for line in front.lines() {
            let Some((k, v)) = line.split_once(':') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim().trim_matches('"').to_string());
            match k {
                "name" if !v.is_empty() => m.name = v,
                "description" => m.description = v,
                "type" | "kind" => m.kind = v,
                "tags" => {
                    m.tags = v
                        .trim_matches(|c| c == '[' || c == ']')
                        .split(',')
                        .map(|t| t.trim().trim_matches('"').to_string())
                        .filter(|t| !t.is_empty())
                        .collect()
                }
                _ => {
                    m.extra.insert(k.to_string(), v);
                }
            }
        }
        m.body = body.trim_start_matches('\n').to_string();
        m
    }

    pub fn render(&self) -> String {
        let mut out = String::from("---\n");
        out.push_str(&format!("name: {}\n", one_line(&self.name)));
        if !self.description.is_empty() {
            out.push_str(&format!("description: {}\n", one_line(&self.description)));
        }
        out.push_str(&format!("type: {}\n", one_line(&self.kind)));
        if !self.tags.is_empty() {
            out.push_str(&format!("tags: {}\n", self.tags.join(", ")));
        }
        for (k, v) in &self.extra {
            out.push_str(&format!("{k}: {}\n", one_line(v)));
        }
        out.push_str("---\n");
        out.push_str(self.body.trim_end());
        out.push('\n');
        out
    }
}

fn one_line(s: &str) -> String {
    s.replace(['\n', '\r'], " ").trim().to_string()
}

/// Who may see a memory: frontmatter `visibility: all | private | project:<key>` (default `all`).
/// `private` memories never leave hippo over MCP; `project:<key>` ones only reach agents working
/// in that project (see `project.rs`).
#[derive(Debug, Clone, PartialEq)]
pub enum Visibility {
    All,
    Private,
    Project(String),
}

impl Memory {
    pub fn visibility(&self) -> Visibility {
        match self.extra.get("visibility").map(|v| v.trim()) {
            Some("private") => Visibility::Private,
            Some(v) if v.starts_with("project:") => {
                Visibility::Project(v["project:".len()..].trim().to_string())
            }
            _ => Visibility::All,
        }
    }

    /// May agents read it? Anything but `private`, from any folder: a project says where a
    /// memory belongs, not who may read it.
    pub fn readable(&self) -> bool {
        self.visibility() != Visibility::Private
    }

    /// Belongs to an agent working in `scope`: seen everywhere, or in one of its projects.
    pub fn local_to(&self, scope: &crate::project::Scope) -> bool {
        match self.visibility() {
            Visibility::All => true,
            Visibility::Private => false,
            Visibility::Project(p) => scope.includes(&p),
        }
    }
}

/// Provenance lives in the file so it travels with it: who last changed a memory (`by`), when
/// (`updated`), and while the user hasn't reviewed an agent's change yet, the [`REVIEW`] fields.
const PROVENANCE: &[&str] = &[
    "by",
    "updated",
    "status",
    "change",
    "into",
    "renamed_from",
    "conflict",
];

/// Only on a change waiting for review: `status` (`draft`: new or edited, `forget`: to be
/// removed), `change` (the id of the change it belongs to, see `change.rs`), `into` (a removed
/// memory's content now lives there), `renamed_from`, and `conflict` (this is another device's
/// version of that memory, kept beside it when both devices edited it).
pub const REVIEW: &[&str] = &["status", "change", "into", "renamed_from", "conflict"];

impl Memory {
    pub fn status(&self) -> Option<&str> {
        self.extra.get("status").map(String::as_str)
    }

    pub fn needs_review(&self) -> bool {
        self.status().is_some()
    }

    /// Drop the review fields: the change is decided.
    pub fn settle(&mut self) {
        self.extra.retain(|k, _| !REVIEW.contains(&k.as_str()));
    }

    pub fn updated(&self) -> Option<chrono::DateTime<chrono::Utc>> {
        self.extra.get("updated").and_then(|t| t.parse().ok())
    }

    /// The memory without provenance fields (what a review diff compares).
    pub fn content(&self) -> Memory {
        let mut m = self.clone();
        m.extra.retain(|k, _| !PROVENANCE.contains(&k.as_str()));
        m
    }

    pub fn same_content(&self, other: &Memory) -> bool {
        self.content() == other.content()
    }

    /// Record who wrote this version. Agent writes are drafts until the user approves them;
    /// rewriting identical content keeps the previous provenance.
    pub fn stamp(&mut self, prev: Option<&Memory>, agent: Option<&str>) {
        if let Some(p) = prev.filter(|p| p.same_content(self)) {
            for k in PROVENANCE {
                match p.extra.get(*k) {
                    Some(v) => self.extra.insert(k.to_string(), v.clone()),
                    None => self.extra.remove(*k),
                };
            }
            return;
        }
        self.extra
            .insert("by".into(), agent.unwrap_or("user").into());
        self.extra.insert(
            "updated".into(),
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        );
        self.extra.retain(|k, _| !REVIEW.contains(&k.as_str()));
        if agent.is_some() {
            self.extra.insert("status".into(), "draft".into());
        }
    }

    /// "unconfirmed, by claude-code, 12 days ago". `fallback` is the time from history when the
    /// file has no `updated`.
    pub fn provenance(&self, fallback: Option<chrono::DateTime<chrono::Utc>>) -> String {
        let mut parts = vec![];
        match self.status() {
            Some("forget") => parts.push("removal pending your review".to_string()),
            Some(_) => parts.push("unconfirmed".to_string()),
            None => {}
        }
        if let Some(by) = self.extra.get("by") {
            parts.push(format!("by {by}"));
        }
        if let Some(t) = self.updated().or(fallback) {
            parts.push(crate::util::ago(t));
        }
        parts.join(", ")
    }
}

/// Turn a free-form name into a safe file stem: lowercase, `[a-z0-9-]`, no path tricks.
pub fn slugify(name: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for c in name.trim().chars() {
        if c.is_alphanumeric() {
            out.extend(c.to_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    let out = out.trim_end_matches('-').to_string();
    let out: String = out.chars().take(80).collect();
    if out.is_empty() {
        "untitled".into()
    } else {
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let m = Memory {
            name: "likes-rust".into(),
            description: "Prefers Rust".into(),
            kind: "user".into(),
            tags: vec!["rust".into(), "lang".into()],
            extra: BTreeMap::from([("source".into(), "claude".into())]),
            body: "Uses Rust for side projects.\n\nAnd hippos.\n".into(),
        };
        let parsed = Memory::parse("x", &m.render());
        assert_eq!(parsed, m);
    }

    #[test]
    fn no_frontmatter() {
        let m = Memory::parse("plain", "# Hello\nworld\n");
        assert_eq!(m.name, "plain");
        assert_eq!(m.body, "# Hello\nworld\n");
    }

    #[test]
    fn visibility_scopes() {
        use crate::project::Scope;
        let mut m = Memory::default();
        let here = Scope {
            dir: "/Users/x/work/safetensors".into(),
            keys: vec!["st".into()],
        };
        assert!(m.local_to(&here));
        m.extra.insert("visibility".into(), "project:st".into());
        assert!(m.local_to(&here));
        let elsewhere = Scope {
            dir: "/Users/x/work/safetensors".into(),
            keys: vec![],
        };
        assert!(!m.local_to(&elsewhere) && m.readable());
        m.extra.insert("visibility".into(), "private".into());
        assert!(!m.local_to(&here) && !m.readable());
    }

    #[test]
    fn agent_writes_are_drafts() {
        let mut m = Memory {
            name: "x".into(),
            body: "a".into(),
            ..Default::default()
        };
        m.stamp(None, Some("claude-code"));
        assert_eq!(
            (m.status(), m.extra["by"].as_str()),
            (Some("draft"), "claude-code")
        );
        let mut same = Memory {
            name: "x".into(),
            body: "a".into(),
            ..Default::default()
        };
        same.stamp(Some(&m), None);
        assert_eq!(same, m, "unchanged content keeps provenance");
        let mut edit = Memory {
            name: "x".into(),
            body: "b".into(),
            ..Default::default()
        };
        edit.stamp(Some(&m), None);
        assert_eq!((edit.status(), edit.extra["by"].as_str()), (None, "user"));
        assert!(edit.provenance(None).starts_with("by user, "));
    }

    #[test]
    fn slugs() {
        assert_eq!(slugify("Likes Rust!"), "likes-rust");
        assert_eq!(slugify("../../etc/passwd"), "etc-passwd");
        assert_eq!(slugify("   "), "untitled");
        assert_eq!(slugify("Café au lait"), "café-au-lait");
    }
}
