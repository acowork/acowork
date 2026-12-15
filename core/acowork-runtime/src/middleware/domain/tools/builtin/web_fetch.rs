//! Web fetch tool — fetch webpage and convert to plain text

use acowork_core::tools::traits::{Tool, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;
use std::time::Duration;

use crate::model::config::DEFAULT_TOOL_HTTP_TIMEOUT;
use crate::middleware::common::util::http_body::read_body_limited;

pub struct WebFetchTool {
    client: reqwest::Client,
}

impl WebFetchTool {
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_TOOL_HTTP_TIMEOUT)
    }

    pub fn with_timeout(timeout: Duration) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(timeout)
                .build()
                .expect("Failed to build WebFetch HTTP client"),
        }
    }
    pub fn spec_value() -> ToolSpec {
        ToolSpec {
            name: "web_fetch".to_string(),
            description: "Fetch a webpage and extract its text content, stripping HTML tags."
                .to_string(),
            input_schema: serde_json::json!({ "type": "object", "properties": { "url": { "type": "string", "description": "URL to fetch" } }, "required": ["url"] }),
        }
    }
}

impl Default for WebFetchTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for WebFetchTool {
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
                error: Some("Missing 'url'".to_string()),
                token_usage: None,
            });
        }

        match self.client.get(url).send().await {
            Ok(resp) => {
                let content_type = resp
                    .headers()
                    .get("content-type")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                match read_body_limited(resp).await {
                    Ok(html) => {
                        let title = extract_title(&html);
                        let text = strip_html_tags(&html);
                        let chars = text.chars().count();

                        // Semantic snapshot: the wrapper's generic snapshot only
                        // keeps raw head+tail of the text below, which cannot say
                        // what page this was or how big it really is once the
                        // body has been spilled to disk.
                        let mut preamble = format!("URL: {url}\nChars: {chars}");
                        if !content_type.is_empty() {
                            preamble.push_str(&format!("\nContent-Type: {content_type}"));
                        }
                        if let Some(title) = title {
                            preamble.push_str(&format!("\nTitle: {title}"));
                        }

                        Ok(ToolResult {
                            content_parts: None,
                            ok: true,
                            content: format!("{preamble}\n\n{text}"),
                            error: None,
                            token_usage: None,
                        })
                    }
                    Err(e) => Ok(ToolResult {
                        content_parts: None,
                        ok: false,
                        content: String::new(),
                        error: Some(e),
                        token_usage: None,
                    }),
                }
            }
            Err(e) => Ok(ToolResult {
                content_parts: None,
                ok: false,
                content: String::new(),
                error: Some(format!("Fetch failed: {e}")),
                token_usage: None,
            }),
        }
    }
}

/// The page's `<title>`, for the semantic snapshot. Capped so a pathological
/// title cannot dominate the preamble.
fn extract_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let tag = lower.find("<title")?;
    let open_end = lower[tag..].find('>')? + tag + 1;
    let close = lower[open_end..].find("</title>")? + open_end;
    let title = html[open_end..close].trim();
    (!title.is_empty()).then(|| title.chars().take(200).collect())
}

fn strip_html_tags(html: &str) -> String {
    let mut result = String::new();
    let mut in_tag = false;
    // Tag name of the tag currently being read, accumulated char by char so a
    // `<script>` / `<style>` opener can be recognised — the body of either is
    // code (CSS / JS), never page text.
    let mut tag = String::new();
    let mut skip = false;
    for ch in html.chars() {
        match ch {
            '<' => {
                in_tag = true;
                tag.clear();
                if !result.is_empty() && !result.ends_with(' ') && !result.ends_with('\n') {
                    result.push(' ');
                }
            }
            '>' => {
                in_tag = false;
                let name = tag
                    .trim_start_matches('/')
                    .split(|c: char| c.is_whitespace() || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if name == "script" || name == "style" {
                    skip = !tag.starts_with('/');
                }
            }
            _ if in_tag => tag.push(ch),
            _ if skip => {}
            _ => result.push(ch),
        }
    }
    // Collapse whitespace
    let re = regex::Regex::new(r"\s+").unwrap();
    re.replace_all(&result, " ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_is_extracted_case_insensitively_and_capped() {
        assert_eq!(
            extract_title("<html><head><TITLE>Hello</TITLE></head>").as_deref(),
            Some("Hello")
        );
        // Nothing to show -> None, so the snapshot simply omits the line.
        assert_eq!(extract_title("<html>no title here</html>"), None);
        assert_eq!(extract_title("<title></title>"), None);
        assert_eq!(extract_title("<title>unterminated"), None);

        // A pathological title must not dominate the preamble.
        let long = format!("<title>{}</title>", "字".repeat(500));
        assert_eq!(extract_title(&long).unwrap().chars().count(), 200);
    }

    #[test]
    fn script_and_style_bodies_are_dropped_not_leaked() {
        // Regression: the old detector checked the *output* for a trailing
        // "<script", which could never be true (tags are stripped), so a page's
        // CSS and JS were returned as its text.
        let html = "<html><head><style>.a{color:red}</style><script>\
                    if(a<b){var s='</div>'}</script></head>\
                    <body><p>Hello</p><p>World</p></body></html>";
        let text = strip_html_tags(html);
        assert_eq!(text, "Hello World", "got: {text}");
    }

    #[test]
    fn multibyte_text_around_the_title_stays_valid() {
        // The `<title>` scan runs over an ASCII-lowercased copy of the html and
        // then slices the original by those indices; a 3-byte CJK lead char
        // immediately before the tag must not panic or shift the slice.
        let html = "<html><body>中文标题前缀<title>标题</title>尾部</body></html>";
        assert_eq!(extract_title(html).as_deref(), Some("标题"));
    }
}
