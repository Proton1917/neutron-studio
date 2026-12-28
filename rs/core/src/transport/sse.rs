//! Incremental SSE framing, adapted from native/sse-stream without the Node binding.
use super::TransportError;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
}

impl SseFrame {
    pub(crate) fn is_terminal(&self) -> bool {
        self.data.trim() == "[DONE]"
            || matches!(
                self.event.as_deref(),
                Some(
                    "message_stop"
                        | "response.completed"
                        | "response.incomplete"
                        | "response.failed"
                        | "error"
                )
            )
    }
}

// Bound one unfinished event from an untrusted endpoint, not the size of a generation.
pub(super) const MAX_FRAME_BYTES: usize = 32 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct SseDecoder {
    line: Vec<u8>,
    data: String,
    event: Option<String>,
    started: bool,
    after_cr: bool,
}

impl SseDecoder {
    pub fn feed(&mut self, byte: u8) -> Result<Option<SseFrame>, TransportError> {
        if std::mem::take(&mut self.after_cr) && byte == b'\n' {
            return Ok(None);
        }
        if byte != b'\n' && byte != b'\r' {
            if self.line.len() + self.data.len() >= MAX_FRAME_BYTES {
                return Err(TransportError::FrameTooLarge);
            }
            self.line.push(byte);
            return Ok(None);
        }

        self.after_cr = byte == b'\r';
        let mut line = std::str::from_utf8(&self.line).map_err(|_| TransportError::Encoding)?;
        if !self.started {
            self.started = true;
            line = line.strip_prefix('\u{feff}').unwrap_or(line);
        }
        let mut frame = None;
        if line.is_empty() {
            let event = self.event.take();
            if self.data.pop().is_some() {
                frame = Some(SseFrame {
                    event,
                    data: std::mem::take(&mut self.data),
                });
            }
        } else {
            let (field, value) = line.split_once(':').unwrap_or((line, ""));
            let value = value.strip_prefix(' ').unwrap_or(value);
            match field {
                "event" => self.event = Some(value.to_owned()),
                "data" => {
                    self.data.push_str(value);
                    self.data.push('\n');
                }
                _ => {}
            }
        }
        self.line.clear();
        Ok(frame)
    }

    // A partial JSON payload can still parse. Never pass an uncommitted event to tool dispatch.
    pub fn finish(self) -> Result<(), TransportError> {
        if !self.line.is_empty() || !self.data.is_empty() || self.event.is_some() {
            Err(TransportError::IncompleteFrame)
        } else {
            Ok(())
        }
    }
}
