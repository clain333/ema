//! A small, strict Server-Sent Events decoder.

/// Maximum accepted length of a single line.
pub const MAX_LINE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Default)]
pub struct SseDecoder {
    buf: Vec<u8>,
    data: String,
    saw_field: bool,
}

impl SseDecoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed raw bytes; returns every complete event payload.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<String>, String> {
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        loop {
            let Some(pos) = self.buf.iter().position(|b| *b == b'\n') else {
                if self.buf.len() > MAX_LINE_BYTES {
                    return Err(format!(
                        "SSE line exceeds {MAX_LINE_BYTES} bytes without a newline"
                    ));
                }
                break;
            };
            let mut line: Vec<u8> = self.buf.drain(..=pos).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.len() > MAX_LINE_BYTES {
                return Err(format!("SSE line exceeds {MAX_LINE_BYTES} bytes"));
            }
            let line = String::from_utf8_lossy(&line).into_owned();
            if line.is_empty() {
                if self.saw_field {
                    out.push(std::mem::take(&mut self.data));
                    self.saw_field = false;
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
                None => (line.as_str(), ""),
            };
            if field == "data" {
                if !self.data.is_empty() {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.saw_field = true;
            }
        }
        Ok(out)
    }

    /// Flush a trailing event that was not followed by a blank line.
    pub fn finish(&mut self) -> Option<String> {
        if self.saw_field {
            self.saw_field = false;
            Some(std::mem::take(&mut self.data))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_events() {
        let mut d = SseDecoder::new();
        assert!(d.push(b": ping\n\n").unwrap().is_empty());
        let ev = d.push(b"data: {\"a\":1}\n\ndata: [DONE]\n\n").unwrap();
        assert_eq!(ev, vec!["{\"a\":1}".to_string(), "[DONE]".to_string()]);
    }

    #[test]
    fn handles_crlf_and_split_chunks() {
        let mut d = SseDecoder::new();
        assert!(d.push(b"data: he").unwrap().is_empty());
        let ev = d.push(b"llo\r\n\r\n").unwrap();
        assert_eq!(ev, vec!["hello".to_string()]);
    }

    #[test]
    fn joins_multiline_data() {
        let mut d = SseDecoder::new();
        let ev = d.push(b"data: a\ndata: b\n\n").unwrap();
        assert_eq!(ev, vec!["a\nb".to_string()]);
    }

    #[test]
    fn rejects_overlong_lines() {
        let mut d = SseDecoder::new();
        let big = vec![b'x'; MAX_LINE_BYTES + 1];
        assert!(d.push(&big).is_err());
    }
}
