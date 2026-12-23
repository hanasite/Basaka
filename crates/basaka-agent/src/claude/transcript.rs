//! Incremental Claude Code transcript (jsonl) reader and signal bridge.
//!
//! Transcript path: `<CLAUDE_CONFIG_DIR>/projects/<cwd-slug>/<session-id>.jsonl`.
//! Subagent transcripts live at
//! `<CLAUDE_CONFIG_DIR>/projects/<cwd-slug>/<session-id>/subagents/agent-<id>.jsonl`.
//!
//! Only whitelisted record types (`user`, `assistant`, `system`) are parsed;
//! all other record types (`attachment`, `api-request*`, `queue-operation`,
//! etc.) and unknown content blocks are ignored.

use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use basaka_core::error::BasakaError;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::claude::hooks::tool_input_digest;
use crate::signal::AgentSignal;

/// Record types parsed from transcripts.
pub const TRANSCRIPT_RECORD_WHITELIST: [&str; 3] = ["user", "assistant", "system"];

/// Converts a cwd path into Claude Code's project directory slug.
///
/// Probe sec. 5.1: every non-alphanumeric character of the absolute cwd path is
/// replaced by `-`, case preserved (`C:\Users\x` -> `C--Users-x`).
/// Non-ASCII characters are also replaced by `-` [pending verification];
/// long-path truncation/hash behavior is unverified.
pub fn cwd_slug(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

pub fn projects_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("projects")
}

pub fn session_project_dir(config_dir: &Path, cwd_slug: &str) -> PathBuf {
    projects_dir(config_dir).join(cwd_slug)
}

/// Returns `<config_dir>/projects/<cwd_slug>/<session_id>.jsonl`.
pub fn find_session_file(config_dir: &Path, cwd_slug: &str, session_id: &str) -> PathBuf {
    session_project_dir(config_dir, cwd_slug).join(format!("{session_id}.jsonl"))
}

/// Convenience wrapper computing the slug from a raw cwd path.
pub fn find_session_file_for_cwd(config_dir: &Path, cwd: &str, session_id: &str) -> PathBuf {
    find_session_file(config_dir, &cwd_slug(cwd), session_id)
}

/// Returns `<config_dir>/projects/<cwd_slug>/<session_id>/subagents`.
pub fn subagent_dir(config_dir: &Path, cwd_slug: &str, session_id: &str) -> PathBuf {
    session_project_dir(config_dir, cwd_slug)
        .join(session_id)
        .join("subagents")
}

fn subagent_file_name(agent_id: &str, extension: &str) -> String {
    if agent_id.starts_with("agent-") {
        format!("{agent_id}.{extension}")
    } else {
        format!("agent-{agent_id}.{extension}")
    }
}

pub fn subagent_file_path(
    config_dir: &Path,
    cwd_slug: &str,
    session_id: &str,
    agent_id: &str,
) -> PathBuf {
    subagent_dir(config_dir, cwd_slug, session_id).join(subagent_file_name(agent_id, "jsonl"))
}

pub fn subagent_meta_path(
    config_dir: &Path,
    cwd_slug: &str,
    session_id: &str,
    agent_id: &str,
) -> PathBuf {
    subagent_dir(config_dir, cwd_slug, session_id).join(subagent_file_name(agent_id, "meta.json"))
}

/// Lists `agent-*.jsonl` subagent transcript files for a session, sorted.
/// Missing directory yields an empty list.
pub fn find_subagent_files(config_dir: &Path, cwd_slug: &str, session_id: &str) -> Vec<PathBuf> {
    let dir = subagent_dir(config_dir, cwd_slug, session_id);
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("agent-") && name.ends_with(".jsonl"))
        })
        .collect();
    files.sort();
    files
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptRecordKind {
    User,
    Assistant,
    System,
}

/// Extracted content block from a message. Unknown block types (thinking,
/// etc.) are dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TranscriptContent {
    Text {
        text: String,
    },
    ToolUse {
        id: String,
        name: String,
        #[serde(default)]
        input: Value,
    },
    ToolResult {
        tool_use_id: String,
        #[serde(default)]
        content: Value,
    },
}

/// Whitelisted transcript record with the fields Basaka consumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptRecord {
    pub kind: TranscriptRecordKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uuid: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_uuid: Option<String>,
    #[serde(default)]
    pub is_sidechain: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp: Option<DateTime<Utc>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<TranscriptContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subtype: Option<String>,
}

fn parse_content_block(block: &Value) -> Option<TranscriptContent> {
    let kind = block.get("type").and_then(Value::as_str)?;
    match kind {
        "text" => Some(TranscriptContent::Text {
            text: block
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        }),
        "tool_use" => Some(TranscriptContent::ToolUse {
            id: block
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            name: block
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            input: block.get("input").cloned().unwrap_or(Value::Null),
        }),
        "tool_result" => Some(TranscriptContent::ToolResult {
            tool_use_id: block
                .get("tool_use_id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
            content: block.get("content").cloned().unwrap_or(Value::Null),
        }),
        _ => None,
    }
}

fn parse_timestamp(value: &Value) -> Option<DateTime<Utc>> {
    let raw = value.get("timestamp").and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|parsed| parsed.with_timezone(&Utc))
}

/// Parses one decoded transcript JSON value. Returns `None` for record types
/// outside the whitelist.
pub fn parse_transcript_value(value: &Value) -> Option<TranscriptRecord> {
    let kind = match value.get("type").and_then(Value::as_str)? {
        "user" => TranscriptRecordKind::User,
        "assistant" => TranscriptRecordKind::Assistant,
        "system" => TranscriptRecordKind::System,
        _ => return None,
    };
    let message = value.get("message");
    let role = message
        .and_then(|m| m.get("role"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let content = match message.and_then(|m| m.get("content")) {
        Some(Value::String(text)) => vec![TranscriptContent::Text { text: text.clone() }],
        Some(Value::Array(blocks)) => blocks.iter().filter_map(parse_content_block).collect(),
        _ => Vec::new(),
    };
    let stop_reason = message
        .and_then(|m| m.get("stop_reason"))
        .and_then(Value::as_str)
        .map(str::to_string);
    Some(TranscriptRecord {
        kind,
        session_id: value
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_string),
        uuid: value
            .get("uuid")
            .and_then(Value::as_str)
            .map(str::to_string),
        parent_uuid: value
            .get("parentUuid")
            .and_then(Value::as_str)
            .map(str::to_string),
        is_sidechain: value
            .get("isSidechain")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        agent_id: value
            .get("agentId")
            .and_then(Value::as_str)
            .map(str::to_string),
        timestamp: parse_timestamp(value),
        cwd: value.get("cwd").and_then(Value::as_str).map(str::to_string),
        role,
        stop_reason,
        content,
        subtype: value
            .get("subtype")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

/// Parses a single jsonl line. Unknown record types return `Ok(None)`;
/// malformed JSON returns an error.
pub fn parse_transcript_line(line: &str) -> Result<Option<TranscriptRecord>, BasakaError> {
    let value: Value = serde_json::from_str(line)?;
    Ok(parse_transcript_value(&value))
}

/// Parses a whole jsonl string, ignoring unknown record types.
pub fn parse_transcript_jsonl(jsonl: &str) -> Vec<TranscriptRecord> {
    jsonl
        .lines()
        .filter_map(|line| parse_transcript_line(line).ok().flatten())
        .collect()
}

/// Incremental jsonl reader tailing a transcript file from a byte offset.
///
/// Only complete newline-terminated lines are consumed; a trailing partial
/// line stays unread until the next call. Malformed lines are skipped and
/// counted in [`TranscriptTail::skipped_lines`]. A missing file is treated as
/// empty; a shrinking file resets the offset to zero.
#[derive(Debug, Clone)]
pub struct TranscriptTail {
    path: PathBuf,
    offset: u64,
    skipped_lines: usize,
}

impl TranscriptTail {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            offset: 0,
            skipped_lines: 0,
        }
    }

    pub fn at_offset(path: impl Into<PathBuf>, offset: u64) -> Self {
        Self {
            path: path.into(),
            offset,
            skipped_lines: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn skipped_lines(&self) -> usize {
        self.skipped_lines
    }

    /// Positions the reader at the current end of file without reading.
    pub fn seek_to_end(&mut self) -> Result<u64, BasakaError> {
        self.offset = match std::fs::metadata(&self.path) {
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == ErrorKind::NotFound => 0,
            Err(err) => return Err(err.into()),
        };
        Ok(self.offset)
    }

    /// Reads newly appended complete lines and returns whitelisted records.
    pub fn read_new(&mut self) -> Result<Vec<TranscriptRecord>, BasakaError> {
        let mut file = match File::open(&self.path) {
            Ok(file) => file,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(err) => return Err(err.into()),
        };
        let len = file.metadata()?.len();
        if len < self.offset {
            self.offset = 0;
        }
        file.seek(SeekFrom::Start(self.offset))?;
        let mut buf = Vec::new();
        file.read_to_end(&mut buf)?;
        let Some(last_newline) = buf.iter().rposition(|byte| *byte == b'\n') else {
            return Ok(Vec::new());
        };
        let complete = &buf[..=last_newline];
        let mut records = Vec::new();
        for line in complete.split(|byte| *byte == b'\n') {
            let line = match std::str::from_utf8(line) {
                Ok(text) => text.trim(),
                Err(_) => {
                    self.skipped_lines += 1;
                    continue;
                }
            };
            if line.is_empty() {
                continue;
            }
            match parse_transcript_line(line) {
                Ok(Some(record)) => records.push(record),
                Ok(None) => {}
                Err(_) => self.skipped_lines += 1,
            }
        }
        self.offset += complete.len() as u64;
        Ok(records)
    }
}

/// Maps transcript records to normalized signals.
///
/// The transcript is the fallback channel when hooks go silent, so it
/// approximates turn boundaries: a user text message starts a turn, assistant
/// `tool_use` blocks request tools, matching `tool_result` blocks finish them,
/// and an assistant record with `stop_reason == "end_turn"` completes a turn.
pub fn transcript_records_to_signals(records: &[TranscriptRecord]) -> Vec<AgentSignal> {
    let mut signals = Vec::new();
    let mut tool_names: HashMap<&str, &str> = HashMap::new();
    for record in records {
        match record.kind {
            TranscriptRecordKind::User => {
                let has_text = record
                    .content
                    .iter()
                    .any(|block| matches!(block, TranscriptContent::Text { .. }));
                if has_text {
                    signals.push(AgentSignal::TurnStarted);
                }
                for block in &record.content {
                    if let TranscriptContent::ToolResult { tool_use_id, .. } = block {
                        if let Some(name) = tool_names.get(tool_use_id.as_str()) {
                            signals.push(AgentSignal::ToolFinished {
                                name: (*name).to_string(),
                            });
                        }
                    }
                }
            }
            TranscriptRecordKind::Assistant => {
                for block in &record.content {
                    if let TranscriptContent::ToolUse { id, name, input } = block {
                        tool_names.insert(id.as_str(), name.as_str());
                        signals.push(AgentSignal::ToolRequested {
                            name: name.clone(),
                            input_digest: tool_input_digest(input),
                        });
                    }
                }
                if record.stop_reason.as_deref() == Some("end_turn") {
                    signals.push(AgentSignal::TurnCompleted);
                }
            }
            TranscriptRecordKind::System => {
                signals.push(AgentSignal::Raw {
                    kind: "system".into(),
                    summary: record
                        .subtype
                        .clone()
                        .unwrap_or_else(|| "system".to_string()),
                });
            }
        }
    }
    signals
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude::hooks::parse_hook_envelope;
    use serde_json::json;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    const RECORD_USER: &str = include_str!("../../tests/fixtures/transcript/record-user.json");
    const RECORD_ASSISTANT_TEXT: &str =
        include_str!("../../tests/fixtures/transcript/record-assistant-text.json");
    const RECORD_ASSISTANT_TOOL_USE: &str =
        include_str!("../../tests/fixtures/transcript/record-assistant-tool_use.json");
    const RECORD_USER_TOOL_RESULT: &str =
        include_str!("../../tests/fixtures/transcript/record-user-tool_result.json");
    const RECORD_SYSTEM: &str = include_str!("../../tests/fixtures/transcript/record-system.json");
    const RECORD_ATTACHMENT: &str =
        include_str!("../../tests/fixtures/transcript/record-attachment.json");
    const RECORD_API_REQUEST: &str =
        include_str!("../../tests/fixtures/transcript/record-api-request.json");
    const SUBAGENT_FIRST: &str =
        include_str!("../../tests/fixtures/transcript/subagent-first-records.json");

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let mut dir = std::env::temp_dir();
            dir.push(format!(
                "basaka-agent-transcript-{name}-{}-{}",
                std::process::id(),
                TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn parse_fixture(raw: &str) -> TranscriptRecord {
        let value: Value = serde_json::from_str(raw).unwrap();
        parse_transcript_value(&value).unwrap()
    }

    #[test]
    fn parses_user_record_fixture() {
        let record = parse_fixture(RECORD_USER);
        assert_eq!(record.kind, TranscriptRecordKind::User);
        assert_eq!(
            record.session_id.as_deref(),
            Some("e49465a1-2e15-4212-a0de-b621e8ac8158")
        );
        assert_eq!(
            record.uuid.as_deref(),
            Some("b2f082f9-a7c7-42ab-b773-d1d51b9d4a79")
        );
        assert_eq!(record.parent_uuid, None);
        assert!(!record.is_sidechain);
        assert_eq!(record.role.as_deref(), Some("user"));
        assert!(record.timestamp.is_some());
        assert_eq!(record.stop_reason, None);
        assert_eq!(record.content.len(), 1);
        match &record.content[0] {
            TranscriptContent::Text { text } => {
                assert!(text.starts_with("Use the Write tool to create hello.txt"));
            }
            other => panic!("unexpected content: {other:?}"),
        }
    }

    #[test]
    fn parses_assistant_text_and_tool_use_fixtures() {
        let text = parse_fixture(RECORD_ASSISTANT_TEXT);
        assert_eq!(text.kind, TranscriptRecordKind::Assistant);
        assert_eq!(text.role.as_deref(), Some("assistant"));
        assert_eq!(text.stop_reason.as_deref(), Some("end_turn"));
        assert_eq!(
            text.content,
            vec![TranscriptContent::Text {
                text: "DONE".into()
            }]
        );
        assert_eq!(
            text.parent_uuid.as_deref(),
            Some("b89d599d-56f2-4bd6-9400-84f7834ef801")
        );
        assert!(text.timestamp.is_some());

        let tool = parse_fixture(RECORD_ASSISTANT_TOOL_USE);
        assert_eq!(tool.stop_reason.as_deref(), Some("tool_use"));
        assert_eq!(tool.content.len(), 1);
        match &tool.content[0] {
            TranscriptContent::ToolUse { id, name, input } => {
                assert_eq!(id, "call_00_JS7Ep82BKOyjtyeixuUP9917");
                assert_eq!(name, "Write");
                assert!(input["file_path"].as_str().unwrap().ends_with("hello.txt"));
            }
            other => panic!("unexpected content: {other:?}"),
        }
    }

    #[test]
    fn parses_user_tool_result_and_system_fixtures() {
        let result = parse_fixture(RECORD_USER_TOOL_RESULT);
        assert_eq!(result.kind, TranscriptRecordKind::User);
        assert_eq!(result.content.len(), 1);
        match &result.content[0] {
            TranscriptContent::ToolResult {
                tool_use_id,
                content,
            } => {
                assert_eq!(tool_use_id, "call_00_JS7Ep82BKOyjtyeixuUP9917");
                assert!(content
                    .as_str()
                    .unwrap()
                    .starts_with("File created successfully"));
            }
            other => panic!("unexpected content: {other:?}"),
        }

        let system = parse_fixture(RECORD_SYSTEM);
        assert_eq!(system.kind, TranscriptRecordKind::System);
        assert_eq!(system.subtype.as_deref(), Some("stop_hook_summary"));
        assert_eq!(system.content, vec![]);
    }

    #[test]
    fn unknown_record_types_are_skipped() {
        for raw in [
            RECORD_ATTACHMENT,
            RECORD_API_REQUEST,
            r#"{"type":"queue-operation","sessionId":"s","operation":"enqueue"}"#,
            r#"{"type":"api-request-blob","sessionId":"s"}"#,
            r#"{"type":"file-history-snapshot","sessionId":"s"}"#,
        ] {
            let value: Value = serde_json::from_str(raw).unwrap();
            assert!(parse_transcript_value(&value).is_none());
            assert!(parse_transcript_line(&raw.replace('\n', " "))
                .ok()
                .flatten()
                .is_none());
        }
    }

    #[test]
    fn unknown_content_blocks_are_dropped() {
        let value = json!({
            "type": "assistant",
            "sessionId": "s",
            "message": {
                "role": "assistant",
                "content": [
                    {"type": "thinking", "thinking": "secret thoughts"},
                    {"type": "text", "text": "hi"},
                    {"type": "server_tool_use", "id": "x"}
                ],
                "stop_reason": "end_turn"
            }
        });
        let record = parse_transcript_value(&value).unwrap();
        assert_eq!(
            record.content,
            vec![TranscriptContent::Text { text: "hi".into() }]
        );
    }

    #[test]
    fn subagent_first_records_parse_user_and_skip_attachment() {
        let values: Vec<Value> = serde_json::from_str(SUBAGENT_FIRST).unwrap();
        assert_eq!(values.len(), 2);
        let first = parse_transcript_value(&values[0]).unwrap();
        assert_eq!(first.kind, TranscriptRecordKind::User);
        assert!(first.is_sidechain);
        assert_eq!(first.agent_id.as_deref(), Some("adb464d7e80dd5736"));
        assert_eq!(
            first.session_id.as_deref(),
            Some("fa89895e-35a6-45ad-8436-efe8bd8d9f72")
        );
        assert_eq!(
            first.content,
            vec![TranscriptContent::Text {
                text: "Reply with exactly: SUB".into()
            }]
        );
        assert!(parse_transcript_value(&values[1]).is_none());
    }

    #[test]
    fn cwd_slug_matches_probe_observations() {
        assert_eq!(
            cwd_slug(r"C:\Users\kakun\AppData\Local\Temp\basaka-probe-work\repo1"),
            "C--Users-kakun-AppData-Local-Temp-basaka-probe-work-repo1"
        );
        assert_eq!(
            cwd_slug(r"C:\Users\kakun\AppData\Local\Temp\basaka-probe-work\repo1\sub\dir"),
            "C--Users-kakun-AppData-Local-Temp-basaka-probe-work-repo1-sub-dir"
        );
        assert_eq!(cwd_slug("C:\\a\\repo_3 x"), "C--a-repo-3-x");
        assert_eq!(cwd_slug("/home/user/my.repo"), "-home-user-my-repo");
        assert_eq!(cwd_slug("C:/Users/kakun"), "C--Users-kakun");
    }

    #[test]
    fn session_and_subagent_paths_follow_probe_layout() {
        let config = Path::new("/tmp/cfg");
        let cwd = r"C:\Users\kakun\AppData\Local\Temp\basaka-probe-work\repo1";
        let slug = cwd_slug(cwd);
        let session = "e49465a1-2e15-4212-a0de-b621e8ac8158";
        let expected = Path::new("/tmp/cfg")
            .join("projects")
            .join("C--Users-kakun-AppData-Local-Temp-basaka-probe-work-repo1")
            .join(format!("{session}.jsonl"));
        assert_eq!(find_session_file(config, &slug, session), expected);
        assert_eq!(find_session_file_for_cwd(config, cwd, session), expected);

        let sub = subagent_file_path(config, &slug, session, "adb464d7e80dd5736");
        assert_eq!(
            sub,
            Path::new("/tmp/cfg")
                .join("projects")
                .join("C--Users-kakun-AppData-Local-Temp-basaka-probe-work-repo1")
                .join(session)
                .join("subagents")
                .join("agent-adb464d7e80dd5736.jsonl")
        );
        assert_eq!(
            subagent_file_path(config, &slug, session, "agent-adb464d7e80dd5736"),
            sub
        );
        assert_eq!(
            subagent_meta_path(config, &slug, session, "adb464d7e80dd5736"),
            sub.with_file_name("agent-adb464d7e80dd5736.meta.json")
        );
    }

    #[test]
    fn subagent_discovery_lists_jsonl_files_sorted() {
        let temp = TempDir::new("subagents");
        let config = temp.path();
        let dir = subagent_dir(config, "slug", "sid");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("agent-bbb.jsonl"), "{}\n").unwrap();
        fs::write(dir.join("agent-aaa.jsonl"), "{}\n").unwrap();
        fs::write(dir.join("agent-aaa.meta.json"), "{}").unwrap();
        fs::write(dir.join("other.jsonl"), "{}\n").unwrap();
        let files = find_subagent_files(config, "slug", "sid");
        assert_eq!(
            files,
            vec![dir.join("agent-aaa.jsonl"), dir.join("agent-bbb.jsonl")]
        );
        assert!(find_subagent_files(config, "missing-slug", "sid").is_empty());
    }

    #[test]
    fn incremental_tail_reads_appends_and_partial_lines() {
        let temp = TempDir::new("tail");
        let path = temp.path().join("session.jsonl");
        let user =
            serde_json::to_string(&serde_json::from_str::<Value>(RECORD_USER).unwrap()).unwrap();
        let attachment =
            serde_json::to_string(&serde_json::from_str::<Value>(RECORD_ATTACHMENT).unwrap())
                .unwrap();
        let assistant = serde_json::to_string(
            &serde_json::from_str::<Value>(RECORD_ASSISTANT_TOOL_USE).unwrap(),
        )
        .unwrap();

        let mut tail = TranscriptTail::new(&path);
        assert!(tail.read_new().unwrap().is_empty());
        assert_eq!(tail.offset(), 0);

        fs::write(&path, format!("{user}\n{attachment}\n")).unwrap();
        let records = tail.read_new().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind, TranscriptRecordKind::User);
        assert_eq!(tail.skipped_lines(), 0);
        let offset_after_first = tail.offset();
        assert_eq!(
            offset_after_first,
            (user.len() + attachment.len() + 2) as u64
        );

        // No new data -> nothing, offset unchanged.
        assert!(tail.read_new().unwrap().is_empty());
        assert_eq!(tail.offset(), offset_after_first);

        // Partial line without newline is not consumed yet.
        let half = &assistant[..assistant.len() / 2];
        fs::write(&path, format!("{user}\n{attachment}\n{half}")).unwrap();
        assert!(tail.read_new().unwrap().is_empty());
        assert_eq!(tail.offset(), offset_after_first);

        // Completing the line yields the record.
        fs::write(&path, format!("{user}\n{attachment}\n{assistant}\n")).unwrap();
        let records = tail.read_new().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind, TranscriptRecordKind::Assistant);

        // Malformed line is skipped and counted.
        fs::write(
            &path,
            format!("{user}\n{attachment}\n{assistant}\nnot-json\n"),
        )
        .unwrap();
        assert!(tail.read_new().unwrap().is_empty());
        assert_eq!(tail.skipped_lines(), 1);
    }

    #[test]
    fn incremental_tail_handles_truncation_and_seek_to_end() {
        let temp = TempDir::new("tail2");
        let path = temp.path().join("session.jsonl");
        fs::write(
            &path,
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"hi\"}}\n",
        )
        .unwrap();
        let mut tail = TranscriptTail::new(&path);
        assert_eq!(tail.read_new().unwrap().len(), 1);
        let long_len = fs::metadata(&path).unwrap().len();

        // Rewrite with shorter content -> reader resets offset to 0.
        fs::write(&path, "{\"type\":\"assistant\",\"message\":{}}\n").unwrap();
        assert!(fs::metadata(&path).unwrap().len() < long_len);
        let records = tail.read_new().unwrap();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind, TranscriptRecordKind::Assistant);

        let mut end_tail = TranscriptTail::new(&path);
        let len = end_tail.seek_to_end().unwrap();
        assert_eq!(len, fs::metadata(&path).unwrap().len());
        assert!(end_tail.read_new().unwrap().is_empty());
        assert_eq!(
            TranscriptTail::at_offset(&path, 0)
                .read_new()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn transcript_records_convert_to_signals() {
        let user = parse_fixture(RECORD_USER);
        let tool_use = parse_fixture(RECORD_ASSISTANT_TOOL_USE);
        let tool_result = parse_fixture(RECORD_USER_TOOL_RESULT);
        let assistant_text = parse_fixture(RECORD_ASSISTANT_TEXT);
        let system = parse_fixture(RECORD_SYSTEM);
        let signals =
            transcript_records_to_signals(&[user, tool_use, tool_result, assistant_text, system]);
        assert_eq!(signals.len(), 5);
        assert_eq!(signals[0], AgentSignal::TurnStarted);
        match &signals[1] {
            AgentSignal::ToolRequested { name, input_digest } => {
                assert_eq!(name, "Write");
                assert!(input_digest.starts_with("sha256:"));
            }
            other => panic!("unexpected signal: {other:?}"),
        }
        assert_eq!(
            signals[2],
            AgentSignal::ToolFinished {
                name: "Write".into()
            }
        );
        assert_eq!(signals[3], AgentSignal::TurnCompleted);
        assert_eq!(
            signals[4],
            AgentSignal::Raw {
                kind: "system".into(),
                summary: "stop_hook_summary".into()
            }
        );
    }

    #[test]
    fn tool_result_without_known_tool_use_emits_no_tool_finished() {
        let result = parse_fixture(RECORD_USER_TOOL_RESULT);
        assert!(transcript_records_to_signals(&[result]).is_empty());
    }

    #[test]
    fn transcript_signals_match_hook_signal_for_same_write_tool() {
        let hook_raw = include_str!("../../tests/fixtures/hooks/PreToolUse-Write.json");
        let hook = parse_hook_envelope(hook_raw).unwrap();
        let hook_signals = crate::claude::hooks::hook_event_to_signals(&hook);
        let record = parse_fixture(RECORD_ASSISTANT_TOOL_USE);
        let transcript_signals = transcript_records_to_signals(&[record]);
        assert_eq!(hook_signals, transcript_signals);
    }
}
