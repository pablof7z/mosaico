//! Single mutex-guarded owner of PTY master stdin writes and human input-floor
//! arbitration.
//!
//! Attached human stdin (`write_client_bytes`) and programmatic wakeups
//! (`try_inject`) serialize through one `PtyInput` lock. While a human is
//! composing or recently active, `try_inject` defers instead of splicing into
//! the TUI's composer buffer; after `DIRTY_COMPOSER_CEILING` of silence on a
//! dirty draft, injection proceeds anyway so abandoned drafts do not starve
//! wakeups indefinitely.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Short settle window after human edit/cancel/submit activity so an injection
/// does not fire milliseconds after a Backspace or Ctrl-C.
const INPUT_QUIESCENCE: Duration = Duration::from_secs(3);

/// Maximum time a dirty, idle composer defers wake injections before we inject
/// anyway.
const DIRTY_COMPOSER_CEILING: Duration = Duration::from_secs(60);

/// Default deferral retry hint while the human is actively composing.
const COMPOSING_RETRY_MS: u64 = 2_000;

/// Delay between bracketed paste payload and trailing `\r` submit, held
/// atomically under the `PtyInput` lock so human keystrokes cannot splice in.
const SUBMIT_DELAY: Duration = Duration::from_millis(200);

#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum InjectWireResponse {
    Injected,
    Deferred {
        reason: InjectDeferReason,
        retry_after_ms: u64,
    },
    Error {
        detail: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum InjectDeferReason {
    HumanComposing,
    HumanRecentlyActive,
}

pub(super) struct PtyInput(Mutex<PtyInputInner>);

struct PtyInputInner {
    writer: Box<dyn Write + Send>,
    floor: InputFloor,
}

impl PtyInput {
    pub(super) fn new(writer: Box<dyn Write + Send>) -> Arc<Self> {
        Arc::new(Self(Mutex::new(PtyInputInner {
            writer,
            floor: InputFloor::default(),
        })))
    }

    /// Observe attached-client stdin bytes and forward them to the PTY master
    /// under the same lock that guards programmatic injections.
    pub(super) fn write_client_bytes(&self, bytes: &[u8], now: Instant) -> std::io::Result<()> {
        let mut inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        inner.floor.observe_client_bytes(bytes, now);
        inner.writer.write_all(bytes)?;
        inner.writer.flush()
    }

    /// Atomically check the input floor and, if clear, write `payload` (and
    /// optional `\r` after `SUBMIT_DELAY`) without releasing the stdin lock.
    pub(super) fn try_inject(
        &self,
        payload: &[u8],
        submit: bool,
        now: Instant,
    ) -> InjectWireResponse {
        let mut inner = self.0.lock().unwrap_or_else(|poison| poison.into_inner());
        if let Err((reason, retry_after_ms)) = inner.floor.check_available(now) {
            return InjectWireResponse::Deferred {
                reason,
                retry_after_ms,
            };
        }
        if let Err(error) = inner
            .writer
            .write_all(payload)
            .and_then(|_| inner.writer.flush())
        {
            return InjectWireResponse::Error {
                detail: format!("writing PTY inject payload: {error}"),
            };
        }
        if submit {
            std::thread::sleep(SUBMIT_DELAY);
            if let Err(error) = inner
                .writer
                .write_all(b"\r")
                .and_then(|_| inner.writer.flush())
            {
                return InjectWireResponse::Error {
                    detail: format!("writing PTY inject submit: {error}"),
                };
            }
        }
        InjectWireResponse::Injected
    }
}

#[derive(Debug, Default)]
struct InputFloor {
    composer_dirty: bool,
    estimated_draft_len: usize,
    last_activity_at: Option<Instant>,
    in_bracketed_paste: bool,
    parser: VtInputParser,
}

impl InputFloor {
    fn check_available(&mut self, now: Instant) -> Result<(), (InjectDeferReason, u64)> {
        if self.composer_dirty {
            let elapsed = self
                .last_activity_at
                .map(|at| now.saturating_duration_since(at))
                .unwrap_or(Duration::ZERO);
            if elapsed >= DIRTY_COMPOSER_CEILING {
                // Abandoned draft ceiling reached: clear and allow injection.
                self.composer_dirty = false;
                self.estimated_draft_len = 0;
                return Ok(());
            }
            let remaining_ms = DIRTY_COMPOSER_CEILING
                .saturating_sub(elapsed)
                .as_millis()
                .min(u128::from(COMPOSING_RETRY_MS)) as u64;
            return Err((InjectDeferReason::HumanComposing, remaining_ms.max(250)));
        }

        if let Some(at) = self.last_activity_at {
            let elapsed = now.saturating_duration_since(at);
            if elapsed < INPUT_QUIESCENCE {
                let remaining_ms = INPUT_QUIESCENCE
                    .saturating_sub(elapsed)
                    .as_millis()
                    .min(u128::from(u64::MAX)) as u64;
                return Err((
                    InjectDeferReason::HumanRecentlyActive,
                    remaining_ms.max(250),
                ));
            }
        }

        Ok(())
    }

    fn observe_client_bytes(&mut self, bytes: &[u8], now: Instant) {
        for &byte in bytes {
            let token = self.parser.feed(byte);
            self.apply_token(token, now);
        }
    }

    fn apply_token(&mut self, token: InputToken, now: Instant) {
        match token {
            InputToken::None | InputToken::TerminalNoise => {}
            InputToken::BracketedPasteStart => {
                self.in_bracketed_paste = true;
                self.last_activity_at = Some(now);
            }
            InputToken::BracketedPasteEnd => {
                self.in_bracketed_paste = false;
                self.last_activity_at = Some(now);
            }
            InputToken::Compose => {
                self.composer_dirty = true;
                self.estimated_draft_len = self.estimated_draft_len.saturating_add(1);
                self.last_activity_at = Some(now);
            }
            InputToken::Navigation => {
                if self.composer_dirty {
                    self.last_activity_at = Some(now);
                }
            }
            InputToken::Backspace => {
                self.last_activity_at = Some(now);
                self.estimated_draft_len = self.estimated_draft_len.saturating_sub(1);
                if self.estimated_draft_len == 0 {
                    self.composer_dirty = false;
                }
            }
            InputToken::ClearLine => {
                self.composer_dirty = false;
                self.estimated_draft_len = 0;
                self.last_activity_at = Some(now);
            }
            InputToken::Submit => {
                if self.in_bracketed_paste {
                    self.composer_dirty = true;
                    self.estimated_draft_len = self.estimated_draft_len.saturating_add(1);
                } else {
                    self.composer_dirty = false;
                    self.estimated_draft_len = 0;
                }
                self.last_activity_at = Some(now);
            }
            InputToken::OtherControl => {
                if self.composer_dirty {
                    self.last_activity_at = Some(now);
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InputToken {
    None,
    TerminalNoise,
    BracketedPasteStart,
    BracketedPasteEnd,
    Compose,
    Navigation,
    Backspace,
    ClearLine,
    Submit,
    OtherControl,
}

#[derive(Debug, Default)]
enum VtInputState {
    #[default]
    Ground,
    Escape,
    Csi {
        params: Vec<u8>,
    },
    Osc {
        saw_esc: bool,
    },
    Ss3,
    X10Mouse {
        remaining: u8,
    },
}

#[derive(Debug, Default)]
struct VtInputParser {
    state: VtInputState,
}

impl VtInputParser {
    fn feed(&mut self, byte: u8) -> InputToken {
        match &mut self.state {
            VtInputState::Ground => match byte {
                0x1b => {
                    self.state = VtInputState::Escape;
                    InputToken::None
                }
                b'\r' | b'\n' => InputToken::Submit,
                0x7f | 0x08 => InputToken::Backspace,
                0x03 | 0x04 | 0x15 => InputToken::ClearLine, // Ctrl-C, Ctrl-D, Ctrl-U
                0x20..=0x7e => InputToken::Compose,
                0x80..=0xbf => InputToken::None, // UTF-8 continuation byte (lead already counted)
                0xc0..=0xff => InputToken::Compose, // UTF-8 lead byte
                _ => InputToken::OtherControl,
            },
            VtInputState::Escape => match byte {
                b'[' => {
                    self.state = VtInputState::Csi {
                        params: Vec::with_capacity(16),
                    };
                    InputToken::None
                }
                b']' => {
                    self.state = VtInputState::Osc { saw_esc: false };
                    InputToken::None
                }
                b'O' => {
                    self.state = VtInputState::Ss3;
                    InputToken::None
                }
                // ESC + Enter (Alt+Enter): newline inside composer, not submit.
                b'\r' | b'\n' => {
                    self.state = VtInputState::Ground;
                    InputToken::Compose
                }
                _ => {
                    self.state = VtInputState::Ground;
                    InputToken::OtherControl
                }
            },
            VtInputState::Csi { params } => {
                if (0x40..=0x7e).contains(&byte) {
                    let params = std::mem::take(params);
                    self.state = VtInputState::Ground;
                    if byte == b'M' && params.is_empty() {
                        // X10 mouse report: ESC [ M followed by 3 raw bytes.
                        self.state = VtInputState::X10Mouse { remaining: 3 };
                        return InputToken::None;
                    }
                    classify_csi(&params, byte)
                } else {
                    if params.len() < 64 {
                        params.push(byte);
                    }
                    InputToken::None
                }
            }
            VtInputState::Osc { saw_esc } => {
                if byte == 0x07 || (*saw_esc && byte == b'\\') {
                    self.state = VtInputState::Ground;
                    InputToken::TerminalNoise
                } else {
                    *saw_esc = byte == 0x1b;
                    InputToken::None
                }
            }
            VtInputState::Ss3 => {
                self.state = VtInputState::Ground;
                match byte {
                    b'A'..=b'D' | b'F' | b'H' => InputToken::Navigation,
                    _ => InputToken::TerminalNoise,
                }
            }
            VtInputState::X10Mouse { remaining } => {
                *remaining = remaining.saturating_sub(1);
                if *remaining == 0 {
                    self.state = VtInputState::Ground;
                    InputToken::TerminalNoise
                } else {
                    InputToken::None
                }
            }
        }
    }
}

fn classify_csi(params: &[u8], final_byte: u8) -> InputToken {
    match final_byte {
        // Focus in/out (ESC[I, ESC[O)
        b'I' | b'O' if params.is_empty() => InputToken::TerminalNoise,
        // SGR mouse reports (ESC[<...M / ESC[<...m)
        b'M' | b'm' if params.starts_with(b"<") => InputToken::TerminalNoise,
        // Device Attributes (DA1/DA2) & Cursor Position Report (CPR) replies
        b'c' if params.starts_with(b"?") || params.starts_with(b">") => InputToken::TerminalNoise,
        b'R' => InputToken::TerminalNoise,
        // Bracketed paste markers (ESC[200~, ESC[201~)
        b'~' if params == b"200" => InputToken::BracketedPasteStart,
        b'~' if params == b"201" => InputToken::BracketedPasteEnd,
        // Delete key (ESC[3~)
        b'~' if params == b"3" => InputToken::Backspace,
        // Arrow / Home / End / PgUp / PgDn navigation
        b'A'..=b'D' | b'F' | b'H' => InputToken::Navigation,
        b'~' if matches!(params, b"1" | b"4" | b"5" | b"6" | b"7" | b"8") => InputToken::Navigation,
        // CSI-u keyboard protocol (Kitty / fixterms): ESC[13u is unmodified Enter;
        // ESC[13;2u (Shift+Enter) or ESC[13;3u (Alt+Enter) inserts newline.
        b'u' => {
            if params == b"13" || params == b"13;1" {
                InputToken::Submit
            } else if params.starts_with(b"13;") {
                InputToken::Compose
            } else if params == b"127" || params.starts_with(b"127;") {
                InputToken::Backspace
            } else {
                InputToken::TerminalNoise
            }
        }
        _ => InputToken::TerminalNoise,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_floor_allows_injection_immediately() {
        let mut floor = InputFloor::default();
        assert_eq!(floor.check_available(Instant::now()), Ok(()));
    }

    #[test]
    fn typing_marks_dirty_and_defers_until_ceiling() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        floor.observe_client_bytes(b"for the", t0);

        assert_eq!(
            floor.check_available(t0 + Duration::from_secs(1)),
            Err((InjectDeferReason::HumanComposing, COMPOSING_RETRY_MS))
        );
        assert_eq!(
            floor.check_available(t0 + Duration::from_secs(59)),
            Err((InjectDeferReason::HumanComposing, 1_000))
        );
        // After 60s ceiling, abandoned draft yields to injection.
        assert_eq!(floor.check_available(t0 + DIRTY_COMPOSER_CEILING), Ok(()));
    }

    #[test]
    fn terminal_noise_does_not_block_injection() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        // Focus in/out, SGR mouse, X10 mouse, DA1 reply, CPR reply, OSC reply, arrow key
        floor.observe_client_bytes(b"\x1b[I\x1b[O", t0);
        floor.observe_client_bytes(b"\x1b[<0;12;34M\x1b[<0;12;34m", t0);
        floor.observe_client_bytes(b"\x1b[M !\"", t0);
        floor.observe_client_bytes(b"\x1b[?62;22c\x1b[12;40R", t0);
        floor.observe_client_bytes(b"\x1b]10;rgb:ffff/ffff/ffff\x07", t0);
        floor.observe_client_bytes(b"\x1b[A\x1b[B", t0);

        assert_eq!(floor.check_available(t0), Ok(()));
    }

    #[test]
    fn split_escape_sequence_across_chunks_is_parsed_cleanly() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        floor.observe_client_bytes(b"\x1b[", t0);
        floor.observe_client_bytes(b"I", t0);
        assert_eq!(floor.check_available(t0), Ok(()));
    }

    #[test]
    fn submit_and_clear_release_dirty_but_enforce_quiescence() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        floor.observe_client_bytes(b"hello\r", t0);

        assert!(matches!(
            floor.check_available(t0 + Duration::from_secs(1)),
            Err((InjectDeferReason::HumanRecentlyActive, _))
        ));
        assert_eq!(floor.check_available(t0 + INPUT_QUIESCENCE), Ok(()));
    }

    #[test]
    fn backspace_to_empty_clears_dirty_after_quiescence() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        floor.observe_client_bytes(b"hi\x7f\x7f", t0);

        assert!(matches!(
            floor.check_available(t0 + Duration::from_secs(1)),
            Err((InjectDeferReason::HumanRecentlyActive, _))
        ));
        assert_eq!(floor.check_available(t0 + INPUT_QUIESCENCE), Ok(()));
    }

    #[test]
    fn newline_inside_bracketed_paste_or_shift_enter_keeps_dirty() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        floor.observe_client_bytes(b"\x1b[200~line1\nline2\x1b[201~", t0);
        assert!(matches!(
            floor.check_available(t0 + Duration::from_secs(10)),
            Err((InjectDeferReason::HumanComposing, _))
        ));

        let mut floor2 = InputFloor::default();
        floor2.observe_client_bytes(b"hello\x1b[13;2uworld", t0);
        assert!(matches!(
            floor2.check_available(t0 + Duration::from_secs(10)),
            Err((InjectDeferReason::HumanComposing, _))
        ));
    }

    #[test]
    fn ctrl_u_and_ctrl_c_clear_dirty_draft() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        floor.observe_client_bytes(b"draft text\x15", t0);
        assert_eq!(floor.check_available(t0 + INPUT_QUIESCENCE), Ok(()));

        floor.observe_client_bytes(b"another draft\x03", t0 + Duration::from_secs(5));
        assert_eq!(
            floor.check_available(t0 + Duration::from_secs(5) + INPUT_QUIESCENCE),
            Ok(())
        );
    }

    #[test]
    fn utf8_multibyte_chars_count_as_one_scalar_for_backspace() {
        let mut floor = InputFloor::default();
        let t0 = Instant::now();
        // "é" is 2 UTF-8 bytes; one Backspace should clear it.
        floor.observe_client_bytes("é".as_bytes(), t0);
        floor.observe_client_bytes(b"\x7f", t0);
        assert_eq!(floor.check_available(t0 + INPUT_QUIESCENCE), Ok(()));
    }

    #[derive(Clone, Default)]
    struct SharedBuf(Arc<Mutex<Vec<u8>>>);

    impl Write for SharedBuf {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn pty_input_defers_during_draft_and_injects_cleanly_after_clear() {
        let buf = SharedBuf::default();
        let pty_input = PtyInput::new(Box::new(buf.clone()));
        let t0 = Instant::now();

        pty_input.write_client_bytes(b"for the", t0).unwrap();
        assert!(matches!(
            pty_input.try_inject(b"<mosaico>", true, t0 + Duration::from_secs(1)),
            InjectWireResponse::Deferred {
                reason: InjectDeferReason::HumanComposing,
                ..
            }
        ));
        assert_eq!(buf.0.lock().unwrap().as_slice(), b"for the");

        // Clearing with Ctrl-U + waiting quiescence allows injection.
        pty_input
            .write_client_bytes(b"\x15", t0 + Duration::from_secs(2))
            .unwrap();
        assert_eq!(
            pty_input.try_inject(
                b"<mosaico>",
                true,
                t0 + Duration::from_secs(2) + INPUT_QUIESCENCE
            ),
            InjectWireResponse::Injected
        );
        assert_eq!(buf.0.lock().unwrap().as_slice(), b"for the\x15<mosaico>\r");
    }

    #[test]
    fn pty_input_serializes_human_keystroke_during_submit_delay_after_enter() {
        let buf = SharedBuf::default();
        let pty_input = PtyInput::new(Box::new(buf.clone()));

        let inject_input = pty_input.clone();
        let injector =
            std::thread::spawn(move || inject_input.try_inject(b"<mosaico>", true, Instant::now()));

        // Wait until payload is written and injector is inside SUBMIT_DELAY (200ms).
        let deadline = Instant::now() + Duration::from_secs(1);
        while buf.0.lock().unwrap().is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }

        // Human types while injector holds the lock during SUBMIT_DELAY.
        pty_input
            .write_client_bytes(b"next", Instant::now())
            .unwrap();
        assert_eq!(injector.join().unwrap(), InjectWireResponse::Injected);

        // Human keystrokes must land AFTER `\r`, never spliced between `<mosaico>` and `\r`.
        assert_eq!(buf.0.lock().unwrap().as_slice(), b"<mosaico>\rnext");
    }
}
