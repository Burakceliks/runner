use std::sync::{Arc, Mutex};

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ghostty_vt_sys as sys;

use super::*;
use crate::palette::Rgb;

fn encode_test_png(color_type: png::ColorType, width: u32, height: u32, pixels: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color_type);
    encoder.set_depth(png::BitDepth::Eight);
    if color_type == png::ColorType::Indexed {
        encoder.set_palette(vec![255, 0, 0, 0, 255, 0]);
    }
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(pixels).unwrap();
    drop(writer);
    out
}

#[test]
fn sys_png_callback_decodes_valid_pngs_and_rejects_corrupt_data() {
    let cases = [
        ("rgba", png::ColorType::Rgba, vec![10, 20, 30, 255]),
        ("rgb", png::ColorType::Rgb, vec![10, 20, 30]),
        ("gray", png::ColorType::Grayscale, vec![128]),
        ("gray_alpha", png::ColorType::GrayscaleAlpha, vec![128, 200]),
        ("indexed", png::ColorType::Indexed, vec![0]),
    ];
    for (idx, (label, color_type, pixels)) in cases.into_iter().enumerate() {
        let mut term = Terminal::new(&TerminalConfig {
            kitty_image_storage_limit: 1024 * 1024,
            ..TerminalConfig::default()
        })
        .unwrap();
        let png_bytes = encode_test_png(color_type, 1, 1, &pixels);
        let b64 = STANDARD.encode(&png_bytes);
        let id = idx + 1;
        let cmd = format!("\x1b_Ga=t,f=100,i={id};{b64}\x1b\\");
        term.vt_write(cmd.as_bytes());
        let replies: Vec<u8> = term
            .take_effects()
            .into_iter()
            .filter_map(|e| match e {
                TerminalEffect::WritePty(b) => Some(b),
                _ => None,
            })
            .flatten()
            .collect();
        let expected = format!("\x1b_Gi={id};OK\x1b\\");
        assert_eq!(
            String::from_utf8_lossy(&replies),
            expected,
            "PNG decode via sys.h failed for {label}"
        );
    }

    let mut term = Terminal::new(&TerminalConfig {
        kitty_image_storage_limit: 1024 * 1024,
        ..TerminalConfig::default()
    })
    .unwrap();
    let bad_b64 = STANDARD.encode(b"not a png");
    let cmd = format!("\x1b_Ga=t,f=100,i=99;{bad_b64}\x1b\\");
    term.vt_write(cmd.as_bytes());
    let replies: Vec<u8> = term
        .take_effects()
        .into_iter()
        .filter_map(|e| match e {
            TerminalEffect::WritePty(b) => Some(b),
            _ => None,
        })
        .flatten()
        .collect();
    let text = String::from_utf8_lossy(&replies);
    assert!(
        text.starts_with("\x1b_Gi=99;") && !text.contains(";OK"),
        "expected error reply for invalid PNG, got {text:?}"
    );
}

#[test]
fn sys_log_callback_routes_libghostty_warnings_to_tracing() {
    struct CaptureSubscriber {
        events: Arc<Mutex<Vec<(tracing::Level, String)>>>,
    }
    impl tracing::Subscriber for CaptureSubscriber {
        fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
            metadata.target() == "libghostty_vt"
        }
        fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            struct Msg(String);
            impl tracing::field::Visit for Msg {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    if !self.0.is_empty() {
                        self.0.push(' ');
                    }
                    self.0.push_str(&format!("{}={value:?}", field.name()));
                }
            }
            let mut msg = Msg(String::new());
            event.record(&mut msg);
            self.events
                .lock()
                .unwrap()
                .push((*event.metadata().level(), msg.0));
        }
        fn enter(&self, _: &tracing::span::Id) {}
        fn exit(&self, _: &tracing::span::Id) {}
    }

    let events = Arc::new(Mutex::new(Vec::new()));
    let subscriber = CaptureSubscriber {
        events: Arc::clone(&events),
    };
    tracing::subscriber::with_default(subscriber, || {
        let mut term = Terminal::new(&TerminalConfig::default()).unwrap();
        // Malformed OSC 7501 triggers `log.warn("invalid OSC 7501 report ...")` inside Ghostty.
        term.vt_write(b"\x1b]7501;state=nonsense\x1b\\");
    });
    let captured = events.lock().unwrap();
    assert!(
        captured
            .iter()
            .any(|(level, msg)| *level == tracing::Level::WARN && msg.contains("7501")),
        "expected tracing WARN from libghostty_vt, got {captured:?}"
    );
}

#[test]
fn terminal_callbacks_and_graphics_disabled_behave_as_configured() {
    let mut term = Terminal::new(&TerminalConfig {
        cols: 40,
        rows: 10,
        kitty_image_storage_limit: 0,
        color_scheme: ColorScheme::Dark,
        cell_size_px: (9, 18),
        ..TerminalConfig::default()
    })
    .unwrap();
    let palette = [Rgb { r: 0, g: 0, b: 0 }; 256];
    term.set_default_colors(
        Some(Rgb {
            r: 0xAA,
            g: 0xBB,
            b: 0xCC,
        }),
        Some(Rgb {
            r: 0x11,
            g: 0x22,
            b: 0x33,
        }),
        Some(Rgb {
            r: 0xEE,
            g: 0xDD,
            b: 0xCC,
        }),
        Some(&palette),
    )
    .unwrap();

    // Graphics disabled (limit = 0): Kitty query gets no OK reply.
    let png_b64 = STANDARD.encode(encode_test_png(png::ColorType::Rgb, 1, 1, &[1, 2, 3]));
    term.vt_write(format!("\x1b_Ga=q,f=100,i=1;{png_b64}\x1b\\").as_bytes());
    let effects = term.take_effects();
    assert!(
        !effects
            .iter()
            .any(|e| matches!(e, TerminalEffect::WritePty(b) if b.windows(2).any(|w| w == b"OK"))),
        "graphics should be disabled when storage limit is 0: {effects:?}"
    );

    // Core callbacks: title, pwd, color scheme, size, clipboard, sync hold, OSC 133, OSC 7501, RIS.
    term.vt_write(
        b"\x1b]2;hello\x07\
          \x1b]7;file:///tmp/dir\x07\
          \x1b[?996n\
          \x1b[16t\
          \x1b]52;c;aGk=\x07\
          \x1b[?2026h\x1b[?2026l\
          \x1b]133;C\x07\x1b]133;D;0\x07\x1b]133;A\x07\
          \x1b]7501;state=blocked:kind=permission:progress=42:id=a/b:app=codex:title=VGl0bGU=:msg=SGk=\x1b\\\
          \x1bc",
    );
    let effects = term.take_effects();
    assert!(effects
        .iter()
        .any(|e| matches!(e, TerminalEffect::TitleChanged(t) if t == "hello")));
    assert!(effects
        .iter()
        .any(|e| matches!(e, TerminalEffect::PwdChanged(p) if p == b"file:///tmp/dir")));
    assert!(effects
        .iter()
        .any(|e| matches!(e, TerminalEffect::WritePty(b) if b == b"\x1b[?997;1n")));
    assert!(effects
        .iter()
        .any(|e| matches!(e, TerminalEffect::WritePty(b) if b == b"\x1b[6;18;9t")));
    assert!(effects.iter().any(|e| matches!(
        e,
        TerminalEffect::ClipboardWrite {
            location: ClipboardLocation::Standard,
            text: Some(t),
            cleared: false,
        } if t == "hi"
    )));
    assert!(effects
        .iter()
        .any(|e| matches!(e, TerminalEffect::RenderHold(true))));
    assert!(effects
        .iter()
        .any(|e| matches!(e, TerminalEffect::RenderHold(false))));
    assert!(effects.iter().any(|e| matches!(
        e,
        TerminalEffect::SemanticPrompt(SemanticPromptEvent {
            kind: SemanticPromptKind::CommandEnd,
            exit_code: Some(0),
            ..
        })
    )));
    assert!(effects.iter().any(|e| matches!(
        e,
        TerminalEffect::ProgramStatus(RawProgramStatus {
            state: ProgramStatusState::Blocked,
            kind: Some(ProgramStatusKind::Permission),
            progress: Some(42),
            id,
            app: Some(app),
            title: Some(title),
            message: Some(msg),
        }) if id == "a/b" && app == "codex" && title == "Title" && msg == "Hi"
    )));
    // RIS emits Clear followed by Reset.
    let clear_pos = effects.iter().position(|e| {
        matches!(
            e,
            TerminalEffect::ProgramStatus(RawProgramStatus {
                state: ProgramStatusState::Clear,
                id,
                ..
            }) if id.is_empty()
        )
    });
    let reset_pos = effects
        .iter()
        .position(|e| matches!(e, TerminalEffect::Reset));
    assert!(clear_pos.is_some() && reset_pos.is_some() && clear_pos < reset_pos);
}

#[test]
fn snapshot_round_trips_split_escape_sequences_and_render_state() {
    let config = TerminalConfig {
        cols: 20,
        rows: 5,
        ..TerminalConfig::default()
    };
    let mut term = Terminal::new(&config).unwrap();
    // Leave an unfinished CSI color sequence across snapshot boundary.
    term.vt_write(b"line1\r\n\x1b[38;2;255;0;");
    assert!(!term.vt_ground());
    let snap = term.encode_snapshot().unwrap();
    assert!(!snap.is_empty());

    let mut restored =
        Terminal::decode_snapshot(&snap, SnapshotDecodeOptions::default(), &config).unwrap();
    assert!(!restored.vt_ground());
    restored.vt_write(b"0mred");
    assert!(restored.vt_ground());

    let mut render = RenderState::new().unwrap();
    render.update(&restored).unwrap();
    let rows = render.collect_rows().unwrap();
    assert_eq!(rows.len(), 5);
    assert_eq!(rows[0].cells[0].info.codepoint, 'l' as u32);
    assert_eq!(rows[1].cells[0].info.codepoint, 'r' as u32);
    assert_eq!(
        rows[1].cells[0].style.fg,
        StyleColor::Rgb(Rgb { r: 255, g: 0, b: 0 })
    );
}

#[test]
fn search_selection_and_encoders_work_end_to_end() {
    let mut term = Terminal::new(&TerminalConfig {
        cols: 20,
        rows: 5,
        ..TerminalConfig::default()
    })
    .unwrap();
    term.vt_write(b"alpha beta\r\nALPHA gamma");

    let mut search = Search::new(&term).unwrap();
    search.set_select_scroll(SearchScroll::None).unwrap();
    search.set_needle(Some("alpha")).unwrap();
    search.run().unwrap();
    assert_eq!(search.total_matches(), 2);
    assert!(search.select_next().unwrap());
    assert_eq!(search.selected_index(), Some(0));
    let matched = search.selected_match().unwrap();
    let formatted = term
        .format(FormatOptions {
            kind: FormatKind::Plain,
            unwrap: true,
            trim: true,
            extras: 0,
            selection: Some(matched),
        })
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&formatted), "ALPHA");

    let start = term.grid_ref(GridPointTag::Active, 6, 0).unwrap();
    let word = term.select_word(start, None).unwrap();
    term.set_selection(Some(word)).unwrap();
    let copied = term
        .format(FormatOptions {
            kind: FormatKind::Plain,
            unwrap: true,
            trim: true,
            extras: 0,
            selection: term.selection(),
        })
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&copied), "beta");

    assert_eq!(
        encode_color_scheme_report(ColorScheme::Dark).unwrap(),
        b"\x1b[?997;1n"
    );
    assert_eq!(
        encode_color_scheme_report(ColorScheme::Light).unwrap(),
        b"\x1b[?997;2n"
    );
    assert_eq!(
        encode_size_report(SizeReportStyle::Csi18T, 24, 80, 10, 20).unwrap(),
        b"\x1b[8;24;80t"
    );
    assert_eq!(encode_focus(true).unwrap(), b"\x1b[I");
    assert_eq!(encode_focus(false).unwrap(), b"\x1b[O");
    assert_eq!(encode_paste("hi", true).unwrap(), b"\x1b[200~hi\x1b[201~");
    assert!(paste_is_safe("hello"));
    assert!(!paste_is_safe("hello\nworld"));

    let mut key_enc = KeyEncoder::new().unwrap();
    key_enc.sync_from_terminal(&term).unwrap();
    let encoded = key_enc
        .encode(
            sys::GHOSTTY_KEY_ACTION_PRESS,
            sys::GHOSTTY_KEY_ARROW_UP,
            0,
            0,
            "",
            0,
        )
        .unwrap();
    assert_eq!(encoded, b"\x1b[A");

    let mut mouse_enc = MouseEncoder::new().unwrap();
    mouse_enc
        .set_tracking(sys::GHOSTTY_MOUSE_TRACKING_NORMAL)
        .unwrap();
    mouse_enc.set_format(sys::GHOSTTY_MOUSE_FORMAT_SGR).unwrap();
    mouse_enc.set_size(200, 100, 10, 20).unwrap();
    let m = mouse_enc
        .encode(
            sys::GHOSTTY_MOUSE_ACTION_PRESS,
            Some(sys::GHOSTTY_MOUSE_BUTTON_LEFT),
            0,
            15.0,
            25.0,
        )
        .unwrap();
    assert_eq!(m, b"\x1b[<0;2;2M");
}

/// Phase 1a Open Question 2 parity spike: verify `libghostty-vt`'s native
/// `GHOSTTY_TERMINAL_OPT_PROGRAM_STATUS` parser and query reply against every
/// rule in `docs/features/archive/861-program-status.md`.
#[test]
fn osc_7501_parity_spike_against_861_rules() {
    fn feed_7501(bytes: &[u8]) -> (Vec<Vec<u8>>, Vec<RawProgramStatus>) {
        let mut term = Terminal::new(&TerminalConfig::default()).unwrap();
        term.vt_write(bytes);
        let mut replies = Vec::new();
        let mut reports = Vec::new();
        for effect in term.take_effects() {
            match effect {
                TerminalEffect::WritePty(b) => replies.push(b),
                TerminalEffect::ProgramStatus(r) => reports.push(r),
                _ => {}
            }
        }
        (replies, reports)
    }

    // 1. Probe query replies (`OSC 7501 ; ?`):
    // Ghostty replies with capability lists and echoes the query's terminator.
    let (st_replies, _) = feed_7501(b"\x1b]7501;?\x1b\\");
    assert_eq!(
        st_replies,
        vec![b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\".to_vec()]
    );
    let (bel_replies, _) = feed_7501(b"\x1b]7501;?\x07");
    assert_eq!(
        bel_replies,
        vec![b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x07".to_vec()]
    );

    // 2. Grammar: bad pairs & unknown keys skipped, last value wins, whitespace trimmed.
    let (_, reports) = feed_7501(
        b"\x1b]7501;bad:=x:bad-key=x:nope=$:future=yes: state = working :state=blocked:kind=future:progress=101:app=bad/name:msg=SGk=\x1b\\",
    );
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].state, ProgramStatusState::Blocked);
    assert_eq!(reports[0].kind, None);
    assert_eq!(reports[0].progress, None);
    assert_eq!(reports[0].app, None);
    assert_eq!(reports[0].message.as_deref(), Some("Hi"));

    // 3. Invalid payloads are rejected as a whole.
    for payload in [
        "".to_owned(),
        "app=test".to_owned(),
        "state=future".to_owned(),
        "state=working:state=future".to_owned(),
        "state=working:id=".to_owned(),
        "state=working:id=a!".to_owned(),
        "state=working:id=/a".to_owned(),
        "state=working:id=a//b".to_owned(),
        format!("state=working:{}=x", "a".repeat(17)),
        format!("state=working:app={}", "a".repeat(33)),
        format!("state=working:id={}", "a".repeat(33)),
        format!("state=working:id={}", ["a"; 9].join("/")),
        format!(
            "state=working:id={}",
            ["abcdefghijklmnopqrstuvwxyz"; 5].join("/")
        ),
        format!("state=working:id={}", vec!["a".repeat(32); 4].join("/")) + "aa",
        "state=working:msg=YQ==:msg=a".to_owned(),
        format!("state=idle:msg={}", STANDARD.encode("a".repeat(2049))),
        format!("state=idle:title={}", STANDARD.encode("a".repeat(193))),
        format!("state=idle:msg={}", STANDARD.encode("\n")),
        format!("state=idle:msg={}", STANDARD.encode("\t")),
        format!("state=idle:msg={}", STANDARD.encode("\x1b")),
        format!("state=idle:msg={}", STANDARD.encode("\u{7f}")),
        format!("state=idle:msg={}", STANDARD.encode("\u{80}")),
        format!("state=idle:msg={}", STANDARD.encode("\u{9f}")),
        "state=idle:msg=_".to_owned(),
        "state=idle:msg=/w==".to_owned(),
    ] {
        let seq = format!("\x1b]7501;{payload}\x1b\\");
        let (_, reports) = feed_7501(seq.as_bytes());
        assert!(
            reports.is_empty(),
            "libghostty-vt unexpectedly accepted invalid OSC 7501 payload: {payload:?}"
        );
    }

    // 4. Exact boundary lengths (msg=2048, title=192, sequence=4096 with ST).
    for (key, limit) in [("msg", 2048usize), ("title", 192usize)] {
        let seq = format!(
            "\x1b]7501;state=working:{key}={}\x1b\\",
            STANDARD.encode("a".repeat(limit))
        );
        let (_, reports) = feed_7501(seq.as_bytes());
        assert_eq!(reports.len(), 1, "{key} at exact limit {limit}");
    }
    let prefix = "\x1b]7501;state=idle:unknown=";
    let st_4096 = format!("{prefix}{}\x1b\\", "a".repeat(4096 - prefix.len() - 2));
    assert_eq!(st_4096.len(), 4096);
    assert_eq!(feed_7501(st_4096.as_bytes()).1.len(), 1);
    let st_4097 = st_4096.replacen("unknown=", "unknown=a", 1);
    assert_eq!(st_4097.len(), 4097);
    assert!(feed_7501(st_4097.as_bytes()).1.is_empty());

    // 5. VT100 control/nesting behavior (Open Question 2 findings):
    // - CAN (0x18) and SUB (0x1A) abort OSC 7501 cleanly.
    // - New OSC introducer starts a real OSC 7501.
    // - Per VT100/Paul Williams `osc_string`, C0 controls such as `\t` are ignored
    //   (rather than aborting), `ESC` exits `osc_string` immediately without peeking
    //   for `\`, and `ESC` from DCS/APC transitions to `escape` (so unescaped `\x1b]`
    //   exits DCS/APC and starts an OSC).
    assert!(feed_7501(b"\x1b]7501;state=blocked\x18\x07").1.is_empty());
    assert!(feed_7501(b"\x1b]7501;state=blocked\x1a\x1b\\").1.is_empty());
    assert_eq!(feed_7501(b"\x1b]0;\x1b]7501;state=blocked\x07").1.len(), 1);
    assert_eq!(feed_7501(b"\x1b]7501;state=blo\tcked\x07").1.len(), 1);
    assert_eq!(feed_7501(b"\x1b]7501;state=blocked\x1b\x1b\\").1.len(), 1);
    assert_eq!(feed_7501(b"\x1b]7501;state=blocked\x1bX").1.len(), 1);
    assert_eq!(
        feed_7501(b"\x1bP\x1b]7501;state=blocked\x07\x1b\\").1.len(),
        1
    );

    // 6. Edge-case check: BEL-terminated 4096-byte sequence (body = 4088 bytes).
    // Ghostty caps body at `4096 - 7 - 2 = 4087` (ST length), so a 4096-byte BEL
    // sequence (4088-byte body) is rejected by Ghostty while 4095-byte BEL (4087-byte body) passes.
    let bel_4095 = format!("{prefix}{}\x07", "a".repeat(4095 - prefix.len() - 1));
    assert_eq!(bel_4095.len(), 4095);
    assert_eq!(feed_7501(bel_4095.as_bytes()).1.len(), 1);
    let bel_4096 = format!("{prefix}{}\x07", "a".repeat(4096 - prefix.len() - 1));
    assert_eq!(bel_4096.len(), 4096);
    assert!(feed_7501(bel_4096.as_bytes()).1.is_empty());
}
