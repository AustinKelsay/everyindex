# Triage Labels

Local issue tickets under `.scratch/<project>/issues/` use frontmatter/status fields (`ready`, `in-progress`, `done`, `blocked`). When a skill refers to canonical triage roles, map them as follows:

| Role | Local status / tag | Meaning |
| --- | --- | --- |
| `needs-triage` | `needs-triage` | Maintainer needs to evaluate this issue |
| `needs-info` | `needs-info` | Waiting on additional context or a design decision |
| `ready-for-agent` | `ready` | Fully specified and ready to implement |
| `ready-for-human` | `ready-for-human` | Requires human decision or manual host step |
| `wontfix` | `wontfix` | Intentionally not actioned |
