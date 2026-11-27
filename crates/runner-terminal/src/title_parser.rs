//! OSC 0/2 and RIS (`ESC c`) title stream parser.
//! Keeps VT sequence parsing inside `runner-terminal` so callers such as
//! runtime title classifiers never depend on any VT engine directly.

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum TitleEvent {
    Set(String),
    Reset,
}

#[derive(Clone, Copy, Default)]
enum State {
    #[default]
    Ground,
    Escape,
    EscapeIntermediate,
    Osc,
    OscEscape,
    String,
    StringEscape,
}

#[derive(Default)]
pub struct TitleParser {
    state: State,
    osc: Vec<u8>,
}

impl TitleParser {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn advance(&mut self, bytes: &[u8]) -> Vec<TitleEvent> {
        let mut events = Vec::new();
        for &byte in bytes {
            match self.state {
                State::Ground => {
                    if byte == 0x1b {
                        self.state = State::Escape;
                    }
                }
                State::Escape => match byte {
                    b']' => {
                        self.osc.clear();
                        self.state = State::Osc;
                    }
                    b'P' | b'X' | b'^' | b'_' => {
                        self.state = State::String;
                    }
                    b'c' => {
                        events.push(TitleEvent::Reset);
                        self.state = State::Ground;
                    }
                    0x20..=0x2f => {
                        self.state = State::EscapeIntermediate;
                    }
                    0x1b => {
                        self.state = State::Escape;
                    }
                    _ => {
                        self.state = State::Ground;
                    }
                },
                State::EscapeIntermediate => match byte {
                    0x20..=0x2f => {}
                    0x1b => self.state = State::Escape,
                    _ => self.state = State::Ground,
                },
                State::Osc => match byte {
                    0x07 => {
                        self.finish_osc(&mut events);
                        self.state = State::Ground;
                    }
                    0x1b => {
                        self.state = State::OscEscape;
                    }
                    0x18 | 0x1a => {
                        self.osc.clear();
                        self.state = State::Ground;
                    }
                    _ => {
                        // Ignore C0 controls inside OSC matching VT100 osc_string.
                        if byte >= 0x20 {
                            self.osc.push(byte);
                        }
                    }
                },
                State::OscEscape => match byte {
                    b'\\' => {
                        self.finish_osc(&mut events);
                        self.state = State::Ground;
                    }
                    b']' => {
                        self.osc.clear();
                        self.state = State::Osc;
                    }
                    b'P' | b'X' | b'^' | b'_' => {
                        self.osc.clear();
                        self.state = State::String;
                    }
                    b'c' => {
                        self.osc.clear();
                        events.push(TitleEvent::Reset);
                        self.state = State::Ground;
                    }
                    0x1b => {
                        self.osc.clear();
                        self.state = State::Escape;
                    }
                    0x20..=0x2f => {
                        self.osc.clear();
                        self.state = State::EscapeIntermediate;
                    }
                    _ => {
                        self.osc.clear();
                        self.state = State::Ground;
                    }
                },
                State::String => match byte {
                    0x1b => self.state = State::StringEscape,
                    0x18 | 0x1a => self.state = State::Ground,
                    _ => {}
                },
                State::StringEscape => match byte {
                    b'\\' => self.state = State::Ground,
                    0x1b => self.state = State::StringEscape,
                    _ => self.state = State::String,
                },
            }
        }
        events
    }

    fn finish_osc(&mut self, events: &mut Vec<TitleEvent>) {
        let Some(semi) = self.osc.iter().position(|&b| b == b';') else {
            self.osc.clear();
            return;
        };
        let selector = &self.osc[..semi];
        if selector == b"0" || selector == b"2" {
            let payload = &self.osc[semi + 1..];
            match std::str::from_utf8(payload) {
                Ok(title) if !title.is_empty() => events.push(TitleEvent::Set(title.to_owned())),
                _ => events.push(TitleEvent::Reset),
            }
        }
        self.osc.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{TitleEvent, TitleParser};

    #[test]
    fn parses_osc0_osc2_bel_st_and_preserves_semicolons() {
        let mut parser = TitleParser::new();
        assert_eq!(
            parser.advance(b"\x1b]0;project; branch\x07"),
            vec![TitleEvent::Set("project; branch".into())]
        );
        assert_eq!(
            parser.advance(b"\x1b]2;another;title\x1b\\"),
            vec![TitleEvent::Set("another;title".into())]
        );
        assert_eq!(parser.advance(b"\x1b]7;file:///tmp\x07"), Vec::new());
    }

    #[test]
    fn parses_split_osc_across_every_byte_boundary() {
        let sequence = b"\x1b]0;\xe2\xa0\x99 project; branch\x07";
        for split in 1..sequence.len() {
            let mut parser = TitleParser::new();
            assert_eq!(
                parser.advance(&sequence[..split]),
                Vec::new(),
                "split {split}"
            );
            assert_eq!(
                parser.advance(&sequence[split..]),
                vec![TitleEvent::Set("⠙ project; branch".into())],
                "split {split}"
            );
        }
    }

    #[test]
    fn empty_invalid_utf8_and_ris_emit_reset() {
        let mut parser = TitleParser::new();
        assert_eq!(parser.advance(b"\x1b]0;\x07"), vec![TitleEvent::Reset]);
        assert_eq!(
            parser.advance(b"\x1b]2;\xff\xfe\x07"),
            vec![TitleEvent::Reset]
        );
        assert_eq!(parser.advance(b"\x1bc"), vec![TitleEvent::Reset]);
    }
}
