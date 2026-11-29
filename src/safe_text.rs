//! Control-character escaping for untrusted text reaching stdout/stderr
//! (TASK-0318).
//!
//! A filename (or an underlying error message that embeds one — e.g.
//! `walkdir`'s `Display` impl, or `trash::Error`'s `Display` impl, which
//! formats its whole enum via `Debug` and so carries any path a variant
//! holds) can contain raw control bytes. Printed verbatim, those bytes let a
//! hostile filename do two distinct things: an ANSI/terminal escape sequence
//! (starting with ESC, `\u{1b}`) can inject cursor moves, screen clears, or
//! worse into the user's terminal; a raw newline can forge an extra line in
//! line-oriented output — the human report (`report.rs`) is exactly that, so
//! a filename containing `\n` could otherwise fabricate a plausible `KEEP`
//! row or a fake `Summary:` line. Unicode bidi controls are escaped too
//! (issue #155): they can make a filename display as a different one.

use std::borrow::Cow;

/// Escape control characters in `text` so it is safe to print as a single,
/// un-forgeable plain-text line.
///
/// Covers Unicode general category `Cc` only — C0 (0x00-0x1F, including `\n`
/// and ESC), DEL (0x7F), and C1 (0x80-0x9F) — via `char::is_control()`.
/// Every non-control character (including non-Latin scripts, emoji, and
/// combining marks) renders exactly as it was; only control characters are
/// rewritten, using Rust's own escape syntax (`char::escape_default`, e.g.
/// ESC becomes the literal text `\u{1b}`, `\n` becomes `\n`).
///
/// Also escapes the Unicode **bidi embedding, override and isolate
/// controls** (U+202A–U+202E, U+2066–U+2069; issue #155). They are category
/// `Cf`, not `Cc`, but they reorder how the rest of the line is displayed, so
/// a hostile filename could render as a different name in a KEEP/REMOVE row.
/// Filenames in right-to-left scripts display correctly without them, and
/// the visible escape still conveys the name.
///
/// The rest of category `Cf` is deliberately left alone (TASK-0318): ZWJ
/// (U+200D) joins emoji sequences, ZWNJ (U+200C) is ordinary Persian
/// spelling, and the bidi marks (LRM U+200E, RLM U+200F, ALM U+061C) have no
/// scope — they cannot reverse a Latin run — and appear in legitimate
/// right-to-left names; escaping them would mangle real filenames.
///
/// Returns a borrowed `Cow` when `text` has nothing to escape (the common
/// case), so escaping is allocation-free unless such a character is
/// actually present.
pub fn escape_control_chars(text: &str) -> Cow<'_, str> {
    if !text.contains(needs_escape) {
        return Cow::Borrowed(text);
    }
    let mut out = String::with_capacity(text.len() + 8);
    for c in text.chars() {
        if needs_escape(c) {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    Cow::Owned(out)
}

/// `Cc` controls, plus the scoped bidi controls: Unicode's `Bidi_Control`
/// property minus its three marks (LRM, RLM, ALM).
fn needs_escape(c: char) -> bool {
    c.is_control() || matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

#[cfg(test)]
mod tests {
    use super::escape_control_chars;

    #[test]
    fn control_characters_are_escaped_not_passed_through_raw() {
        let text = "evil\u{1b}[2Jname.jpg";
        let escaped = escape_control_chars(text);

        assert!(
            !escaped.contains('\u{1b}'),
            "the raw ESC byte must not appear in the escaped output; got {escaped:?}"
        );
        assert!(
            escaped.contains("\\u{1b}"),
            "the ESC must render as a visible Rust-style escape; got {escaped:?}"
        );
        assert!(
            escaped.starts_with("evil") && escaped.ends_with("name.jpg"),
            "every non-control character must render exactly as before; got {escaped:?}"
        );
    }

    #[test]
    fn ordinary_text_renders_unchanged() {
        let text = "/normal/photo.jpg";
        assert_eq!(escape_control_chars(text), text);
    }

    #[test]
    fn non_latin_scripts_and_emoji_are_never_escaped() {
        // Only Cc (general category "control") is in scope. Non-Latin
        // scripts, emoji, and combining marks must render byte-for-byte
        // unchanged — this is what would break if is_control() were ever
        // swapped for a broader "non-ASCII" or "non-printable" check.
        let text = "фото-😀-中-e\u{301}.jpg"; // includes a combining acute accent
        assert_eq!(escape_control_chars(text), text);
    }

    #[test]
    fn bidi_embedding_override_and_isolate_controls_are_escaped() {
        // Issue #155: these reorder how the rest of the line is *displayed*,
        // so a name like `bidi<U+202E>gpj.exe.jpg` would render disguised in
        // a KEEP/REMOVE row the user decides from.
        for c in [
            '\u{202A}', '\u{202B}', '\u{202C}', '\u{202D}', '\u{202E}', '\u{2066}', '\u{2067}',
            '\u{2068}', '\u{2069}',
        ] {
            let text = format!("bidi{c}gpj.exe.jpg");
            assert_eq!(
                escape_control_chars(&text),
                format!("bidi\\u{{{:x}}}gpj.exe.jpg", c as u32),
                "U+{:04X} must render as a visible escape, everything else unchanged",
                c as u32
            );
        }
    }

    #[test]
    fn right_to_left_text_and_joiners_are_not_escaped() {
        // RTL scripts render right-to-left on their own, without any bidi
        // control; ZWJ joins emoji sequences and ZWNJ is part of ordinary
        // Persian spelling. None of these may be rewritten — TASK-0318's
        // reason for not escaping category Cf wholesale still holds for them.
        let text = "שלום-مرحبا-می\u{200C}خواهم-👨\u{200D}👩\u{200D}👧.jpg";
        assert_eq!(escape_control_chars(text), text);
        // The rest of the boundary (#155 scope decision): bidi marks
        // (LRM, RLM, ALM), zero-width space and BOM stay unescaped too.
        for c in ['\u{200E}', '\u{200F}', '\u{061C}', '\u{200B}', '\u{FEFF}'] {
            let text = format!("a{c}b.jpg");
            assert_eq!(
                escape_control_chars(&text),
                text,
                "U+{:04X} is out of scope and must render unchanged",
                c as u32
            );
        }
    }

    #[test]
    fn newline_is_escaped_closing_the_line_forgery_channel() {
        // A raw '\n' in escaped output would let a hostile filename inject
        // an extra line into line-oriented output (report.rs). Escaping it
        // is what closes that, not just the ANSI-injection channel.
        let text = "a\nb";
        let escaped = escape_control_chars(text);
        assert_eq!(escaped, "a\\nb");
        assert_eq!(
            escaped.lines().count(),
            1,
            "the escaped text must render as a single line; got {escaped:?}"
        );
    }
}
