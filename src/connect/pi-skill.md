---
name: hippo
description: The user's hippo memory. `/skill:hippo review` goes through pending memory changes and tidies the memory with the user (merge, split, rename, rescope, retire), deciding everything in pi. Use when the user asks to review, tidy, clean up or reorganize their memory.
argument-hint: review
---

# 🦛 hippo

What follows the skill is what the user asked for. Today that is `review` (or nothing, which means `review`).

## `review`: the smart review

The user decides every change; you prepare them. pi can't show hippo's own dialog, so nothing you
propose is applied here: it is saved as drafts, and the user approves them with `hippo review` in a
terminal.

{{survey}}### 2. Decide with the user

1. Go through the plan one item at a time (a fold or merge of several notes is one item). Show the
   resulting memory (or the content being deleted) first, then ask. Name the change and why, and
   give the choices as a short numbered list, the recommended one first with "(Recommended)", then
   whichever of `Fold into <memory>`, `Merge`, `Approve as is`, `Retire`, `Reject` and
   `Decide later` apply, each saying what it does (e.g. "deletes atomic-prs; its content is in
   pr-style" / "keeps atomic-prs as it is"). The user can always type their own answer: follow it.
2. Call `propose_changes` once with every write the user agreed to: folds, merges, splits, renames,
   rescopes and retirements of approved memories. Group operations that belong together in one
   change (a merge is a `write` of the result plus a `remove` with `into` for each absorbed
   approved memory). Use `rename` and `scope` instead of rewriting a memory just to move it.
3. Leave the pending changes the user approved or rejected to `hippo review`: `decide_changes`
   needs hippo's dialog. Tell the user which ones they said yes and no to, so they can answer the
   same there.

### 3. Remember how they want it

When the user steers in a way that will matter next time (a rule, a preference, "not now"), update
`memory-policy` (type `feedback`, visible everywhere) with one line about it, through
`propose_changes`.

End with one line: run `hippo review` in a terminal to apply what was agreed.
