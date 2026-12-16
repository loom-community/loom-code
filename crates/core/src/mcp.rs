//! Minimal MCP client support with fail-closed transport handling.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, process::Stdio, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::Mutex,
    time::timeout,
};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct McpSettings {
    #[serde(default)]
    pub servers: BTreeMap<String, McpServerConfig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum McpServerConfig {
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Effect {
    Read,
    LocalWrite,
    External,
    Unknown,
}

impl Effect {
    pub fn requires_approval(self) -> bool {
        !matches!(self, Self::Read)
    }
}

/// Tighten the host policy using MCP metadata. Unknown effects are fail-closed.
pub fn policy_decision(effect: Effect, approved: bool) -> crate::policy::Decision {
    if effect.requires_approval() && !approved {
        crate::policy::Decision::RequireApproval
    } else {
        crate::policy::Decision::Allow
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ToolDescriptor {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
    pub effect: Effect,
}

impl ToolDescriptor {
    pub fn from_json(value: &Value) -> Result<Self, McpError> {
        let name = value
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| McpError::Protocol("tool missing name".into()))?;
        let annotations = value.get("annotations").or_else(|| value.get("annotation"));
        let raw = annotations
            .and_then(|a| {
                a.get("sideEffect")
                    .or_else(|| a.get("side_effect"))
                    .or_else(|| a.get("effect"))
            })
            .and_then(Value::as_str);
        let effect = match raw.map(|s| s.to_ascii_lowercase()).as_deref() {
            Some("read") | Some("readonly") => Effect::Read,
            Some("local_write") | Some("local-write") | Some("write") => Effect::LocalWrite,
            Some("external") | Some("network") => Effect::External,
            _ => Effect::Unknown,
        };
        Ok(Self {
            name: name.into(),
            description: value
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            input_schema: value
                .get("inputSchema")
                .cloned()
                .unwrap_or_else(|| json!({"type":"object"})),
            effect,
        })
    }
    pub fn requires_approval(&self) -> bool {
        self.effect.requires_approval()
    }
}

#[derive(Debug)]
pub enum McpError {
    Disconnected,
    Timeout,
    Transport(String),
    Protocol(String),
    Remote(String),
}
impl std::fmt::Display for McpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for McpError {}

pub fn scrub_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    // Allowlist-first: only known-safe variables pass unconditionally.
    // Anything else must also clear a broad secret-name denylist, so a
    // credential-shaped name (CREDENTIAL/COOKIE/AUTH/...) cannot leak
    // into an MCP server process just because it was not enumerated.
    const SAFE: &[&str] = &[
        "PATH", "HOME", "USER", "LOGNAME", "SHELL", "TERM", "TMPDIR", "LANG", "TZ", "PWD",
        "HOSTNAME",
    ];
    const SECRET_MARKERS: &[&str] = &[
        "API_KEY",
        "SECRET",
        "TOKEN",
        "PASSWORD",
        "PASSWD",
        "PRIVATE",
        "CREDENTIAL",
        "COOKIE",
        "AUTH",
        "SESSION",
        "BEARER",
        "DSN",
        "DATABASE_URL",
        "CERT",
        "SIGNING",
        "ENCRYPTION",
        "ACCESS_KEY",
    ];
    env.iter()
        .filter(|(k, _)| {
            let upper = k.to_ascii_uppercase();
            if SAFE.contains(&upper.as_str()) || upper.starts_with("LC_") {
                return true;
            }
            !(upper == "KEY"
                || upper.ends_with("_KEY")
                || SECRET_MARKERS.iter().any(|m| upper.contains(m)))
        })
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

enum Transport {
    Stdio(Box<Mutex<StdioState>>),
    Http(reqwest::Client, String),
}
struct StdioState {
    _child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
}

#[derive(Clone)]
pub struct McpClient {
    transport: Arc<Transport>,
    timeout: Duration,
    next_id: Arc<std::sync::atomic::AtomicU64>,
}

/// A discovered MCP tool bound to its server client.
#[derive(Clone)]
pub struct RuntimeTool {
    pub server: String,
    pub name: String,
    pub descriptor: ToolDescriptor,
    pub client: McpClient,
}

/// Connect to configured servers and discover their tools. Names are prefixed
/// with the server id to prevent collisions with built-ins or other servers.
pub async fn discover(settings: &McpSettings) -> Result<BTreeMap<String, RuntimeTool>, McpError> {
    let mut out = BTreeMap::new();
    for (server, config) in &settings.servers {
        let client = match config {
            McpServerConfig::Stdio { command, args, env } => {
                McpClient::stdio(command, args, env).await?
            }
            McpServerConfig::Http { url } => McpClient::http(url.clone()),
        };
        client.initialize().await?;
        for descriptor in client.list_tools().await? {
            let exposed = format!("mcp__{server}__{}", descriptor.name);
            out.insert(
                exposed.clone(),
                RuntimeTool {
                    server: server.clone(),
                    name: exposed,
                    descriptor,
                    client: client.clone(),
                },
            );
        }
    }
    Ok(out)
}

pub fn definitions(tools: &BTreeMap<String, RuntimeTool>) -> Value {
    Value::Array(
        tools
            .values()
            .map(|tool| {
                json!({
                    "type": "function",
                    "function": {
                        "name": tool.name,
                        "description": tool.descriptor.description,
                        "parameters": tool.descriptor.input_schema,
                    }
                })
            })
            .collect(),
    )
}

impl McpClient {
    pub fn disconnected() -> Self {
        Self {
            transport: Arc::new(Transport::Http(reqwest::Client::new(), "".into())),
            timeout: Duration::from_secs(1),
            next_id: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }
    pub fn http(url: impl Into<String>) -> Self {
        Self {
            transport: Arc::new(Transport::Http(reqwest::Client::new(), url.into())),
            timeout: Duration::from_secs(30),
            next_id: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }
    pub async fn stdio(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Self, McpError> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd.env_clear();
        cmd.envs(scrub_env(env));
        let mut child = cmd
            .spawn()
            .map_err(|e| McpError::Transport(e.to_string()))?;
        let stdin = child.stdin.take().ok_or(McpError::Disconnected)?;
        let stdout = child.stdout.take().ok_or(McpError::Disconnected)?;
        Ok(Self {
            transport: Arc::new(Transport::Stdio(Box::new(Mutex::new(StdioState {
                _child: child,
                stdin,
                stdout: BufReader::new(stdout),
            })))),
            timeout: Duration::from_secs(30),
            next_id: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        })
    }
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }
    async fn request(&self, method: &str, params: Value) -> Result<Value, McpError> {
        let id = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            + 1;
        let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        let fut = async {
            match self.transport.as_ref() {
                Transport::Http(client, url) if !url.is_empty() => {
                    let response = client
                        .post(url)
                        .json(&request)
                        .send()
                        .await
                        .map_err(|e| McpError::Transport(e.to_string()))?;
                    if !response.status().is_success() {
                        return Err(McpError::Transport(format!("HTTP {}", response.status())));
                    }
                    response
                        .json::<Value>()
                        .await
                        .map_err(|e| McpError::Protocol(e.to_string()))
                }
                Transport::Http(_, _) => Err(McpError::Disconnected),
                Transport::Stdio(state) => {
                    let mut state = state.lock().await;
                    let mut line = serde_json::to_vec(&request)
                        .map_err(|e| McpError::Protocol(e.to_string()))?;
                    line.push(b'\n');
                    state
                        .stdin
                        .write_all(&line)
                        .await
                        .map_err(|_| McpError::Disconnected)?;
                    state
                        .stdin
                        .flush()
                        .await
                        .map_err(|_| McpError::Disconnected)?;
                    let mut output = String::new();
                    state
                        .stdout
                        .read_line(&mut output)
                        .await
                        .map_err(|_| McpError::Disconnected)?;
                    if output.is_empty() {
                        return Err(McpError::Disconnected);
                    }
                    serde_json::from_str(&output).map_err(|e| McpError::Protocol(e.to_string()))
                }
            }
        };
        let value = timeout(self.timeout, fut)
            .await
            .map_err(|_| McpError::Timeout)??;
        if let Some(error) = value.get("error") {
            return Err(McpError::Remote(error.to_string()));
        }
        Ok(value.get("result").cloned().unwrap_or(value))
    }
    pub async fn initialize(&self) -> Result<Value, McpError> {
        self.request("initialize", json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"loom-code","version":"0.1.1"}})).await
    }
    pub async fn list_tools(&self) -> Result<Vec<ToolDescriptor>, McpError> {
        let value = self.request("tools/list", json!({})).await?;
        let tools = value
            .get("tools")
            .and_then(Value::as_array)
            .ok_or_else(|| McpError::Protocol("tools/list missing tools".into()))?;
        tools.iter().map(ToolDescriptor::from_json).collect()
    }
    pub async fn call_tool(&self, name: &str, arguments: Value) -> Result<Value, McpError> {
        self.request("tools/call", json!({"name":name,"arguments":arguments}))
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, BufReader},
        net::TcpListener,
    };

    #[tokio::test]
    async fn discovers_and_calls_http_tool() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(&mut socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    reader.read_line(&mut headers).await.unwrap();
                }
                let len = headers
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length: ")
                            .map(|v| v.parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                let mut body = vec![0; len];
                reader.read_exact(&mut body).await.unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                let result = match request["method"].as_str().unwrap() {
                    "initialize" => json!({"protocolVersion":"2025-06-18"}),
                    "tools/list" => {
                        json!({"tools":[{"name":"ping","description":"ping","annotations":{"sideEffect":"read"},"inputSchema":{"type":"object"}}]})
                    }
                    "tools/call" => json!({"content":[{"type":"text","text":"pong"}]}),
                    _ => json!({}),
                };
                let response =
                    json!({"jsonrpc":"2.0","id":request["id"],"result":result}).to_string();
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    response.len()
                );
                socket.write_all(head.as_bytes()).await.unwrap();
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let settings = McpSettings {
            servers: BTreeMap::from([(
                "demo".into(),
                McpServerConfig::Http {
                    url: format!("http://{addr}"),
                },
            )]),
        };
        let tools = discover(&settings).await.unwrap();
        let tool = tools.get("mcp__demo__ping").unwrap();
        assert_eq!(tool.descriptor.effect, Effect::Read);
        assert_eq!(
            tool.client.call_tool("ping", json!({})).await.unwrap()["content"][0]["text"],
            "pong"
        );
        server.await.unwrap();
    }
}
