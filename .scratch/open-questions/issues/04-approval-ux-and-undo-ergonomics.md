# 04: Approval policy UX and quick-undo ergonomics

Type: grilling
Status: resolved
Blocked by: None

## Question

When an **Agent** proposes an **Action plan**, what should the **Owner**'s day-to-day approval and quick-undo experience look like?

Key sub-questions:
1. **Approval surface:** Should the **Owner** approve staged **Action plans** in the terminal (e.g. `oe plan approve <id>`), via a lightweight macOS notification/menu-bar prompt, or directly in chat through the calling **Agent**'s native approval gate?
2. **Approval policy shape:** What starter rules make sense out of the box (e.g. default confirm-all, with optional auto-approve rules keyed by **Source**, destination folder, and **Decision** confidence threshold)?
3. **Quick undo:** Is a single CLI command (`oe undo` / `oe undo --last-plan`) enough for v1, or should a global macOS shortcut / menu-bar trigger exist early?

Deliverable: Nail down the concrete **Approval policy** schema and approval/undo flow, unblocking v1 ticket `05`.

## Answer

Keep approvals lightweight and standard—work the way normal MCP servers and CLIs work for **Agents**, with no custom out-of-band approval daemon or menu-bar UI:
1. **Standard MCP/harness approvals:** Mark read tools (`search`, `peek`, `triage`, `propose_plan`) as `readOnlyHint: true` and write tools (`execute_plan`, `undo`) as non-destructive write tools (`readOnlyHint: false`, `destructiveHint: false`). Let the calling **Agent** harness (T3 Code, Claude Code, Codex, etc.) handle prompting/auto-approval per the **Owner**'s normal tool-approval settings, alongside simple optional config rules in our **Approval policy** (e.g. default stage-then-execute, opt-in auto rules by **Decision** confidence).
2. **No permanent delete:** **Agents** only move, rename, tag, or archive **Items**.
3. **Quick undo:** Every executed **Action plan** is logged to the **Action journal**, reversible in one step via `oe undo` or by asking the **Agent** to undo.
