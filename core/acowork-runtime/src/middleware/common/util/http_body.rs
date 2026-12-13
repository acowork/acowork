//! Bounded HTTP response bodies.
//!
//! `reqwest::Response::text()` buffers the entire body before any size check
//! can run, so a streaming multi-GB response exhausts memory long before a
//! tool-level truncation ever sees it. Both body-reading tools (`http_request`,
//! `web_fetch`) read through [`read_body_limited`] so the ceiling is one
//! constant, not one per tool.

/// Hard ceiling on a downloaded body.
///
/// Generous on purpose: the output wrapper downstream only keeps a 16 KB
/// snapshot, but a body that never fits in memory cannot be spilled either.
pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Read a response body, refusing anything above [`MAX_RESPONSE_BYTES`].
///
/// The declared `Content-Length` is checked first (cheap refusal, nothing
/// downloaded), then the stream is counted as it arrives so a chunked or
/// lying response is still bounded. Non-UTF-8 bytes are replaced, not
/// rejected: a mislabelled charset should not fail the call.
pub async fn read_body_limited(mut resp: reqwest::Response) -> Result<String, String> {
    if let Some(len) = resp.content_length()
        && len as usize > MAX_RESPONSE_BYTES
    {
        return Err(format!(
            "response body is {len} bytes, above the {MAX_RESPONSE_BYTES}-byte limit; \
             request a narrower range or a paginated endpoint"
        ));
    }

    let mut buf: Vec<u8> = Vec::new();
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if buf.len() + chunk.len() > MAX_RESPONSE_BYTES {
                    return Err(format!(
                        "response body exceeded the {MAX_RESPONSE_BYTES}-byte limit while \
                         streaming; request a narrower range or a paginated endpoint"
                    ));
                }
                buf.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => return Err(format!("Failed to read response body: {e}")),
        }
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ceiling_is_large_enough_to_be_useful() {
        // Must comfortably exceed the 16 KB spill snapshot, otherwise every
        // spilled body would already have been refused at read time.
        let limit = MAX_RESPONSE_BYTES;
        assert!(limit > 16 * 1024);
    }
}
