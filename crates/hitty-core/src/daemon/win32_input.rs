/// Streaming scanner for DEC private mode 9001 (`CSI ? 9001 h/l`).
///
/// ConPTY emits the request in the first handshake, sometimes packed with
/// other modes (`CSI ? 1004;9001 h`), and a snapshot replay can split the
/// sequence across chunks. The scanner is the latch the key encoder reads.
#[derive(Default)]
pub struct Win32InputModeScanner {
    state: State,
    /// Bytes after CSI `[`, not including `[`.
    csi: Vec<u8>,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum State {
    #[default]
    Text,
    Esc,
    Csi,
    Osc,
    OscEsc,
}

const MAX_CSI: usize = 64;

impl Win32InputModeScanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8], mut on_mode: impl FnMut(bool)) {
        if self.state == State::Text && !bytes.contains(&0x1b) {
            return;
        }
        for &b in bytes {
            match self.state {
                State::Text => {
                    if b == 0x1b {
                        self.state = State::Esc;
                    }
                }
                State::Esc => {
                    self.state = match b {
                        b'[' => {
                            self.csi.clear();
                            State::Csi
                        }
                        b']' => State::Osc,
                        _ => State::Text,
                    };
                }
                State::Csi => {
                    if (0x40..=0x7e).contains(&b) {
                        if matches!(b, b'h' | b'l') && csi_decset_contains_9001(&self.csi) {
                            on_mode(b == b'h');
                        }
                        self.state = State::Text;
                    } else if self.csi.len() < MAX_CSI {
                        self.csi.push(b);
                    } else {
                        self.state = State::Text;
                    }
                }
                State::Osc => {
                    if b == 0x07 {
                        self.state = State::Text;
                    } else if b == 0x1b {
                        self.state = State::OscEsc;
                    }
                }
                State::OscEsc => {
                    self.state = if b == b'\\' { State::Text } else { State::Osc };
                }
            }
        }
    }
}

fn csi_decset_contains_9001(params: &[u8]) -> bool {
    let Some(rest) = params.strip_prefix(b"?") else {
        return false;
    };
    rest.split(|&b| b == b';').any(|p| p == b"9001")
}

#[cfg(test)]
mod tests {
    use super::{Win32InputModeScanner, csi_decset_contains_9001};

    fn modes(bytes: &[u8]) -> Vec<bool> {
        let mut got = Vec::new();
        Win32InputModeScanner::new().feed(bytes, |on| got.push(on));
        got
    }

    #[test]
    fn latches_on_the_conpty_handshake() {
        assert_eq!(modes(b"\x1b[?9001h"), [true]);
        assert_eq!(modes(b"\x1b[?9001l"), [false]);
        assert_eq!(modes(b"\x1b[?1004h\x1b[?9001h"), [true]);
        assert_eq!(modes(b"\x1b[?1004;9001h"), [true]);
        assert_eq!(modes(b"\x1b[?9001;1004h"), [true]);
        assert_eq!(modes(b"\x1b[?1004l"), Vec::<bool>::new());
        assert_eq!(modes(b"\x1b[9001h"), Vec::<bool>::new(), "SM is not DECSET");
    }

    #[test]
    fn survives_a_split_sequence() {
        let mut s = Win32InputModeScanner::new();
        let mut got = Vec::new();
        s.feed(b"\x1b[?90", |on| got.push(on));
        s.feed(b"01h", |on| got.push(on));
        assert_eq!(got, [true]);
    }

    #[test]
    fn ignores_osc_payloads_that_happen_to_contain_the_digits() {
        assert!(modes(b"\x1b]0;9001h\x07").is_empty());
        assert_eq!(modes(b"\x1b]0;x\x1b\\\x1b[?9001h"), [true]);
    }

    #[test]
    fn decset_param_split_requires_the_question_mark() {
        assert!(csi_decset_contains_9001(b"?9001"));
        assert!(csi_decset_contains_9001(b"?1004;9001"));
        assert!(!csi_decset_contains_9001(b"9001"));
        assert!(!csi_decset_contains_9001(b"?1004"));
    }
}
