//! Local-only snapshot of a tail-repetition truncation.
//!
//! Writes under `$GROK_HOME/dumps/tail-repetition/` so a later fine-tune /
//! geometry pass can recover the exact prompt, the looping generation, and
//! the cut. Nothing here is uploaded.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::Serialize;
use xai_grok_sampling_types::{
    ContentPart, ConversationItem, ConversationRequest, TailRepetitionHit,
    detect_response_tail_repetition, detect_thinking_tail_repetition,
};

use crate::types::RequestId;

const README: &str = "\
tail-repetition snapshot (local only)

Files:
  meta.json           cut, detector kind, request_id, byte offsets
  cycle_unit.txt      repeating unit for the official exact long-cycle detector
  phrases.json        closed vocabulary in a short-phrase carousel
  generated_full.txt  generation including the loop
  generated_kept.txt  generation after the cut
  loop_region.txt     generated_full from the cut onward
  response_so_far.txt visible assistant text at cut time
  context_text.txt    conversation items as plain text (images as [image])
  request.json        structured request (items, tools, sampling knobs)

detector kinds:
  exact_cycle       official 64-char exact tail cycle (thinking or response)
  phrase_carousel   short rotating lines
  server_doom_loop  upstream response.doom_loop_check abort

Use generated_full.txt + context_text.txt for embedding / geometry probes.
The cut is meta.cut_byte_offset into generated_full.txt.

Retention: at most 30 dumps (GROK_TAIL_REPETITION_DUMP_MAX; 0 = unlimited).
A new dump deletes the oldest extras.
";

pub(crate) struct TailRepetitionDump<'a> {
    pub request_id: &'a RequestId,
    pub api_backend: &'a str,
    pub channel: &'a str,
    pub hit: &'a TailRepetitionHit,
    pub generated_full: &'a str,
    pub generated_kept: &'a str,
    pub response_so_far: &'a str,
    pub request: Option<&'a ConversationRequest>,
    pub chunk_index: u64,
    /// Overrides `hit.detector_kind()` when the abort came from the server.
    pub detector: Option<&'a str>,
}

#[derive(Serialize)]
struct DumpMeta<'a> {
    dumped_at: String,
    request_id: String,
    api_backend: &'a str,
    channel: &'a str,
    detector: &'a str,
    signal: &'a str,
    period_chars: usize,
    repeats: usize,
    cut_byte_offset: usize,
    generated_full_bytes: usize,
    generated_full_chars: usize,
    generated_kept_bytes: usize,
    loop_region_bytes: usize,
    chunk_index: u64,
    model: Option<&'a str>,
    session_id: Option<&'a str>,
    conv_id: Option<&'a str>,
    turn_idx: Option<&'a str>,
}

#[derive(Serialize)]
struct RequestSnapshot<'a> {
    model: &'a Option<String>,
    temperature: Option<f32>,
    top_p: Option<f32>,
    max_output_tokens: Option<u32>,
    reasoning_effort: Option<String>,
    x_grok_session_id: &'a Option<String>,
    x_grok_conv_id: &'a Option<String>,
    x_grok_req_id: &'a Option<String>,
    x_grok_turn_idx: &'a Option<String>,
    prompt_cache_key: &'a Option<String>,
    items: &'a [ConversationItem],
    tools: &'a [xai_grok_sampling_types::ToolSpec],
}

pub(crate) fn dump_enabled() -> bool {
    match std::env::var("GROK_TAIL_REPETITION_DUMP") {
        Ok(v) if v == "0" || v.eq_ignore_ascii_case("false") => false,
        Ok(_) => true,
        Err(_) => !cfg!(test),
    }
}

const DEFAULT_MAX_DUMPS: usize = 30;

pub(crate) fn dump_root() -> PathBuf {
    if let Ok(dir) = std::env::var("GROK_TAIL_REPETITION_DUMP_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    grok_home().join("dumps").join("tail-repetition")
}

fn dump_max() -> Option<usize> {
    match std::env::var("GROK_TAIL_REPETITION_DUMP_MAX") {
        Ok(v) => match v.trim().parse::<usize>() {
            Ok(0) => None,
            Ok(n) => Some(n),
            Err(_) => Some(DEFAULT_MAX_DUMPS),
        },
        Err(_) => Some(DEFAULT_MAX_DUMPS),
    }
}

fn grok_home() -> PathBuf {
    if let Ok(home) = std::env::var("GROK_HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home);
    }
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join(".grok")
}

/// Persist a server `response.doom_loop_check` abort.
/// Prefers the client exact/carousel cut when the accumulated text matches,
/// so a long-cycle scene still gets `cycle_unit.txt`.
pub(crate) fn dump_server_doom_loop(
    request_id: &RequestId,
    request: Option<&ConversationRequest>,
    chunk_index: u64,
    reasoning: &str,
    response_text: &str,
    trigger: &str,
) {
    if let Some(hit) = detect_thinking_tail_repetition(reasoning) {
        dump_tail_repetition(TailRepetitionDump {
            request_id,
            api_backend: "responses",
            channel: "thinking",
            hit: &hit,
            generated_full: reasoning,
            generated_kept: &hit.truncated,
            response_so_far: response_text,
            request,
            chunk_index,
            detector: Some("server_doom_loop"),
        });
        return;
    }
    if let Some(hit) = detect_response_tail_repetition(response_text) {
        dump_tail_repetition(TailRepetitionDump {
            request_id,
            api_backend: "responses",
            channel: "response",
            hit: &hit,
            generated_full: response_text,
            generated_kept: &hit.truncated,
            response_so_far: response_text,
            request,
            chunk_index,
            detector: Some("server_doom_loop"),
        });
        return;
    }
    let (channel, generated) = if !reasoning.is_empty() {
        ("thinking", reasoning)
    } else {
        ("response", response_text)
    };
    let hit = TailRepetitionHit {
        period_chars: 0,
        repeats: 0,
        truncated: generated.to_string(),
        cut_byte_offset: 0,
        phrases: Vec::new(),
        cycle_unit: None,
        signal: xai_grok_sampling_types::DoomLoopSignal::parse(trigger),
    };
    dump_tail_repetition(TailRepetitionDump {
        request_id,
        api_backend: "responses",
        channel,
        hit: &hit,
        generated_full: generated,
        generated_kept: generated,
        response_so_far: response_text,
        request,
        chunk_index,
        detector: Some("server_doom_loop"),
    });
}

/// Persist the truncation scene. Failures are logged and ignored.
pub(crate) fn dump_tail_repetition(dump: TailRepetitionDump<'_>) -> Option<PathBuf> {
    if !dump_enabled() {
        return None;
    }
    match dump_tail_repetition_inner(dump) {
        Ok(path) => {
            tracing::warn!(
                path = %path.display(),
                "wrote local tail-repetition snapshot"
            );
            Some(path)
        }
        Err(err) => {
            tracing::warn!(error = %err, "failed to write tail-repetition snapshot");
            None
        }
    }
}

fn dump_tail_repetition_inner(dump: TailRepetitionDump<'_>) -> std::io::Result<PathBuf> {
    let ts = Utc::now().format("%Y%m%dT%H%M%SZ");
    let id = sanitize_component(&dump.request_id.to_string());
    let dir = dump_root().join(format!("{ts}_{id}"));
    fs::create_dir_all(&dir)?;

    let cut = dump.hit.cut_byte_offset.min(dump.generated_full.len());
    let loop_region = dump.generated_full.get(cut..).unwrap_or("");
    let model = dump.request.and_then(|r| r.model.as_deref());

    let meta = DumpMeta {
        dumped_at: Utc::now().to_rfc3339(),
        request_id: dump.request_id.to_string(),
        api_backend: dump.api_backend,
        channel: dump.channel,
        detector: dump.detector.unwrap_or_else(|| dump.hit.detector_kind()),
        signal: dump.hit.signal.raw.as_str(),
        period_chars: dump.hit.period_chars,
        repeats: dump.hit.repeats,
        cut_byte_offset: cut,
        generated_full_bytes: dump.generated_full.len(),
        generated_full_chars: dump.generated_full.chars().count(),
        generated_kept_bytes: dump.generated_kept.len(),
        loop_region_bytes: loop_region.len(),
        chunk_index: dump.chunk_index,
        model,
        session_id: dump.request.and_then(|r| r.x_grok_session_id.as_deref()),
        conv_id: dump.request.and_then(|r| r.x_grok_conv_id.as_deref()),
        turn_idx: dump.request.and_then(|r| r.x_grok_turn_idx.as_deref()),
    };

    write_file(&dir.join("README.txt"), README.as_bytes())?;
    write_json(&dir.join("meta.json"), &meta)?;
    write_json(&dir.join("phrases.json"), &dump.hit.phrases)?;
    if let Some(unit) = dump.hit.cycle_unit.as_deref() {
        write_file(&dir.join("cycle_unit.txt"), unit.as_bytes())?;
    }
    write_file(
        &dir.join("generated_full.txt"),
        dump.generated_full.as_bytes(),
    )?;
    write_file(
        &dir.join("generated_kept.txt"),
        dump.generated_kept.as_bytes(),
    )?;
    write_file(&dir.join("loop_region.txt"), loop_region.as_bytes())?;
    write_file(
        &dir.join("response_so_far.txt"),
        dump.response_so_far.as_bytes(),
    )?;

    if let Some(request) = dump.request {
        write_file(
            &dir.join("context_text.txt"),
            render_context_text(request).as_bytes(),
        )?;
        let snapshot = RequestSnapshot {
            model: &request.model,
            temperature: request.temperature,
            top_p: request.top_p,
            max_output_tokens: request.max_output_tokens,
            reasoning_effort: request
                .reasoning_effort
                .as_ref()
                .map(|effort| effort.as_ref().to_string()),
            x_grok_session_id: &request.x_grok_session_id,
            x_grok_conv_id: &request.x_grok_conv_id,
            x_grok_req_id: &request.x_grok_req_id,
            x_grok_turn_idx: &request.x_grok_turn_idx,
            prompt_cache_key: &request.prompt_cache_key,
            items: &request.items,
            tools: &request.tools,
        };
        write_json(&dir.join("request.json"), &snapshot)?;
    }

    prune_old_dumps(&dump_root(), &dir);
    Ok(dir)
}

fn prune_old_dumps(root: &Path, keep: &Path) {
    let Some(max) = dump_max() else {
        return;
    };
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    let mut dirs: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            if !path.is_dir() {
                return None;
            }
            let modified = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
            Some((modified, path))
        })
        .collect();
    dirs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let overflow = dirs.len().saturating_sub(max);
    for (_, path) in dirs
        .into_iter()
        .filter(|(_, path)| path != keep)
        .take(overflow)
    {
        if let Err(err) = fs::remove_dir_all(&path) {
            tracing::warn!(
                path = %path.display(),
                error = %err,
                "failed to prune old tail-repetition snapshot"
            );
        }
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> std::io::Result<()> {
    let body = serde_json::to_vec_pretty(value)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    write_file(path, &body)
}

fn write_file(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let mut file = fs::File::create(path)?;
    file.write_all(bytes)?;
    Ok(())
}

fn sanitize_component(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "request".to_string()
    } else {
        cleaned
    }
}

fn render_context_text(request: &ConversationRequest) -> String {
    let mut out = String::new();
    for (i, item) in request.items.iter().enumerate() {
        if i > 0 {
            out.push_str("\n\n");
        }
        match item {
            ConversationItem::System(s) => {
                out.push_str("### system\n");
                out.push_str(s.content.as_ref());
            }
            ConversationItem::User(u) => {
                out.push_str("### user\n");
                append_parts(&mut out, &u.content);
            }
            ConversationItem::Assistant(a) => {
                out.push_str("### assistant\n");
                out.push_str(a.content.as_ref());
                for call in &a.tool_calls {
                    out.push_str("\n[tool_call ");
                    out.push_str(&call.name);
                    out.push_str("]\n");
                    out.push_str(call.arguments.as_ref());
                }
            }
            ConversationItem::ToolResult(t) => {
                out.push_str("### tool_result ");
                out.push_str(&t.tool_call_id);
                out.push('\n');
                out.push_str(t.content.as_ref());
            }
            ConversationItem::BackendToolCall(b) => {
                out.push_str("### backend_tool_call\n");
                out.push_str(&b.text_summary());
            }
            ConversationItem::Reasoning(r) => {
                out.push_str("### reasoning\n");
                for part in &r.summary {
                    let xai_grok_sampling_types::rs::SummaryPart::SummaryText(st) = part;
                    out.push_str(&st.text);
                    out.push('\n');
                }
            }
        }
    }
    out
}

fn append_parts(out: &mut String, parts: &[ContentPart]) {
    for part in parts {
        match part {
            ContentPart::Text { text } => out.push_str(text),
            ContentPart::Image { .. } => out.push_str("[image]"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use xai_grok_sampling_types::{ConversationItem, detect_thinking_tail_repetition};

    static DUMP_ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn writes_snapshot_files() {
        let _guard = DUMP_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("grok-tail-dump-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        unsafe {
            std::env::set_var("GROK_TAIL_REPETITION_DUMP", "1");
            std::env::set_var("GROK_TAIL_REPETITION_DUMP_DIR", &tmp);
        }
        let mut body = String::from("prefix investigation.\n\n");
        let greps = [
            "Hmm — I'll grep repo-wide for sqrtInvInertia.\n\n",
            "I'm emitting the grep now.\n\n",
            "I need to break the loop. Emitting the grep for sqrtInvInertia.\n\n",
        ];
        for i in 0..8 {
            body.push_str(
                "Hmm — OK.\n\nHmm — done.\n\nHmm — writing.\n\nHmm — final.\n\nLet me emit.\n\n",
            );
            body.push_str(greps[i % greps.len()]);
        }
        let hit = detect_thinking_tail_repetition(&body).expect("carousel");
        let request = ConversationRequest {
            model: Some("deepseek-v4.1-flash-1017".into()),
            items: vec![ConversationItem::user("continue the debug")],
            x_grok_session_id: Some("sess-1".into()),
            ..Default::default()
        };
        let path = dump_tail_repetition(TailRepetitionDump {
            request_id: &RequestId::from("req-abc"),
            api_backend: "responses",
            channel: "thinking",
            hit: &hit,
            generated_full: &body,
            generated_kept: &hit.truncated,
            response_so_far: "",
            request: Some(&request),
            chunk_index: 12,
            detector: None,
        })
        .expect("dump");
        assert!(path.join("meta.json").is_file());
        assert!(path.join("generated_full.txt").is_file());
        assert!(path.join("loop_region.txt").is_file());
        assert!(path.join("request.json").is_file());
        assert!(path.join("context_text.txt").is_file());
        let context = fs::read_to_string(path.join("context_text.txt")).unwrap();
        assert!(context.contains("continue the debug"));
        let loop_region = fs::read_to_string(path.join("loop_region.txt")).unwrap();
        assert!(loop_region.contains("Let me emit."));
        let meta = fs::read_to_string(path.join("meta.json")).unwrap();
        assert!(meta.contains("phrase_carousel"));
        let _ = fs::remove_dir_all(&tmp);
        unsafe {
            std::env::remove_var("GROK_TAIL_REPETITION_DUMP");
            std::env::remove_var("GROK_TAIL_REPETITION_DUMP_DIR");
        }
    }

    #[test]
    fn writes_exact_long_cycle_unit() {
        let _guard = DUMP_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("grok-tail-dump-exact-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        unsafe {
            std::env::set_var("GROK_TAIL_REPETITION_DUMP", "1");
            std::env::set_var("GROK_TAIL_REPETITION_DUMP_DIR", &tmp);
        }
        let unit = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWX";
        let unit = format!("{unit}XXXX");
        let body = unit.repeat(4);
        let hit = xai_grok_sampling_types::detect_response_tail_repetition(&body).expect("cycle");
        let path = dump_tail_repetition(TailRepetitionDump {
            request_id: &RequestId::from("req-exact"),
            api_backend: "chat_completions",
            channel: "response",
            hit: &hit,
            generated_full: &body,
            generated_kept: &hit.truncated,
            response_so_far: &body,
            request: None,
            chunk_index: 4,
            detector: None,
        })
        .expect("dump");
        let cycle = fs::read_to_string(path.join("cycle_unit.txt")).unwrap();
        assert_eq!(cycle, unit);
        let meta = fs::read_to_string(path.join("meta.json")).unwrap();
        assert!(meta.contains("exact_cycle"));
        let _ = fs::remove_dir_all(&tmp);
        unsafe {
            std::env::remove_var("GROK_TAIL_REPETITION_DUMP");
            std::env::remove_var("GROK_TAIL_REPETITION_DUMP_DIR");
        }
    }

    #[test]
    fn prunes_oldest_dumps_beyond_max() {
        let _guard = DUMP_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("grok-tail-dump-prune-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();
        for name in ["old-a", "old-b", "old-c"] {
            fs::create_dir_all(tmp.join(name)).unwrap();
        }
        unsafe {
            std::env::set_var("GROK_TAIL_REPETITION_DUMP", "1");
            std::env::set_var("GROK_TAIL_REPETITION_DUMP_DIR", &tmp);
            std::env::set_var("GROK_TAIL_REPETITION_DUMP_MAX", "2");
        }
        let unit = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEFGHIJKLMNOPQRSTUVWX";
        let unit = format!("{unit}XXXX");
        let body = unit.repeat(4);
        let hit = xai_grok_sampling_types::detect_response_tail_repetition(&body).expect("cycle");
        let path = dump_tail_repetition(TailRepetitionDump {
            request_id: &RequestId::from("req-prune"),
            api_backend: "responses",
            channel: "thinking",
            hit: &hit,
            generated_full: &body,
            generated_kept: &hit.truncated,
            response_so_far: "",
            request: None,
            chunk_index: 1,
            detector: None,
        })
        .expect("dump");
        let remaining: Vec<_> = fs::read_dir(&tmp)
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(remaining.len(), 2, "kept {remaining:?}");
        assert!(path.is_dir());
        assert!(
            remaining.iter().any(|n| n == path.file_name().unwrap()),
            "newest dump must survive prune"
        );
        let _ = fs::remove_dir_all(&tmp);
        unsafe {
            std::env::remove_var("GROK_TAIL_REPETITION_DUMP");
            std::env::remove_var("GROK_TAIL_REPETITION_DUMP_DIR");
            std::env::remove_var("GROK_TAIL_REPETITION_DUMP_MAX");
        }
    }
}
