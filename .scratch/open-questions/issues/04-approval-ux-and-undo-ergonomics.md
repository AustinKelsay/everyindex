# 04: Approval policy UX and quick-undo ergonomics

Type: grilling
Status: open
Blocked by: None

## Question

When an **Agent** proposes an **Action plan**, what should the **Owner**'s day-to-day approval and quick-undo experience look like?

Key sub-questions:
1. **Approval surface:** Should the **Owner** approve staged **Action plans** in the terminal (e.g. `oe plan approve <id>`), via a lightweight macOS notification/menu-bar prompt, or directly in chat through the calling **Agent**'s native approval gate?
2. **Approval policy shape:** What starter rules make sense out of the box (e.g. default confirm-all, with optional auto-approve rules keyed by **Source**, destination folder, and **Decision** confidence threshold)?
3. **Quick undo:** Is a single CLI command (`oe undo` / `oe undo --last-plan`) enough for v1, or should a global macOS shortcut / menu-bar trigger exist early?

Deliverable: Nail down the concrete **Approval policy** schema and approval/undo flow, unblocking v1 ticket `05`.
