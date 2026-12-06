# 01: Enforce `--policy-only-execution` on `oe mcp serve` and `oe mcp setup`

**What to build:** Add `--policy-only-execution` (env `OE_MCP_POLICY_ONLY_EXECUTION`) to `oe mcp serve` and `oe mcp setup`, plus `McpServer::with_policy_only_execution(bool)`. When enabled, `execute_action_plan` rejects any MCP caller supplying `approved_by_owner: true` with an explicit error (leaving the **Action plan** staged and disk/journal untouched), while plans whose **Actions** satisfy the server-side **Approval policy** still execute cleanly. Reflect the policy-only constraint in `tools/list` metadata and `oe mcp setup` JSON output.

**Blocked by:** None.

**Status:** done

- [x] `McpServer::with_policy_only_execution(bool)` rejects `execute_action_plan` calls with `approved_by_owner: true` and returns an actionable error message
- [x] Under `--policy-only-execution`, `execute_action_plan` still executes **Action plans** whose **Actions** are auto-approved by the server's **Approval policy**
- [x] `tools/list` updates `execute_action_plan` description when `--policy-only-execution` is active
- [x] `oe mcp serve --policy-only-execution` (env `OE_MCP_POLICY_ONLY_EXECUTION`) and `oe mcp setup --policy-only-execution` wire cleanly through the CLI
- [x] Focused integration tests in `tests/mcp_server_e2e.rs` prove rejection of `approved_by_owner: true`, execution of policy-approved plans, `tools/list` text, and `oe mcp setup` output
