//! Incremental Server-Sent Events decoding.
//!
//! Bytes are buffered until a complete line arrives, so a multi-byte UTF-8
//! character split across two socket reads is never decoded on its own. Only a
//! complete event block (`data:` lines followed by a blank line) is emitted.

use crate::llm::error::{LlmError, Origin};

/// An unfinished line larger than this is a protocol violation, not a token.
const MAX_PENDING_BYTES: usize = 1024 * 1024;

pub(crate) struct SseDecoder {
    pending: Vec<u8>,
    data_lines: Vec<String>,
}

impl SseDecoder {
    pub(crate) fn new() -> Self {
        Self {
            pending: Vec::new(),
            data_lines: Vec::new(),
        }
    }

    /// Feed raw bytes from the socket. Returns every event block completed by
    /// this chunk as its joined `data` payload, in order.
    pub(crate) fn feed(&mut self, bytes: &[u8]) -> Result<Vec<String>, LlmError> {
        self.pending.extend_from_slice(bytes);
        let mut events = Vec::new();
        let mut consumed = 0usize;
        loop {
            let Some(offset) = self.pending[consumed..]
                .iter()
                .position(|byte| *byte == b'\n')
            else {
                break;
            };
            let line_end = consumed + offset;
            let mut line = &self.pending[consumed..line_end];
            if line.last() == Some(&b'\r') {
                line = &line[..line.len() - 1];
            }
            consumed = line_end + 1;
            if line.is_empty() {
                if !self.data_lines.is_empty() {
                    events.push(self.data_lines.join("\n"));
                    self.data_lines.clear();
                }
                continue;
            }
            let text = std::str::from_utf8(line).map_err(|_| LlmError::Protocol {
                origin: Origin::Local,
                reason: "event stream is not UTF-8",
            })?;
            if let Some(rest) = text.strip_prefix("data:") {
                let value = rest.strip_prefix(' ').unwrap_or(rest);
                self.data_lines.push(value.to_owned());
            }
        }
        if consumed > 0 {
            self.pending.drain(..consumed);
        }
        if self.pending.len() > MAX_PENDING_BYTES {
            return Err(LlmError::Protocol {
                origin: Origin::Local,
                reason: "event stream line is too large",
            });
        }
        Ok(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_events_across_reads() {
        let mut decoder = SseDecoder::new();
        assert!(decoder.feed(b"data: {\"a\":").unwrap().is_empty());
        let events = decoder.feed(b"1}\n\ndata: [DONE]\n\n").unwrap();
        assert_eq!(events, vec!["{\"a\":1}".to_owned(), "[DONE]".to_owned()]);
    }

    #[test]
    fn keeps_a_split_multibyte_character_intact() {
        let mut decoder = SseDecoder::new();
        let event = "data: 你好\n\n".as_bytes();
        // Split inside the three-byte character, after the first byte.
        let split = 7;
        assert!(decoder.feed(&event[..split]).unwrap().is_empty());
        let events = decoder.feed(&event[split..]).unwrap();
        assert_eq!(events, vec!["你好".to_owned()]);
    }

    #[test]
    fn joins_multiline_data_without_the_cr() {
        let mut decoder = SseDecoder::new();
        let events = decoder.feed(b"data: a\r\ndata: b\r\n\r\n").unwrap();
        assert_eq!(events, vec!["a\nb".to_owned()]);
    }

    #[test]
    fn rejects_invalid_utf8_lines() {
        let mut decoder = SseDecoder::new();
        assert!(matches!(
            decoder.feed(b"data: \xff\n\n"),
            Err(LlmError::Protocol { .. })
        ));
    }
}
