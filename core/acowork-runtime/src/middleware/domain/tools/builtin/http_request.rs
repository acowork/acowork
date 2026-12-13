//! HTTP request tool — perform HTTP requests (GET/POST/PUT/DELETE)
//!
//! Adapted from zeroclaw/src/tools/http_request.rs
//! ACowork deviation: uses acowork_core::Tool trait; no SecurityPolicy dependency;
//! adds PUT/DELETE methods for flexibility; method parameter controls request type
//! with permission-level granularity via Permission enum.
//! SPDX-License-Identifier: MIT OR Apache-2.0

use acowork_core::tools::traits::{Tool, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

use crate::middleware::common::util::http_body::read_body_limited;

/// HTTP request tool — perform HTTP requests with method selection
///
/// Supported methods: GET, POST, PUT, DELETE.
/// - GET: retrieves data, no body
/// - POST: creates/submits data with body (JSON/form/raw)
/// - PUT: updates data with body
/// - DELETE: removes data, optional body
pub struct HttpRequestTool {
    client: reqwest::Client,
}

impl HttpRequestTool {
    pub fn new() -> Self {
        Self {
            client: reqwest::Client::new(),
        }
    }

    fn spec_value() -> ToolSpec {
        ToolSpec {
            name: "http_request".to_string(),
            description: "Perform an HTTP request. Supports GET, POST, PUT, and DELETE methods. JSON responses are auto-parsed. Requires network permission.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "method": {
                        "type": "string",
                        "enum": ["GET", "POST", "PUT", "DELETE"],
                        "description": "HTTP method (default: GET)",
                        "default": "GET"
                    },
                    "url": {
                        "type": "string",
                        "description": "The URL to send the request to"
                    },
                    "headers": {
                        "type": "object",
                        "description": "Optional custom headers (key-value pairs)",
                        "additionalProperties": { "type": "string" }
                    },
                    "body": {
                        "description": "Request body (JSON object for application/json, or string for raw body). Used with POST/PUT/DELETE."
                    },
                    "content_type": {
                        "type": "string",
                        "enum": ["json", "form", "raw"],
                        "description": "Body format: 'json' (default), 'form' (application/x-www-form-urlencoded), or 'raw' (text/plain). Used with POST/PUT/DELETE.",
                        "default": "json"
                    },
                    "timeout_secs": {
                        "type": "integer",
                        "description": "Request timeout in seconds (default: 30)",
                        "default": 30
                    }
                },
                "required": ["url"]
            }),
        }
    }

    /// Parse the HTTP method from params, defaulting to GET
    fn parse_method(params: &Value) -> reqwest::Method {
        match params["method"]
            .as_str()
            .unwrap_or("GET")
            .to_uppercase()
            .as_str()
        {
            "POST" => reqwest::Method::POST,
            "PUT" => reqwest::Method::PUT,
            "DELETE" => reqwest::Method::DELETE,
            _ => reqwest::Method::GET,
        }
    }

    /// Build the request body based on content_type and body params
    fn build_request_body(
        req: reqwest::RequestBuilder,
        method: reqwest::Method,
        params: &Value,
    ) -> reqwest::RequestBuilder {
        // GET requests don't have a body
        if method == reqwest::Method::GET {
            return req;
        }

        let content_type = params["content_type"].as_str().unwrap_or("json");
        let body = params.get("body");

        match content_type {
            "form" => {
                if let Some(form_data) = body.and_then(|b| b.as_object()) {
                    let form_pairs: Vec<(String, String)> = form_data
                        .iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                        .collect();
                    req.form(&form_pairs)
                } else {
                    req
                }
            }
            "raw" => {
                if let Some(raw) = body.and_then(|b| b.as_str()) {
                    req.header("Content-Type", "text/plain")
                        .body(raw.to_string())
                } else {
                    req
                }
            }
            _ => {
                // "json" — default
                if let Some(json_body) = body {
                    match json_body {
                        Value::String(s) => {
                            // Body is a JSON string — parse it first to avoid
                            // double-encoding (req.json() on a Value::String would
                            // serialize the string as a JSON string value, adding
                            // extra quotes and escaping).
                            match serde_json::from_str::<Value>(s) {
                                Ok(parsed) => req.json(&parsed),
                                Err(_) => {
                                    // Not valid JSON — send as raw string with
                                    // application/json content type
                                    req.header("Content-Type", "application/json")
                                        .body(s.clone())
                                }
                            }
                        }
                        _ => req.json(json_body),
                    }
                } else {
                    req
                }
            }
        }
    }

    /// Process the HTTP response into a ToolResult
    async fn process_response(resp: reqwest::Response, method_str: &str, url: &str) -> ToolResult {
        let status = resp.status();
        let resp_content_type = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();

        match read_body_limited(resp).await {
            Ok(raw) => {
                let raw_bytes = raw.len();
                let is_json = resp_content_type.contains("application/json");
                // Parse once. The same value feeds the pretty body *and* the
                // snapshot below; parsing twice (plus three `raw.clone()`s)
                // tripled the peak footprint on a 16 MB JSON body.
                let parsed: Option<Value> = serde_json::from_str(&raw).ok();

                // Everything above the body is the semantic snapshot: it is
                // what the model reads first when the wrapper has to spill the
                // body to disk, so it must answer "is this worth reading, and
                // which part" on its own — status, the request that produced
                // it, its size, and the shape of a JSON payload (a bare
                // `data: [...]` says nothing about whether there are 3 or
                // 3000 rows).
                let mut preamble = format!(
                    "HTTP {} {}\n{method_str} {url}\nBody: {raw_bytes} bytes",
                    status.as_u16(),
                    status.canonical_reason().unwrap_or("Unknown"),
                );
                if !resp_content_type.is_empty() {
                    preamble.push_str(&format!("\nContent-Type: {resp_content_type}"));
                }
                if let Some(shape) = parsed.as_ref().and_then(top_level_summary) {
                    preamble.push_str(&format!("\nTop-level: {shape}"));
                }

                // Prettified only when the response *is* JSON and parses; the
                // raw body is moved, never cloned, as the fallback.
                let body = match (&parsed, is_json) {
                    (Some(value), true) => serde_json::to_string_pretty(value).ok(),
                    _ => None,
                }
                .unwrap_or(raw);

                ToolResult {
                    content_parts: None,
                    ok: status.is_success(),
                    content: format!("{preamble}\n\n{body}"),
                    error: if status.is_success() {
                        None
                    } else {
                        Some(format!("HTTP {} {}", method_str, status))
                    },
                    token_usage: None,
                }
            }
            Err(e) => ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some(e),
                token_usage: None,
            },
        }
    }
}

/// One-line shape of a JSON value: object keys, array lengths, scalar types.
///
/// Capped at 20 members so the summary stays a single readable line for the
/// widest realistic payload instead of becoming a second copy of the body.
fn top_level_summary(value: &Value) -> Option<String> {
    const MAX_KEYS: usize = 20;

    fn shape_of(value: &Value) -> String {
        match value {
            Value::Null => "null".to_string(),
            Value::Bool(_) => "bool".to_string(),
            Value::Number(_) => "number".to_string(),
            Value::String(_) => "string".to_string(),
            Value::Array(items) => format!("array[{}]", items.len()),
            Value::Object(map) => format!("object{{{}}}", map.len()),
        }
    }

    match value {
        Value::Object(map) => {
            let mut parts: Vec<String> = map
                .iter()
                .take(MAX_KEYS)
                .map(|(k, v)| format!("{k}: {}", shape_of(v)))
                .collect();
            if map.len() > MAX_KEYS {
                parts.push(format!("… {} more keys", map.len() - MAX_KEYS));
            }
            Some(parts.join(", "))
        }
        Value::Array(items) => Some(format!("array[{}]", items.len())),
        other => Some(shape_of(other)),
    }
}

impl Default for HttpRequestTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for HttpRequestTool {
    fn spec(&self) -> ToolSpec {
        Self::spec_value()
    }

    async fn execute(
        &self,
        params: Value,
        _work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        let url = params["url"].as_str().unwrap_or("");
        if url.is_empty() {
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some("Missing 'url' parameter".to_string()),
                token_usage: None,
            });
        }

        // Validate URL scheme
        if !url.starts_with("http://") && !url.starts_with("https://") {
            return Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some("URL must start with http:// or https://".to_string()),
                token_usage: None,
            });
        }

        let method = Self::parse_method(&params);
        let method_str = method.to_string().to_uppercase();
        let timeout_secs = params["timeout_secs"].as_u64().unwrap_or(30);

        let req = self
            .client
            .request(method.clone(), url)
            .timeout(std::time::Duration::from_secs(timeout_secs));

        // Add custom headers
        let req = if let Some(headers) = params.get("headers").and_then(|h| h.as_object()) {
            let mut req = req;
            for (key, val) in headers {
                if let Some(v) = val.as_str() {
                    req = req.header(key, v);
                }
            }
            req
        } else {
            req
        };

        // Build body
        let req = Self::build_request_body(req, method, &params);

        // Send request
        match req.send().await {
            Ok(resp) => Ok(Self::process_response(resp, &method_str, url).await),
            Err(e) => Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some(format!("HTTP {method_str} request failed: {e}")),
                token_usage: None,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One real request through `process_response`: the preamble is what the
    /// model reads when the body itself has been spilled, so it has to say
    /// which request produced it and what shape the payload has.
    #[tokio::test]
    async fn json_response_carries_a_semantic_snapshot_in_its_preamble() {
        let mut server = mockito::Server::new_async().await;
        let items: Vec<String> = (0..30).map(|i| format!(r#"{{"id":{i}}}"#)).collect();
        let body = format!(r#"{{"items":[{}],"ok":true}}"#, items.join(","));
        let mock = server
            .mock("GET", "/api")
            .with_status(200)
            .with_header("content-type", "application/json")
            .with_body(body)
            .create_async()
            .await;

        let tool = HttpRequestTool::new();
        let result = tool
            .execute(
                serde_json::json!({ "url": format!("{}/api", server.url()) }),
                None,
            )
            .await
            .unwrap();
        mock.assert_async().await;

        assert!(result.ok, "{:?}", result.error);
        assert!(
            result.content.starts_with("HTTP 200 "),
            "status line first: {}",
            result.content
        );
        assert!(result.content.contains("Body: "), "{}", result.content);
        // 30 rows is exactly the fact a bare `items: [...]` would hide.
        assert!(
            result.content.contains("items: array[30]"),
            "{}",
            result.content
        );
        assert!(result.content.contains("ok: bool"), "{}", result.content);
        // The body is still there, pretty-printed.
        assert!(result.content.contains(r#""id": 0"#), "{}", result.content);
    }

    #[test]
    fn top_level_summary_names_keys_and_caps_the_list() {
        let value: Value = serde_json::from_str(
            r#"{"a":1,"b":[1,2,3],"c":{"x":1},"d":"s","e":null}"#,
        )
        .unwrap();
        let summary = top_level_summary(&value).unwrap();
        for expected in ["a: number", "b: array[3]", "c: object{1}", "d: string", "e: null"] {
            assert!(summary.contains(expected), "{expected} missing from {summary}");
        }

        let wide = Value::Object(
            (0..25)
                .map(|i| (format!("k{i:02}"), Value::Bool(true)))
                .collect(),
        );
        let summary = top_level_summary(&wide).unwrap();
        assert_eq!(summary.matches("bool").count(), 20, "{}", summary);
        assert!(summary.contains("5 more keys"), "{}", summary);

        assert_eq!(
            top_level_summary(&serde_json::json!([1, 2])).unwrap(),
            "array[2]"
        );
    }

    #[test]
    fn test_http_request_spec() {
        let spec = HttpRequestTool::spec_value();
        assert_eq!(spec.name, "http_request");
        assert!(spec.input_schema["properties"]["method"].is_object());
        assert!(spec.input_schema["properties"]["url"].is_object());
        assert!(spec.input_schema["properties"]["body"].is_object());
        assert!(spec.input_schema["properties"]["content_type"].is_object());
    }

    #[test]
    fn test_http_request_default() {
        let tool = HttpRequestTool::default();
        assert_eq!(tool.spec().name, "http_request");
    }

    #[test]
    fn test_parse_method_default() {
        assert_eq!(
            HttpRequestTool::parse_method(&serde_json::json!({})),
            reqwest::Method::GET
        );
    }

    #[test]
    fn test_parse_method_post() {
        assert_eq!(
            HttpRequestTool::parse_method(&serde_json::json!({ "method": "POST" })),
            reqwest::Method::POST
        );
    }

    #[test]
    fn test_parse_method_put() {
        assert_eq!(
            HttpRequestTool::parse_method(&serde_json::json!({ "method": "PUT" })),
            reqwest::Method::PUT
        );
    }

    #[test]
    fn test_parse_method_delete() {
        assert_eq!(
            HttpRequestTool::parse_method(&serde_json::json!({ "method": "DELETE" })),
            reqwest::Method::DELETE
        );
    }

    #[test]
    fn test_parse_method_case_insensitive() {
        assert_eq!(
            HttpRequestTool::parse_method(&serde_json::json!({ "method": "post" })),
            reqwest::Method::POST
        );
    }

    #[tokio::test]
    async fn test_http_request_missing_url() {
        let tool = HttpRequestTool::new();
        let result = tool.execute(serde_json::json!({}), None).await.unwrap();
        assert!(!result.ok);
        assert!(result.error.unwrap().contains("Missing 'url'"));
    }

    #[tokio::test]
    async fn test_http_request_invalid_scheme() {
        let tool = HttpRequestTool::new();
        let result = tool
            .execute(serde_json::json!({ "url": "ftp://example.com" }), None)
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result.error.unwrap().contains("http:// or https://"));
    }

    #[test]
    fn test_build_request_body_get_no_body() {
        // GET requests should not have a body
        let tool = HttpRequestTool::new();
        let req = tool.client.get("http://example.com");
        let req = HttpRequestTool::build_request_body(
            req,
            reqwest::Method::GET,
            &serde_json::json!({ "body": { "key": "value" } }),
        );
        // Request builder with no body set — just verify it doesn't panic
        drop(req);
    }
}
