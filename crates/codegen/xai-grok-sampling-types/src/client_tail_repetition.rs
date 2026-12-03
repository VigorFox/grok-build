//! Client-side tail-repetition detector for backends that do not emit
//! `response.doom_loop_check` (local Chat Completions / oMLX).
//!
//! Thresholds are conservative so ordinary lists, test fixtures, and code
//! with repeated identifiers do not trip. A hit means a long exact cycle
//! has already locked in at the tail — the same failure mode as the
//! 2026-09-05 grok-local greedy loop (≈140-character period, 150 copies).

use crate::doom_loop::{DoomLoopSignal, RESPONSE_CHANNEL, THINKING_CHANNEL};

/// Smallest repeating unit, in Unicode scalar values.
pub const MIN_UNIT_CHARS: usize = 64;
/// Largest unit considered. Longer cycles still match via a divisor inside
/// this window once enough copies have accumulated.
pub const MAX_UNIT_CHARS: usize = 256;
/// Copies of the same unit required at the tail before we act.
pub const MIN_REPEATS: usize = 4;

/// A tail cycle detected in accumulated generation text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TailRepetitionHit {
    pub period_chars: usize,
    pub repeats: usize,
    /// Accumulator truncated to the prefix plus one copy of the unit.
    pub truncated: String,
    /// UTF-8 byte offset in the original accumulator where the kept prefix ends.
    pub cut_byte_offset: usize,
    /// Closed phrase vocabulary and counts in a carousel hit; empty for exact cycles.
    pub phrases: Vec<(String, u32)>,
    /// Exact repeating unit for the official long-cycle detector; absent on a carousel.
    pub cycle_unit: Option<String>,
    /// Wire-compatible label, e.g. `tail_repetition:4@response`.
    pub signal: DoomLoopSignal,
}

impl TailRepetitionHit {
    pub fn detector_kind(&self) -> &'static str {
        if self.cycle_unit.is_some() {
            "exact_cycle"
        } else if !self.phrases.is_empty() {
            "phrase_carousel"
        } else {
            "unknown"
        }
    }
}

/// Scan `text` for an exact repeating tail.
///
/// `channel` is `response` or `thinking` and is only used to label the
/// signal. Detection itself is channel-agnostic.
pub fn detect_tail_repetition(text: &str, channel: &str) -> Option<TailRepetitionHit> {
    let chars: Vec<char> = text.chars().collect();
    let n = chars.len();
    let window = MAX_UNIT_CHARS.saturating_mul(MIN_REPEATS);
    if n < MIN_UNIT_CHARS.saturating_mul(MIN_REPEATS) {
        return None;
    }
    let start = n.saturating_sub(window);
    let suffix = chars.get(start..)?;
    let sn = suffix.len();
    let max_period = MAX_UNIT_CHARS.min(sn / MIN_REPEATS);
    for period in MIN_UNIT_CHARS..=max_period {
        if !tail_is_repeated(suffix, period, MIN_REPEATS) {
            continue;
        }
        let repeats = count_tail_copies(&chars, period);
        if repeats < MIN_REPEATS {
            continue;
        }
        let keep_chars = n - period * (repeats - 1);
        let truncated: String = chars.iter().take(keep_chars).collect();
        let cut_byte_offset = truncated.len();
        let cycle_unit = chars.get(n - period..).map(|unit| unit.iter().collect());
        let label = format!("tail_repetition:{repeats}@{channel}");
        return Some(TailRepetitionHit {
            period_chars: period,
            repeats,
            truncated,
            cut_byte_offset,
            phrases: Vec::new(),
            cycle_unit,
            signal: DoomLoopSignal::parse(&label),
        });
    }
    None
}

/// Visible assistant text.
pub fn detect_response_tail_repetition(text: &str) -> Option<TailRepetitionHit> {
    detect_tail_repetition(text, RESPONSE_CHANNEL)
        .or_else(|| detect_phrase_carousel(text, RESPONSE_CHANNEL))
}

/// Hidden reasoning / thinking text.
///
/// Exact long cycles run first. Short-phrase carousels (DeepSeek-style
/// `Hmm — OK.` / `Let me emit.` loops) are a second pass: they never form
/// a 64-character exact period, but they lock the tail just as badly.
pub fn detect_thinking_tail_repetition(text: &str) -> Option<TailRepetitionHit> {
    detect_tail_repetition(text, THINKING_CHANNEL)
        .or_else(|| detect_phrase_carousel(text, THINKING_CHANNEL))
}

/// Last bytes inspected for a phrase carousel. Detection is O(window);
/// a hit then walks the full text once to find the cut.
const PHRASE_TAIL_BYTES: usize = 4096;
/// Phrase lines sampled from the tail to build the closed vocabulary.
const PHRASE_WINDOW_LINES: usize = 32;
/// Consecutive in-vocab phrase lines required at the tail.
const PHRASE_MIN_RUN: usize = 20;
/// Distinct short lines allowed in that window.
const PHRASE_MAX_UNIQUE: usize = 12;
/// The most common line in the window must appear at least this often.
const PHRASE_MIN_MODE: usize = 5;
const PHRASE_MIN_CHARS: usize = 8;
const PHRASE_MAX_CHARS: usize = 96;

/// Detect a closed set of short lines cycling at the tail, including
/// slight per-cycle wording changes.
///
/// The 2026-12-01 DeepSeek thinking loop never repeated one 64-character
/// block; it rotated `Hmm — OK.` / `Hmm — done.` / `Let me emit.` and
/// near-synonyms for tens of thousands of lines. Exact-period matching
/// misses that. A small vocabulary plus a long in-vocab run catches it
/// without treating a unique 32-item checklist as a loop.
pub fn detect_phrase_carousel(text: &str, channel: &str) -> Option<TailRepetitionHit> {
    let tail = suffix_on_char_boundary(text, PHRASE_TAIL_BYTES);
    let tail_spans = phrase_line_spans(tail);
    let window_start = tail_spans.len().saturating_sub(PHRASE_WINDOW_LINES);
    let window = tail_spans.get(window_start..)?;
    if window.len() < PHRASE_MIN_RUN {
        return None;
    }

    let mut counts = std::collections::HashMap::<&str, usize>::new();
    for &(start, end) in window {
        let line = tail.get(start..end)?.trim();
        *counts.entry(line).or_insert(0) += 1;
    }
    let unique = counts.len();
    let mode = counts.values().copied().max().unwrap_or(0);
    if unique == 0 || unique > PHRASE_MAX_UNIQUE || mode < PHRASE_MIN_MODE {
        return None;
    }

    let vocab: std::collections::HashSet<&str> = counts.keys().copied().collect();
    let all = phrase_line_spans(text);
    let mut end_idx = all.len();
    while end_idx > 0 {
        let Some(&(start, end)) = all.get(end_idx - 1) else {
            break;
        };
        let line = text.get(start..end)?.trim();
        if vocab.contains(line) {
            break;
        }
        end_idx -= 1;
    }
    let mut start_idx = end_idx;
    while start_idx > 0 {
        let Some(&(start, end)) = all.get(start_idx - 1) else {
            break;
        };
        let line = text.get(start..end)?.trim();
        if !vocab.contains(line) {
            break;
        }
        start_idx -= 1;
    }
    let run = end_idx.saturating_sub(start_idx);
    if run < PHRASE_MIN_RUN {
        return None;
    }
    let cut_byte_offset = all.get(start_idx).map(|&(start, _)| start).unwrap_or(0);
    let cut = text
        .get(..cut_byte_offset)
        .unwrap_or("")
        .trim_end()
        .to_string();
    let mut phrases: Vec<(String, u32)> = Vec::new();
    for &(start, end) in all.get(start_idx..end_idx).unwrap_or(&[]) {
        let Some(line) = text.get(start..end).map(str::trim) else {
            continue;
        };
        if let Some((_, count)) = phrases.iter_mut().find(|(existing, _)| existing == line) {
            *count += 1;
        } else {
            phrases.push((line.to_string(), 1));
        }
    }
    phrases.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let repeats = u32::try_from(run).unwrap_or(u32::MAX).min(64);
    let period_chars = vocab.iter().map(|s| s.chars().count()).max().unwrap_or(0);
    let label = format!("tail_repetition:{repeats}@{channel}");
    Some(TailRepetitionHit {
        period_chars,
        repeats: run,
        truncated: cut,
        cut_byte_offset,
        phrases,
        cycle_unit: None,
        signal: DoomLoopSignal::parse(&label),
    })
}

fn suffix_on_char_boundary(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut idx = text.len() - max_bytes;
    while idx < text.len() && !text.is_char_boundary(idx) {
        idx += 1;
    }
    text.get(idx..).unwrap_or("")
}

fn phrase_line_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            if let Some(line) = text.get(start..i)
                && is_phrase_line(line)
            {
                spans.push((start, i));
            }
            start = i + 1;
        }
    }
    if let Some(line) = text.get(start..)
        && is_phrase_line(line)
    {
        spans.push((start, text.len()));
    }
    spans
}

fn is_phrase_line(line: &str) -> bool {
    if line.starts_with("  ") || line.starts_with('\t') {
        return false;
    }
    let trimmed = line.trim();
    let n = trimmed.chars().count();
    if !(PHRASE_MIN_CHARS..=PHRASE_MAX_CHARS).contains(&n) {
        return false;
    }
    if trimmed.starts_with("```") {
        return false;
    }
    true
}

fn tail_is_repeated(chars: &[char], period: usize, repeats: usize) -> bool {
    let n = chars.len();
    if period == 0 || n < period * repeats {
        return false;
    }
    let Some(unit) = chars.get(n - period..) else {
        return false;
    };
    for copy in 1..repeats {
        let start = n - period * (copy + 1);
        let Some(slice) = chars.get(start..start + period) else {
            return false;
        };
        if slice != unit {
            return false;
        }
    }
    true
}

fn count_tail_copies(chars: &[char], period: usize) -> usize {
    let n = chars.len();
    if period == 0 || n < period {
        return 0;
    }
    let Some(unit) = chars.get(n - period..) else {
        return 0;
    };
    let mut copies = 1;
    while n >= period * (copies + 1) {
        let start = n - period * (copies + 1);
        let Some(slice) = chars.get(start..start + period) else {
            break;
        };
        if slice != unit {
            break;
        }
        copies += 1;
    }
    copies
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doom_loop::DoomLoopSignalKind;

    fn cycle(unit: &str, copies: usize) -> String {
        unit.repeat(copies)
    }

    #[test]
    fn ignores_short_or_unique_text() {
        assert!(detect_response_tail_repetition("hello world").is_none());
        let unit = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWX";
        let unit = format!("{unit}XXXX");
        let almost = cycle(&unit, 3);
        assert_eq!(almost.chars().count(), MIN_UNIT_CHARS * 3);
        assert!(detect_response_tail_repetition(&almost).is_none());
    }

    #[test]
    fn detects_four_copies_and_keeps_one() {
        let unit = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWX";
        assert_eq!(unit.chars().count(), 60);
        let unit = format!("{unit}XXXX");
        assert_eq!(unit.chars().count(), 64);
        let text = format!("prefix-{unit}{unit}{unit}{unit}");
        let hit = detect_response_tail_repetition(&text).expect("cycle");
        assert_eq!(hit.period_chars, 64);
        assert_eq!(hit.repeats, 4);
        assert_eq!(hit.truncated, format!("prefix-{unit}"));
        assert_eq!(hit.cycle_unit.as_deref(), Some(unit.as_str()));
        assert_eq!(hit.detector_kind(), "exact_cycle");
        assert_eq!(hit.signal.raw, "tail_repetition:4@response");
        assert_eq!(hit.signal.kind, DoomLoopSignalKind::TailRepetition(4));
        assert_eq!(hit.signal.channel, RESPONSE_CHANNEL);
    }

    #[test]
    fn detects_chinese_paragraph_cycle() {
        let unit = "我已经收集到足够证据。让我整理一下，然后向用户确认卡顿的具体表现，同时给出初步结论。让我先确认一下用户跑的是哪个 grok。——补足周期。";
        assert!(
            unit.chars().count() >= MIN_UNIT_CHARS,
            "zh unit chars={}",
            unit.chars().count()
        );
        let text = cycle(unit, 5);
        let hit = detect_response_tail_repetition(&text).expect("zh cycle");
        assert!(hit.repeats >= MIN_REPEATS);
        assert_eq!(hit.truncated, unit);
    }

    #[test]
    fn thinking_channel_label() {
        let unit = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWX";
        let unit = format!("{unit}XXXX");
        let hit = detect_thinking_tail_repetition(&cycle(&unit, 4)).expect("thinking cycle");
        assert_eq!(hit.signal.channel, THINKING_CHANNEL);
    }

    fn deepseek_carousel_body(cycles: usize) -> String {
        let greps = [
            "Hmm — I'll grep repo-wide for sqrtInvInertia.",
            "I'm emitting the grep now.",
            "I need to break the loop. Emitting the grep for sqrtInvInertia.",
            "Hmm — I'll grep.",
        ];
        let mut text = String::new();
        for i in 0..cycles {
            text.push_str(
                "Hmm — OK.\n\nHmm — done.\n\nHmm — writing.\n\nHmm — final.\n\nLet me emit.\n\n",
            );
            if let Some(grep) = greps.get(i % greps.len()) {
                text.push_str(grep);
                text.push_str("\n\n");
            }
        }
        text
    }

    #[test]
    fn exact_detector_misses_short_phrase_carousel() {
        let text = format!(
            "The friction solve is in pxgSolveContactBlock.\n\n{}",
            deepseek_carousel_body(8)
        );
        assert!(
            detect_tail_repetition(&text, THINKING_CHANNEL).is_none(),
            "short rotating phrases must not look like a 64-char exact period"
        );
    }

    #[test]
    fn phrase_carousel_truncates_deepseek_thinking_loop() {
        let prefix = "The friction solve is in pxgSolveContactBlock.\n\nLet me look at it.";
        let text = format!("{prefix}\n\n{}", deepseek_carousel_body(8));
        let hit = detect_thinking_tail_repetition(&text).expect("carousel");
        assert_eq!(hit.signal.channel, THINKING_CHANNEL);
        assert!(hit.repeats >= PHRASE_MIN_RUN, "run {} lines", hit.repeats);
        assert_eq!(hit.truncated, prefix);
        assert!(
            !hit.truncated.contains("Let me emit."),
            "truncated text must drop the carousel"
        );
        assert!(
            !hit.phrases.is_empty(),
            "carousel hit must record the closed vocabulary"
        );
        assert!(hit.cut_byte_offset > 0);
    }

    #[test]
    fn phrase_carousel_ignores_two_cycles() {
        let text = format!(
            "Prefix investigation notes.\n\n{}",
            deepseek_carousel_body(2)
        );
        assert!(detect_thinking_tail_repetition(&text).is_none());
    }

    #[test]
    fn phrase_carousel_ignores_unique_checklist() {
        let mut text = String::from("Next files to inspect:\n\n");
        for i in 0..32 {
            text.push_str(&format!("Let me check file_{i}.rs next.\n"));
        }
        assert!(detect_thinking_tail_repetition(&text).is_none());
    }

    #[test]
    fn phrase_carousel_ignores_indented_code() {
        let mut text = String::from("Implementation:\n\n");
        for i in 0..32 {
            text.push_str("    return result_");
            text.push_str(&i.to_string());
            text.push_str(";\n");
        }
        assert!(detect_phrase_carousel(&text, THINKING_CHANNEL).is_none());
        assert!(detect_thinking_tail_repetition(&text).is_none());
    }
}
