use anyhow::{Context, Result, bail, ensure};
use reqwest::{
    Client, Url,
    header::{HeaderMap, HeaderName, HeaderValue},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub base_url: String,
    pub model: String,
    pub key_env: String,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}
#[derive(Debug)]
pub struct Reply {
    pub message: Value,
    pub input_tokens: u64,
    pub output_tokens: u64,
}
pub struct Provider {
    client: Client,
    endpoint: Url,
    key: String,
    model: String,
}
impl Provider {
    pub fn new(profile: Profile) -> Result<Self> {
        let mut endpoint = Url::parse(profile.base_url.trim())?;
        ensure!(
            matches!(endpoint.scheme(), "http" | "https")
                && endpoint.username().is_empty()
                && endpoint.password().is_none()
                && endpoint.query().is_none()
                && endpoint.fragment().is_none(),
            "invalid base_url; use HTTP(S) without credentials, query or fragment"
        );
        endpoint.set_path(&format!(
            "{}/chat/completions",
            endpoint.path().trim_end_matches('/')
        ));
        ensure!(!profile.model.trim().is_empty(), "missing model");
        let mut headers = HeaderMap::new();
        for (name, value) in profile.headers {
            let name = HeaderName::from_bytes(name.as_bytes())?;
            ensure!(
                !matches!(
                    name.as_str(),
                    "authorization" | "proxy-authorization" | "cookie" | "host"
                ) && !name.as_str().replace(['-', '_'], "").ends_with("apikey"),
                "use key_env for credentials"
            );
            headers.insert(name, HeaderValue::from_str(&value)?);
        }
        ensure!(
            !profile.key_env.is_empty()
                && profile
                    .key_env
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
            "invalid key_env"
        );
        let key =
            std::env::var(profile.key_env).context("missing provider key environment variable")?;
        ensure!(!key.trim().is_empty(), "empty provider key");
        let client = Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .default_headers(headers)
            .timeout(Duration::from_secs(180))
            .build()?;
        Ok(Self {
            client,
            endpoint,
            key,
            model: profile.model,
        })
    }
    pub fn redact(&self, s: &str) -> String {
        s.replace(&self.key, "[REDACTED]")
    }
    pub async fn complete(&self, messages: &[Value], tools: &Value) -> Result<Reply> {
        let body = json!({"model":self.model,"messages":messages,"tools":tools,"stream":true,"stream_options":{"include_usage":true}});
        let mut attempts = 0;
        loop {
            attempts += 1;
            let response = self
                .client
                .post(self.endpoint.clone())
                .bearer_auth(&self.key)
                .json(&body)
                .send()
                .await
                .map_err(reqwest::Error::without_url)?;
            let status = response.status();
            let reason = match status.as_u16() {
                429 | 502 => format!("HTTP {status}"),
                200..=299 => match Stream::read(response).await? {
                    Some(reply) => return Ok(reply),
                    None => "empty response".to_owned(),
                },
                _ => bail!("provider HTTP {status}"),
            };
            ensure!(
                attempts < 3,
                "provider stopped after 3 consecutive failures: {reason}"
            );
            tokio::time::sleep(Duration::from_millis(250 * attempts)).await;
        }
    }
}

#[derive(Default)]
struct ToolCall {
    id: String,
    name: String,
    arguments: String,
}

#[derive(Default)]
struct Stream {
    content: String,
    calls: BTreeMap<u64, ToolCall>,
    input_tokens: u64,
    output_tokens: u64,
}

impl Stream {
    async fn read(mut response: reqwest::Response) -> Result<Option<Reply>> {
        let mut stream = Self::default();
        let mut line = Vec::new();
        let mut size = 0;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(reqwest::Error::without_url)?
        {
            size += chunk.len();
            ensure!(size <= 16 * 1024 * 1024, "provider response too large");
            // Decode UTF-8 only at line boundaries: chunks can split a code point.
            for part in chunk.split_inclusive(|&c| c == b'\n') {
                line.extend_from_slice(part);
                if line.ends_with(b"\n") {
                    if stream.push(&line)? {
                        return stream.finish();
                    }
                    line.clear();
                }
            }
        }
        if stream.push(&line)? {
            return stream.finish();
        }
        ensure!(
            stream.content.trim().is_empty() && stream.calls.is_empty(),
            "truncated provider stream"
        );
        Ok(None)
    }

    fn push(&mut self, line: &[u8]) -> Result<bool> {
        let line = std::str::from_utf8(line)?.trim();
        if line.is_empty()
            || line.starts_with([':', ' '])
            || line.starts_with("event:")
            || line.starts_with("id:")
            || line.starts_with("retry:")
        {
            return Ok(false);
        }
        let data = line
            .strip_prefix("data:")
            .context("expected provider SSE data")?
            .trim();
        if data == "[DONE]" {
            return Ok(true);
        }
        if data.is_empty() {
            return Ok(false);
        }
        let event: Value = serde_json::from_str(data).context("invalid provider SSE JSON")?;
        ensure!(event["error"].is_null(), "upstream stream error");
        let usage = &event["usage"];
        self.input_tokens = usage["prompt_tokens"].as_u64().unwrap_or(self.input_tokens);
        self.output_tokens = usage["completion_tokens"]
            .as_u64()
            .unwrap_or(self.output_tokens);
        let choice = &event["choices"][0];
        ensure!(
            matches!(
                choice["finish_reason"].as_str(),
                None | Some("stop" | "tool_calls")
            ),
            "truncated provider completion"
        );
        let delta = &choice["delta"];
        if let Some(text) = delta["content"].as_str() {
            self.content.push_str(text);
        }
        if let Some(calls) = delta["tool_calls"].as_array() {
            for item in calls {
                let index = item["index"].as_u64().context("missing tool index")?;
                let call = self.calls.entry(index).or_default();
                if let Some(id) = item["id"].as_str() {
                    call.id.push_str(id);
                }
                let function = &item["function"];
                if let Some(name) = function["name"].as_str() {
                    call.name.push_str(name);
                }
                if let Some(args) = function["arguments"].as_str() {
                    call.arguments.push_str(args);
                }
            }
        }
        Ok(false)
    }

    fn finish(self) -> Result<Option<Reply>> {
        if self.content.trim().is_empty() && self.calls.is_empty() {
            return Ok(None);
        }
        let mut message = json!({"role":"assistant","content":null});
        if !self.content.is_empty() {
            message["content"] = Value::String(self.content);
        }
        let mut calls = Vec::new();
        for call in self.calls.into_values() {
            ensure!(
                !call.id.is_empty()
                    && !call.name.is_empty()
                    && serde_json::from_str::<Value>(&call.arguments).is_ok_and(|a| a.is_object()),
                "incomplete provider tool call"
            );
            calls.push(json!({"id":call.id,"type":"function","function":{"name":call.name,"arguments":call.arguments}}));
        }
        if !calls.is_empty() {
            message["tool_calls"] = Value::Array(calls);
        }
        Ok(Some(Reply {
            message,
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
        }))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
    };

    fn profile(url: &str) -> Profile {
        serde_json::from_value(json!({"base_url":url,"model":"offline","key_env":"CARGO_PKG_NAME","headers":{"User-Agent":"loom-test"}})).unwrap()
    }

    #[test]
    fn credentials_only_from_env() {
        for name in [
            "Authorization",
            "X-API-Key",
            "api-key",
            "Proxy-Authorization",
        ] {
            let mut p = profile("https://example.org/v1");
            p.headers.insert(name.into(), "forbidden".into());
            assert!(Provider::new(p).is_err());
        }
        for url in [
            "https://u:p@example.org/v1",
            "https://example.org/v1?key=forbidden",
        ] {
            assert!(Provider::new(profile(url)).is_err());
        }
        assert_eq!(
            Provider::new(profile("https://example.org/v1"))
                .unwrap()
                .redact("a loom-code-core b"),
            "a [REDACTED] b"
        );
    }

    async fn request(responses: &[(u16, &str)]) -> Result<Reply> {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Provider::new(profile(&format!(
            "http://{}/v1/",
            server.local_addr().unwrap()
        )))
        .unwrap();
        let serve = async {
            for &(status, data) in responses {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut input = BufReader::new(&mut socket);
                let mut headers = String::new();
                while !headers.ends_with("\r\n\r\n") {
                    assert_ne!(input.read_line(&mut headers).await.unwrap(), 0);
                }
                assert!(headers.starts_with("POST /v1/chat/completions "));
                let headers = headers.to_ascii_lowercase();
                assert!(headers.contains("authorization: bearer loom-code-core\r\n"));
                assert!(headers.contains("user-agent: loom-test\r\n"));
                let length = headers
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; length];
                input.read_exact(&mut body).await.unwrap();
                let body: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(
                    body,
                    json!({"messages":[{"role":"user","content":"hello"}],"model":"offline","stream":true,"stream_options":{"include_usage":true},"tools":[{"type":"function"}]})
                );
                socket.write_all(format!("HTTP/1.1 {status} Test\r\nConnection: close\r\nLocation: /other\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{data}",data.len()).as_bytes()).await.unwrap();
            }
            drop(server);
        };
        let send = async {
            client
                .complete(
                    &[json!({"role":"user","content":"hello"})],
                    &json!([{"type":"function"}]),
                )
                .await
        };
        let (reply, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(send, serve)
        })
        .await
        .unwrap();
        reply
    }

    #[tokio::test]
    async fn retries_only_transient_responses() {
        let reply = request(&[
            (429, ""),
            (502, ""),
            (
                200,
                "data: {\"choices\":[{\"delta\":{\"content\":\"你好\"}}]}\n\ndata: [DONE]\n\n",
            ),
        ])
        .await
        .unwrap();
        assert_eq!(reply.message, json!({"role":"assistant","content":"你好"}));
        let e = request(&[(200, "data: [DONE]\n\n"), (502, ""), (429, "")])
            .await
            .unwrap_err()
            .to_string();
        assert!(e.contains('3') && e.contains("429"));
    }

    #[tokio::test]
    async fn permanent_http_errors_do_not_leak_or_retry() {
        for code in [307, 401, 500] {
            let e = format!(
                "{:#}",
                request(&[(code, "private-body")]).await.unwrap_err()
            );
            assert!(e.contains(&code.to_string()) && !e.contains("private-body"));
        }
    }

    #[tokio::test]
    async fn joins_interleaved_calls_and_usage() {
        let body = concat!(
            ": keepalive\r\n\r\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":1,"id":"b","function":{"name":"glob","arguments":"{"}},{"index":0,"id":"a","function":{"name":"read_","arguments":"{\"path\":"}}]}}]}"#,
            "\r\n\r\n",
            r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"name":"file","arguments":"\"中文\"}"}},{"index":1,"function":{"arguments":"}"}}]},"finish_reason":"tool_calls"}]}"#,
            "\n\n",
            r#"data: {"choices":[],"usage":{"prompt_tokens":23,"completion_tokens":7}}"#,
            "\n\ndata: [DONE]\n\n"
        );
        let reply = request(&[(200, body)]).await.unwrap();
        assert_eq!((reply.input_tokens, reply.output_tokens), (23, 7));
        assert_eq!(
            reply.message,
            json!({"role":"assistant","content":null,"tool_calls":[{"id":"a","type":"function","function":{"name":"read_file","arguments":"{\"path\":\"中文\"}"}},{"id":"b","type":"function","function":{"name":"glob","arguments":"{}"}}]})
        );
    }

    #[tokio::test]
    async fn rejects_truncated_calls() {
        let data = "data: {\"choices\":[{\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call\",\"function\":{\"name\":\"glob\",\"arguments\":\"{}\"}}]}}]}\n\n";
        for suffix in [
            "",
            "data: {\"choices\":[{\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n",
        ] {
            let err = request(&[(200, &format!("{data}{suffix}"))])
                .await
                .unwrap_err();
            assert!(err.to_string().contains("truncated"));
        }
    }
}
