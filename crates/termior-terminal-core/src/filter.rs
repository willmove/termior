//! Reader-thread OSC interception. Recognized Termior OSC sequences are emitted as structured
//! events and removed before bytes reach the VTE grid.

use crate::osc::{OscEvent, OscParser};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FilteredOutput {
    pub visible: Vec<u8>,
    pub events: Vec<OscEvent>,
    /// `events[i]` 发生在 `visible[..event_offsets[i]]` 之后；用于把命令边界精确
    /// 对齐到输出字节，而不是整批次（FR-ATERM-05）。
    pub event_offsets: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    Osc,
    OscEscape,
}

#[derive(Debug)]
pub struct OscStreamFilter {
    state: State,
    sequence: Vec<u8>,
    parser: OscParser,
}

impl Default for OscStreamFilter {
    fn default() -> Self {
        Self {
            state: State::Ground,
            sequence: Vec::new(),
            parser: OscParser::new(),
        }
    }
}

impl OscStreamFilter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, input: &[u8]) -> FilteredOutput {
        let mut output = FilteredOutput {
            visible: Vec::with_capacity(input.len()),
            ..FilteredOutput::default()
        };
        let mut rest = input;
        while !rest.is_empty() {
            // Bypass the state machine for contiguous bytes outside escape
            // sequences. Offsets are still measured in the visible stream.
            if self.state == State::Ground {
                let end = memchr::memchr(0x1b, rest).unwrap_or(rest.len());
                output.visible.extend_from_slice(&rest[..end]);
                rest = &rest[end..];
                if rest.is_empty() {
                    break;
                }
            }
            let byte = rest[0];
            rest = &rest[1..];
            match self.state {
                State::Ground => self.state = State::Escape,
                State::Escape if byte == b']' => {
                    self.sequence.clear();
                    self.sequence.extend_from_slice(b"\x1b]");
                    self.state = State::Osc;
                }
                State::Escape => {
                    output.visible.push(0x1b);
                    output.visible.push(byte);
                    self.state = State::Ground;
                }
                State::Osc if byte == 0x07 => {
                    self.sequence.push(byte);
                    self.finish_sequence(&mut output);
                }
                State::Osc if byte == 0x1b => {
                    self.sequence.push(byte);
                    self.state = State::OscEscape;
                }
                State::Osc => {
                    self.sequence.push(byte);
                    if self.sequence.len() > 64 * 1024 {
                        output.visible.append(&mut self.sequence);
                        self.state = State::Ground;
                    }
                }
                State::OscEscape if byte == b'\\' => {
                    self.sequence.push(byte);
                    self.finish_sequence(&mut output);
                }
                State::OscEscape => {
                    self.sequence.push(byte);
                    self.state = State::Osc;
                }
            }
        }
        output
    }

    fn finish_sequence(&mut self, output: &mut FilteredOutput) {
        let events = self.parser.feed(&self.sequence);
        if events.is_empty() {
            output.visible.append(&mut self.sequence);
        } else {
            output
                .event_offsets
                .extend(std::iter::repeat_n(output.visible.len(), events.len()));
            output.events.extend(events);
            self.sequence.clear();
        }
        self.state = State::Ground;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::osc::{AgentState, PromptMark};

    #[test]
    fn strips_recognized_osc_but_preserves_surrounding_bytes() {
        let mut filter = OscStreamFilter::new();
        let out = filter.feed(b"before\x1b]7;file:///work\x07after");
        assert_eq!(out.visible, b"beforeafter");
        assert!(matches!(out.events.as_slice(), [OscEvent::Cwd { path, .. }] if path == "/work"));
    }

    #[test]
    fn preserves_unrelated_title_osc_for_vte() {
        let mut filter = OscStreamFilter::new();
        let input = b"\x1b]0;title\x07";
        assert_eq!(filter.feed(input).visible, input);
    }

    #[test]
    fn handles_split_sequence_and_st_terminator() {
        let mut filter = OscStreamFilter::new();
        assert_eq!(filter.feed(b"x\x1b]133;").visible, b"x");
        let out = filter.feed(b"A\x1b\\y");
        assert_eq!(out.visible, b"y");
        assert_eq!(out.events, vec![OscEvent::Prompt(PromptMark::PromptStart)]);
    }

    #[test]
    fn event_offsets_point_into_visible_bytes() {
        let mut filter = OscStreamFilter::new();
        let out = filter.feed(b"$ \x1b]133;C;make\x07building\n\x1b]133;D;2\x07$ ");
        assert_eq!(out.visible, b"$ building\n$ ");
        assert_eq!(out.event_offsets, vec![2, 11]);
        assert_eq!(out.events.len(), out.event_offsets.len());
    }

    #[test]
    fn arbitrary_read_boundaries_preserve_visible_bytes_and_offsets() {
        let bytes =
            b"x\x1b[32mtext\x1b[0m\x1b]133;C;make\x07mid\x1b]0;title\x1b\\z\x1b]133;D;0\x1b\\end";
        let expected = OscStreamFilter::new().feed(bytes);
        for split in 0..=bytes.len() {
            let mut filter = OscStreamFilter::new();
            let mut left = filter.feed(&bytes[..split]);
            let right = filter.feed(&bytes[split..]);
            let offset = left.visible.len();
            left.visible.extend(right.visible);
            left.events.extend(right.events);
            left.event_offsets
                .extend(right.event_offsets.into_iter().map(|i| i + offset));
            assert_eq!(left, expected, "split={split}");
        }
    }

    #[test]
    fn explicit_agent_event_only() {
        let mut filter = OscStreamFilter::new();
        let out = filter.feed(b"noise\x1b]777;notify;Termior;working\x07");
        assert_eq!(out.visible, b"noise");
        assert_eq!(out.events, vec![OscEvent::AgentEvent(AgentState::Working)]);
    }
}
