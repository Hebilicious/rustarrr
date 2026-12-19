---
name: pr
description: "Use when writing a PR title or body."
metadata:
  credits:
    skill: show-me
    author: Dex Horthy
    organisation: Humanlayer
    url: "https://github.com/humanlayer/skills/blob/main/plugins/show-me/skills/show-me/SKILL.md"
---

Use a Conventional Commits title with a short imperative summary, such as `fix(canon): report contradictory facts`.

Use this template for writing the PR body:

```markdown
## Summary

<one or two sentences on why the change exists, then a diagram, diff-sketch, or tree>

## Evidence

- **Before:** <screenshot/output/failing test run>
  **After:** <screenshot/output/passing test run>

## Merge Danger

**Door:** <one-way or two-way>

<optional: description>

**Blast Radius:** <one-word description>

<optional: potential ramifications of merge>

## Scope

- <what this covers, or what it deliberately leaves out and where that went>

Refs: <KEY-n>
```

## Sections

Skip all preambles and keep prose brief. Use the domain language of the area: a device or project's README and PRD (such as `PRD.md`). Summary is always required, and Implementation work also requires Evidence and Scope; drop Merge Danger only when it has nothing to say. Keep the whole body under about 40 lines. Then edit the title and body with `$unslop`.

Keep SHAs, rebase history, lists of every target that passed, and review transcripts out of the body; link an artifact when a reviewer needs them.

### Summary

Pick the smallest view that makes the key point clear.

- Show logic or an algorithm as pseudocode:

```text
on(save)
  if content is unchanged
    return cached result
  write new content
  return fresh result
```

- Show runtime control flow as a call tree:

```text
submitForm
  createSession
    persistPrompt
    launchAgent
  navigateToSession
```

- Show UI structure as a component tree, including state and module boundaries that matter:

```text
<SessionPage> (apps/example/src/routes/session.tsx)
  useSessionEvents()
  <SessionToolbar>
    <RunSkillButton> (packages/ui)
```

- Show file responsibility or a broad refactor as a shallow file tree:

```text
src/
├── commands/       # parses user actions
├── sessions/       # owns session state
└── transport/      # sends API requests
```

- Show component interaction, control flow, or data flow with Mermaid:

```mermaid
sequenceDiagram
    participant User
    participant UI
    participant Daemon
    User->>UI: choose command
    UI->>Daemon: send expanded prompt
    Daemon-->>UI: stream result
```

- Use `diff` when the point is what changes and the surrounding shape already exists. Match the diff shape to the topic.

For a component change:

```diff
 <SessionPage>
   useSessionEvents()
   <SessionToolbar>
+    <RunSkillButton />
   <SessionTimeline>
+    <SkillResultCard />
```

For a file-layout change:

```diff
 src/
 ├── commands/
+│   └── show-me.ts       # expands the slash command
 ├── sessions/
-└── transport.ts
+└── transport/
+    ├── client.ts
+    └── stream.ts
```

For a call-tree or call-stack change:

```diff
 submitForm
   createSession
     persistPrompt
+    expandSkillMention
     launchAgent
-  navigateToSession
+  navigateToSession
+    subscribeToEvents
```

For a state or control-flow change:

```diff
 on(save)
-  write content
+  if content is unchanged
+    return cached result
+  write new content
+  invalidate cache
```

- Show the whole block when most of it is new, when omitted context would hide ownership or order, or when the user needs a copyable target shape:

```ts
function expandSkill(command: string): string {
  const skillName = command.slice(1);
  return `use the ${skillName} skill`;
}
```

#### Guidance

Place each visual next to the short text it supports. Keep only the calls, files, props, states, and boundaries needed to answer the user's current question or the options to resolve the current discussion point.

You may use one of these, you may use several, it is unlikely you will use all of them. Use your judgement and don't overwhelm the user.

### Evidence

Concrete evidence that the change works, from each real run path: the command and what it printed, or the browser flow and its result. Show a before and after.

Screenshots are S-tier - when the environment is set up for it and the change is visual.

Execution-based evidence is A-tier. Test results, console output. Show the exact test that now fails and passes, using pseudocode.

A performance change reports one primary number as `before → after` with its unit.

### Merge Danger

Describe whether it's a one-way or two-way door. You can walk back through two-way doors, but not one-way doors. A PR that is cheap to roll back is lower risk. Changes that involve destructive actions or hard-to-reverse decisions are one-way doors.

The blast radius is the potential impact or scope of the changes introduced by this PR. Consider all possibilities. Examples are layout shift, breakages for consumers, mobile responsiveness, etc.

### Scope

One to three short items: what the change covers, and what it deliberately leaves out. Something left out names where it went: the pull request that fixes it, or the product decision it waits on, as [problems a task finds](../implement/SKILL.md#problems-a-task-finds) says. No symbols, paths, or file-by-file lists. Something the task needs from the human, such as data only they have, goes in the handoff, not here.

`$integrate`'s Check step refuses a body that breaks this template: an unknown, repeated, or out-of-order section, no Summary, no Evidence or Scope on Implementation work, a Merge Danger without its door and blast radius, or more than three Scope items.

### Refs

For each Quadratique issue this pull request completes, one `Refs: <KEY-n>` line (`RARR-12`), as the last line of a commit of this pull request and again in this body: the squash commit on `main` takes its body from the commits, and Quadratique reads it there. Once the commits are on `main`, Quadratique marks each issue named this way `merged` by itself, and `$integrate`'s Close step confirms it. In a stack, `$integrate` lands every pull request into `main` with `gh stack merge`, so each one moves its own issues too.
