//! One stdio MCP connection per inventory. Executor resolves its host and
//! sign-in once, before we verify the app and send any account or Item IDs.
use super::{ConnectorError, failed};
use crate::subprocess::{
    configure_process_group, graceful_shutdown_child, read_line_with_deadline,
    write_all_with_deadline,
};
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(120);

pub(super) struct Session {
    child: Child,
    pending: Vec<u8>,
    id: u64,
}

impl Drop for Session {
    fn drop(&mut self) {
        self.child.stdin.take();
        graceful_shutdown_child(&mut self.child, Duration::from_millis(500));
    }
}

impl Session {
    pub(super) fn connect() -> Result<Self, ConnectorError> {
        let mut cmd = Command::new(
            std::env::var_os("EIDX_EXECUTOR_BIN").unwrap_or_else(|| "executor".into()),
        );
        cmd.arg("mcp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        configure_process_group(&mut cmd);
        let mut session = Self {
            child: cmd.spawn().map_err(|e| {
                failed(format!(
                    "cannot start executor mcp ({e}). Install the Executor v2 CLI."
                ))
            })?,
            pending: vec![],
            id: 0,
        };
        let init = session.rpc(
            "initialize",
            json!({"protocolVersion":"2025-03-26","capabilities":{},
            "clientInfo":{"name":"everyindex","version":env!("CARGO_PKG_VERSION")}}),
        )?;
        if !init["capabilities"]["tools"].is_object() {
            return Err(failed("Executor MCP tools unavailable"));
        }
        session.send(
            json!({"jsonrpc":"2.0","method":"notifications/initialized"}),
            Instant::now() + TIMEOUT,
        )?;
        Ok(session)
    }

    fn send(&mut self, msg: Value, deadline: Instant) -> Result<(), ConnectorError> {
        let line = format!("{msg}\n");
        write_all_with_deadline(
            self.child.stdin.as_mut().unwrap(),
            line.as_bytes(),
            deadline,
            TIMEOUT,
        )
        .map_err(|e| failed(e.to_string()))
    }

    fn rpc(&mut self, method: &str, params: Value) -> Result<Value, ConnectorError> {
        let deadline = Instant::now() + TIMEOUT;
        self.id += 1;
        self.send(
            json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}),
            deadline,
        )?;
        loop {
            let line = read_line_with_deadline(
                self.child.stdout.as_mut().unwrap(),
                &mut self.pending,
                deadline,
                TIMEOUT,
            )
            .map_err(|e| failed(e.to_string()))?
            .ok_or_else(|| failed("Executor MCP disconnected"))?;
            let mut reply: Value =
                serde_json::from_str(&line).map_err(|_| failed("invalid Executor MCP response"))?;
            if reply.get("id").is_none() && reply["method"].is_string() {
                continue;
            }
            if reply["jsonrpc"] != "2.0"
                || reply["id"] != self.id
                || !reply["result"].is_object()
                || reply.get("error").is_some()
            {
                return Err(failed("Executor MCP request failed"));
            }
            return Ok(reply["result"].take());
        }
    }

    // Fixed reads and mapped tools confirmed as queries by Executor. Never run code, resume approvals, or echo
    // service output (including errors with private account details).
    pub(super) fn call<T: DeserializeOwned>(
        &mut self,
        path: &str,
        input: Value,
    ) -> Result<T, ConnectorError> {
        let result = self.rpc(
            "tools/call",
            json!({"name":"call","arguments":{"calls":{"path":path,"input":input}}}),
        )?;
        let invalid = || {
            failed(format!(
                "{path} failed or returned unexpected data. Check the app version and linked account in Executor."
            ))
        };
        if result["isError"] == true || result["content"][0]["type"] != "text" {
            return Err(invalid());
        }
        let reply: Reply<T> =
            serde_json::from_str(result["content"][0]["text"].as_str().ok_or_else(invalid)?)
                .map_err(|_| invalid())?;
        let tool = reply.execution.value;
        if reply.status != "completed" || !reply.execution.ok || !tool.ok || tool.path != path {
            return Err(invalid());
        }
        Ok(tool.value)
    }
}

#[derive(Deserialize)]
struct Reply<T> {
    status: String,
    execution: Execution<T>,
}
#[derive(Deserialize)]
struct Execution<T> {
    ok: bool,
    value: ToolResult<T>,
}
#[derive(Deserialize)]
struct ToolResult<T> {
    path: String,
    ok: bool,
    value: T,
}
