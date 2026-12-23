//! Answers to what programs ask the terminal they run in.
//!
//! A shell or editor can ask its terminal what it is (`CSI c`) or where the
//! cursor is (`CSI 6 n`), and some wait for the reply: fish and nushell hold
//! the prompt back until it comes, and so does Windows' own pseudo-terminal
//! before it shows anything. The shell pane is that terminal, so it answers.
//!
//! Replies are fixed text and numbers. Nothing the remote side sends is ever
//! echoed back, so a hostile program can't use a reply to type a command.

/// Collects replies while the emulator reads; the caller sends them on.
#[derive(Default)]
pub struct Answers(Vec<u8>);

/// More than any program needs from one read. Past it, questions go
/// unanswered rather than piling up.
const MOST: usize = 4096;

impl Answers {
    pub fn take(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.0)
    }

    fn say(&mut self, reply: &str) {
        if self.0.len() + reply.len() <= MOST {
            self.0.extend_from_slice(reply.as_bytes());
        }
    }
}

impl vt100::Callbacks for Answers {
    fn unhandled_csi(
        &mut self,
        screen: &mut vt100::Screen,
        i1: Option<u8>,
        i2: Option<u8>,
        params: &[&[u16]],
        c: char,
    ) {
        let first = params.first().and_then(|p| p.first()).copied().unwrap_or(0);
        match (i1, i2, c, first) {
            // What are you? A VT220 with colour.
            (None, None, 'c', 0) => self.say("\x1b[?62;22c"),
            // Which version? The one editors know as a plain embedded terminal.
            (Some(b'>'), None, 'c', 0) => self.say("\x1b[>0;100;0c"),
            // Are you well?
            (None, None, 'n', 5) => self.say("\x1b[0n"),
            // Where's the cursor? Counted from 1. After a full line it rests
            // past the last column, which other terminals report as the last.
            (None | Some(b'?'), None, 'n', 6) => {
                let (row, col) = screen.cursor_position();
                let col = col.saturating_add(1).min(screen.size().1.get());
                let mark = if i1.is_some() { "?" } else { "" };
                self.say(&format!("\x1b[{mark}{};{col}R", row.saturating_add(1)));
            }
            // Do you know this mode? No.
            (Some(b'?'), Some(b'$'), 'p', mode) => self.say(&format!("\x1b[?{mode};0$y")),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::session::emulator;

    fn ask(bytes: &[u8]) -> String {
        let mut p = emulator(5, 20);
        p.process(bytes);
        String::from_utf8(p.callbacks_mut().take()).unwrap()
    }

    #[test]
    fn answers_what_programs_ask() {
        assert_eq!(ask(b"\x1b[c"), "\x1b[?62;22c");
        assert_eq!(ask(b"\x1b[0c\x1b[>c"), "\x1b[?62;22c\x1b[>0;100;0c");
        assert_eq!(ask(b"\x1b[5n"), "\x1b[0n");
        assert_eq!(ask(b"\x1b[6n"), "\x1b[1;1R");
        assert_eq!(ask(b"one\r\ntwo\x1b[6n"), "\x1b[2;4R");
        assert_eq!(ask(b"two\x1b[?6n"), "\x1b[?1;4R");
        assert_eq!(ask(b"\x1b[?2026$p"), "\x1b[?2026;0$y");
        // A full line leaves the cursor on the last column.
        assert_eq!(ask(b"01234567890123456789\x1b[6n"), "\x1b[1;20R");
    }

    #[test]
    fn stays_quiet_otherwise() {
        assert_eq!(ask(b"hello \x1b[31mred\x1b[0m\x1b[2J\x1b[?25l"), "");
        // A reply bounced back by the other side isn't a question.
        assert_eq!(ask(b"\x1b[?62;22c\x1b[0n\x1b[1;1R"), "");
    }

    #[test]
    fn a_flood_of_questions_is_capped() {
        assert!(ask(&b"\x1b[6n".repeat(100_000)).len() <= super::MOST);
    }
}
