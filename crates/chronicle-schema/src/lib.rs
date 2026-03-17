use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// ═══════════════════════════════════════════════════════════
// RUN — the unit of review
// ═══════════════════════════════════════════════════════════

/// A Run is a group of related Sessions that form one reviewable unit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub schema_version: String,

    pub run_type: RunType,

    pub project_path: String,
    pub repo_root: Option<String>,
    pub branch: Option<String>,

    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_seconds: u64,

    pub session_ids: Vec<Uuid>,
    pub stats: RunStats,
    pub outcome: RunOutcome,

    pub files_changed: Vec<AggregateFileChange>,
    pub unexplained_files: Vec<String>,

    pub ralph_prompt: Option<String>,
    pub team_info: Option<RunTeamInfo>,

    pub review: ReviewState,

    // AI-generated (v2, null in SLC)
    pub intent: Option<ExtractedIntent>,
    pub triage_score: Option<TriageScore>,
    pub summary: Option<String>,
}

impl Run {
    pub fn new(run_type: RunType, project_path: String) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            schema_version: "1.0.0".to_string(),
            run_type,
            project_path,
            repo_root: None,
            branch: None,
            started_at: now,
            ended_at: now,
            duration_seconds: 0,
            session_ids: vec![],
            stats: RunStats::default(),
            outcome: RunOutcome::Unknown,
            files_changed: vec![],
            unexplained_files: vec![],
            ralph_prompt: None,
            team_info: None,
            review: ReviewState::default(),
            intent: None,
            triage_score: None,
            summary: None,
        }
    }

    /// Derive a deterministic run ID from its constituent session IDs.
    /// Sorting ensures the same set of sessions always produces the same run ID.
    pub fn deterministic_id(session_ids: &[Uuid]) -> Uuid {
        let mut sorted: Vec<Uuid> = session_ids.to_vec();
        sorted.sort();
        let combined: String = sorted.iter().map(|id| id.to_string()).collect::<Vec<_>>().join(",");
        Uuid::new_v5(&CHRONICLE_NS, format!("run:{}", combined).as_bytes())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RunType {
    Interactive,
    RalphLoop,
    AgentTeam,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunStats {
    pub session_count: u32,
    pub total_files_changed: u32,
    pub total_lines_added: u32,
    pub total_lines_removed: u32,
    pub total_jj_commits: u32,
    pub total_commands: u32,
    pub sessions_passed: u32,
    pub sessions_failed: u32,
    pub sessions_incomplete: u32,
    pub total_tokens_in: u64,
    pub total_tokens_out: u64,
    pub compaction_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    AllPassed,
    PartialFailure { passed: u32, failed: u32 },
    AllFailed,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregateFileChange {
    pub path: String,
    pub change_type: ChangeType,
    pub touch_count: u32,
    pub session_ids: Vec<Uuid>,
    pub total_lines_added: u32,
    pub total_lines_removed: u32,
    pub discussed_in_conversation: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTeamInfo {
    pub lead_session_id: Uuid,
    pub teammates: Vec<TeammateInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeammateInfo {
    pub session_id: Uuid,
    pub spawn_prompt: Option<String>,
    pub file_ownership: Option<String>,
}

// ═══════════════════════════════════════════════════════════
// SESSION — the raw material
// ═══════════════════════════════════════════════════════════

/// A Chronicle Session — one Claude Code conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub schema_version: String,

    pub source_session_id: String,
    pub source: SessionSource,

    pub slug: Option<String>,

    pub project_path: String,
    pub repo_root: Option<String>,
    pub branch: Option<String>,

    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_seconds: u64,

    pub conversation: Vec<ConversationMessage>,
    pub files_read: Vec<FileAccess>,
    pub files_changed: Vec<FileChange>,
    pub diffs: Vec<DiffHunk>,
    pub commands: Vec<CommandExecution>,

    pub jj_changes: Vec<JjChange>,

    pub parent_session_id: Option<Uuid>,
    pub child_session_ids: Vec<Uuid>,

    pub run_id: Option<Uuid>,

    pub is_ralph_iteration: bool,
    pub ralph_iteration_index: Option<u32>,

    pub team: Option<AgentTeamInfo>,
    pub compactions: Vec<CompactionEvent>,

    pub outcome: SessionOutcome,

    // AI-generated (v2, null in SLC)
    pub intent: Option<ExtractedIntent>,
    pub triage_score: Option<TriageScore>,
    pub summary: Option<String>,

    pub review: ReviewState,
    pub token_usage: Option<TokenUsage>,

    #[serde(default)]
    pub source_meta: serde_json::Value,
}

/// Namespace UUID for Chronicle deterministic IDs (randomly generated, fixed).
const CHRONICLE_NS: Uuid = Uuid::from_bytes([
    0x7a, 0x3b, 0xc1, 0x0e, 0x4f, 0x2d, 0x4a, 0x8b,
    0x9c, 0x1d, 0x5e, 0x6f, 0x7a, 0x8b, 0x9c, 0x0d,
]);

impl Session {
    pub fn new(source_session_id: String, project_path: String) -> Self {
        let now = Utc::now();
        let id = Uuid::new_v5(
            &CHRONICLE_NS,
            format!("session:{}:{}", project_path, source_session_id).as_bytes(),
        );
        Self {
            id,
            schema_version: "1.0.0".to_string(),
            source_session_id,
            source: SessionSource {
                tool: SourceTool::ClaudeCode,
                version: None,
            },
            slug: None,
            project_path,
            repo_root: None,
            branch: None,
            started_at: now,
            ended_at: now,
            duration_seconds: 0,
            conversation: vec![],
            files_read: vec![],
            files_changed: vec![],
            diffs: vec![],
            commands: vec![],
            jj_changes: vec![],
            parent_session_id: None,
            child_session_ids: vec![],
            run_id: None,
            is_ralph_iteration: false,
            ralph_iteration_index: None,
            team: None,
            compactions: vec![],
            outcome: SessionOutcome::default(),
            intent: None,
            triage_score: None,
            summary: None,
            review: ReviewState::default(),
            token_usage: None,
            source_meta: serde_json::Value::Null,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionOutcome {
    Success,
    TestFailure,
    BuildFailure,
    Incomplete,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSource {
    pub tool: SourceTool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum SourceTool {
    ClaudeCode,
    Cursor,
    Windsurf,
    Copilot,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationMessage {
    pub index: usize,
    pub source_uuid: String,
    pub role: MessageRole,
    pub timestamp: DateTime<Utc>,
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub is_compact_summary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub tool_name: String,
    pub input: serde_json::Value,
    pub result: Option<String>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileAccess {
    pub path: String,
    pub read_count: u32,
    pub first_read_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub change_type: ChangeType,
    pub previous_path: Option<String>,
    pub lines_added: u32,
    pub lines_removed: u32,
    pub discussed_in_conversation: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeType {
    Created,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunk {
    pub path: String,
    pub diff: String,
    pub source: DiffSource,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DiffSource {
    Jj,
    Git,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JjChange {
    pub change_id: String,
    pub commit_id: String,
    pub description: String,
    pub timestamp: DateTime<Utc>,
    pub files: Vec<String>,
    pub lines_added: u32,
    pub lines_removed: u32,
    /// Which session this commit is attributed to. None if ambiguous.
    pub attributed_session_id: Option<Uuid>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandExecution {
    pub command: String,
    pub exit_code: Option<i32>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionEvent {
    pub timestamp: DateTime<Utc>,
    pub trigger: CompactionTrigger,
    pub pre_tokens: Option<u64>,
    pub last_message_uuid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CompactionTrigger {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTeamInfo {
    pub role: TeamRole,
    pub lead_session_id: Uuid,
    pub teammate_session_ids: Vec<Uuid>,
    pub spawn_prompt: Option<String>,
    pub file_ownership: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole {
    Lead,
    Teammate,
}

// --- AI-generated (v2) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedIntent {
    pub goal: String,
    pub constraints: Vec<String>,
    pub clarifications: Vec<Clarification>,
    pub confidence: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clarification {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriageScore {
    pub priority: u8,
    pub risk: u8,
    pub novelty: u8,
    pub coverage: u8,
    pub reasoning: String,
    pub needs_human_review: bool,
}

// --- Review ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewState {
    pub status: ReviewStatus,
    pub assignee: Option<String>,
    pub comments: Vec<ReviewComment>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    InReview,
    Approved,
    ChangesRequested,
    Skipped,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self {
            status: ReviewStatus::Pending,
            assignee: None,
            comments: vec![],
            completed_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: Uuid,
    pub author: String,
    pub text: String,
    pub timestamp: DateTime<Utc>,
    pub anchor: Option<CommentAnchor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentAnchor {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost_usd: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_minimal_session() -> Session {
        Session::new("test-session-001".to_string(), "/home/user/project".to_string())
    }

    fn make_full_session() -> Session {
        let now = Utc::now();
        let mut session = Session::new("full-session-001".to_string(), "/home/user/project".to_string());
        session.slug = Some("implement-auth".to_string());
        session.repo_root = Some("/home/user/project".to_string());
        session.branch = Some("main".to_string());
        session.duration_seconds = 300;
        session.conversation = vec![ConversationMessage {
            index: 0,
            source_uuid: "msg-001".to_string(),
            role: MessageRole::User,
            timestamp: now,
            text: "Add authentication".to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        }];
        session.files_changed = vec![FileChange {
            path: "src/auth.rs".to_string(),
            change_type: ChangeType::Created,
            previous_path: None,
            lines_added: 50,
            lines_removed: 0,
            discussed_in_conversation: Some(true),
        }];
        session.commands = vec![CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(0),
            stdout: Some("test result: ok".to_string()),
            stderr: None,
            timestamp: now,
            duration_ms: Some(1500),
        }];
        session.outcome = SessionOutcome::Success;
        session.token_usage = Some(TokenUsage {
            input_tokens: 5000,
            output_tokens: 2000,
            estimated_cost_usd: Some(0.03),
        });
        session
    }

    fn make_minimal_run() -> Run {
        Run::new(RunType::Interactive, "/home/user/project".to_string())
    }

    #[test]
    fn test_session_id_deterministic() {
        let s1 = Session::new("session-abc".to_string(), "/project".to_string());
        let s2 = Session::new("session-abc".to_string(), "/project".to_string());
        assert_eq!(s1.id, s2.id, "same inputs must produce same session id");
    }

    #[test]
    fn test_session_id_differs_for_different_inputs() {
        let s1 = Session::new("session-abc".to_string(), "/project".to_string());
        let s2 = Session::new("session-xyz".to_string(), "/project".to_string());
        assert_ne!(s1.id, s2.id);

        let s3 = Session::new("session-abc".to_string(), "/other".to_string());
        assert_ne!(s1.id, s3.id);
    }

    #[test]
    fn test_run_deterministic_id() {
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let id_b = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();

        let rid1 = Run::deterministic_id(&[id_a, id_b]);
        let rid2 = Run::deterministic_id(&[id_a, id_b]);
        assert_eq!(rid1, rid2, "same session ids must produce same run id");

        // Order shouldn't matter
        let rid3 = Run::deterministic_id(&[id_b, id_a]);
        assert_eq!(rid1, rid3, "order of session ids must not matter");
    }

    #[test]
    fn test_session_id_is_uuid_v5() {
        let s = Session::new("test-session".to_string(), "/project".to_string());
        assert_eq!(
            s.id.get_version().unwrap(),
            uuid::Version::Sha1,
            "session ID must be a v5 (SHA-1) UUID"
        );
    }

    #[test]
    fn test_run_deterministic_id_is_uuid_v5() {
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let rid = Run::deterministic_id(&[id_a]);
        assert_eq!(
            rid.get_version().unwrap(),
            uuid::Version::Sha1,
            "run deterministic ID must be a v5 (SHA-1) UUID"
        );
    }

    #[test]
    fn test_run_deterministic_id_differs() {
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let id_b = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
        let id_c = Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap();

        let rid1 = Run::deterministic_id(&[id_a, id_b]);
        let rid2 = Run::deterministic_id(&[id_a, id_c]);
        assert_ne!(rid1, rid2);
    }

    #[test]
    fn test_minimal_session() {
        let session = make_minimal_session();
        assert_eq!(session.schema_version, "1.0.0");
        assert_eq!(session.source_session_id, "test-session-001");
        assert_eq!(session.project_path, "/home/user/project");
        assert_eq!(session.outcome, SessionOutcome::Unknown);
        assert_eq!(session.review.status, ReviewStatus::Pending);
        assert!(session.conversation.is_empty());
        assert!(session.files_changed.is_empty());
        assert!(session.intent.is_none());
        assert!(session.triage_score.is_none());
        assert!(session.summary.is_none());
    }

    #[test]
    fn test_full_session() {
        let session = make_full_session();
        assert_eq!(session.slug.as_deref(), Some("implement-auth"));
        assert_eq!(session.outcome, SessionOutcome::Success);
        assert_eq!(session.conversation.len(), 1);
        assert_eq!(session.files_changed.len(), 1);
        assert_eq!(session.files_changed[0].lines_added, 50);
        assert!(session.token_usage.is_some());
    }

    #[test]
    fn test_minimal_run() {
        let run = make_minimal_run();
        assert_eq!(run.schema_version, "1.0.0");
        assert_eq!(run.run_type, RunType::Interactive);
        assert_eq!(run.outcome, RunOutcome::Unknown);
        assert_eq!(run.review.status, ReviewStatus::Pending);
        assert!(run.session_ids.is_empty());
        assert!(run.intent.is_none());
    }

    #[test]
    fn test_session_round_trip_serde() {
        let session = make_full_session();
        let json = serde_json::to_string_pretty(&session).expect("serialize");
        let deserialized: Session = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.id, session.id);
        assert_eq!(deserialized.source_session_id, session.source_session_id);
        assert_eq!(deserialized.outcome, session.outcome);
        assert_eq!(deserialized.slug, session.slug);
        assert_eq!(deserialized.files_changed.len(), session.files_changed.len());
        assert_eq!(deserialized.conversation.len(), session.conversation.len());
    }

    #[test]
    fn test_run_round_trip_serde() {
        let mut run = make_minimal_run();
        run.session_ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        run.stats.session_count = 2;
        run.outcome = RunOutcome::PartialFailure {
            passed: 1,
            failed: 1,
        };
        let json = serde_json::to_string_pretty(&run).expect("serialize");
        let deserialized: Run = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.id, run.id);
        assert_eq!(deserialized.session_ids.len(), 2);
        assert_eq!(
            deserialized.outcome,
            RunOutcome::PartialFailure {
                passed: 1,
                failed: 1
            }
        );
    }

    #[test]
    fn test_all_optional_none() {
        let session = make_minimal_session();
        assert!(session.slug.is_none());
        assert!(session.repo_root.is_none());
        assert!(session.branch.is_none());
        assert!(session.parent_session_id.is_none());
        assert!(session.run_id.is_none());
        assert!(session.ralph_iteration_index.is_none());
        assert!(session.team.is_none());
        assert!(session.intent.is_none());
        assert!(session.triage_score.is_none());
        assert!(session.summary.is_none());
        assert!(session.token_usage.is_none());

        // Verify it serializes/deserializes with all Nones
        let json = serde_json::to_string(&session).expect("serialize");
        let _: Session = serde_json::from_str(&json).expect("deserialize");
    }

    #[test]
    fn test_default_review_state() {
        let review = ReviewState::default();
        assert_eq!(review.status, ReviewStatus::Pending);
        assert!(review.assignee.is_none());
        assert!(review.comments.is_empty());
        assert!(review.completed_at.is_none());
    }

    #[test]
    fn test_default_session_outcome() {
        let outcome = SessionOutcome::default();
        assert_eq!(outcome, SessionOutcome::Unknown);
    }

    #[test]
    fn test_run_type_serde() {
        let types = vec![
            RunType::Interactive,
            RunType::RalphLoop,
            RunType::AgentTeam,
            RunType::Manual,
        ];
        for rt in types {
            let json = serde_json::to_string(&rt).expect("serialize");
            let deserialized: RunType = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, rt);
        }
    }

    #[test]
    fn test_session_outcome_serde() {
        let outcomes = vec![
            SessionOutcome::Success,
            SessionOutcome::TestFailure,
            SessionOutcome::BuildFailure,
            SessionOutcome::Incomplete,
            SessionOutcome::Unknown,
        ];
        for o in outcomes {
            let json = serde_json::to_string(&o).expect("serialize");
            let deserialized: SessionOutcome = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, o);
        }
    }

    #[test]
    fn test_run_outcome_serde() {
        let outcomes = vec![
            RunOutcome::AllPassed,
            RunOutcome::PartialFailure {
                passed: 8,
                failed: 2,
            },
            RunOutcome::AllFailed,
            RunOutcome::Unknown,
        ];
        for o in outcomes {
            let json = serde_json::to_string(&o).expect("serialize");
            let deserialized: RunOutcome = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, o);
        }
    }

    #[test]
    fn test_ralph_run_with_sessions() {
        let mut run = Run::new(RunType::RalphLoop, "/home/user/project".to_string());
        run.ralph_prompt = Some("Fix all clippy warnings".to_string());

        // Simulate 10 sessions: 8 pass, 2 fail
        let session_ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        run.session_ids = session_ids;
        run.stats = RunStats {
            session_count: 10,
            total_files_changed: 25,
            total_lines_added: 500,
            total_lines_removed: 200,
            total_jj_commits: 30,
            total_commands: 20,
            sessions_passed: 8,
            sessions_failed: 2,
            sessions_incomplete: 0,
            total_tokens_in: 50000,
            total_tokens_out: 20000,
            compaction_count: 3,
        };
        run.outcome = RunOutcome::PartialFailure {
            passed: 8,
            failed: 2,
        };

        let json = serde_json::to_string_pretty(&run).expect("serialize");
        let deserialized: Run = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.session_ids.len(), 10);
        assert_eq!(deserialized.stats.sessions_passed, 8);
        assert_eq!(deserialized.stats.sessions_failed, 2);
        assert_eq!(
            deserialized.ralph_prompt.as_deref(),
            Some("Fix all clippy warnings")
        );
    }

    #[test]
    fn test_team_run() {
        let lead_id = Uuid::new_v4();
        let t1_id = Uuid::new_v4();
        let t2_id = Uuid::new_v4();
        let t3_id = Uuid::new_v4();

        let mut run = Run::new(RunType::AgentTeam, "/home/user/project".to_string());
        run.session_ids = vec![lead_id, t1_id, t2_id, t3_id];
        run.team_info = Some(RunTeamInfo {
            lead_session_id: lead_id,
            teammates: vec![
                TeammateInfo {
                    session_id: t1_id,
                    spawn_prompt: Some("Handle frontend".to_string()),
                    file_ownership: Some("src/frontend/**".to_string()),
                },
                TeammateInfo {
                    session_id: t2_id,
                    spawn_prompt: Some("Handle backend".to_string()),
                    file_ownership: Some("src/backend/**".to_string()),
                },
                TeammateInfo {
                    session_id: t3_id,
                    spawn_prompt: Some("Handle tests".to_string()),
                    file_ownership: Some("tests/**".to_string()),
                },
            ],
        });

        let json = serde_json::to_string_pretty(&run).expect("serialize");
        let deserialized: Run = serde_json::from_str(&json).expect("deserialize");
        let team = deserialized.team_info.expect("team_info");
        assert_eq!(team.lead_session_id, lead_id);
        assert_eq!(team.teammates.len(), 3);
        assert_eq!(
            team.teammates[0].file_ownership.as_deref(),
            Some("src/frontend/**")
        );
    }

    #[test]
    fn test_aggregate_file_change() {
        let s1 = Uuid::new_v4();
        let s2 = Uuid::new_v4();
        let s3 = Uuid::new_v4();

        let afc = AggregateFileChange {
            path: "src/lib.rs".to_string(),
            change_type: ChangeType::Modified,
            touch_count: 3,
            session_ids: vec![s1, s2, s3],
            total_lines_added: 100,
            total_lines_removed: 30,
            discussed_in_conversation: Some(true),
        };

        let json = serde_json::to_string(&afc).expect("serialize");
        let deserialized: AggregateFileChange = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.touch_count, 3);
        assert_eq!(deserialized.session_ids.len(), 3);
    }

    #[test]
    fn test_change_type_serde() {
        let types = vec![
            ChangeType::Created,
            ChangeType::Modified,
            ChangeType::Deleted,
            ChangeType::Renamed,
        ];
        for ct in types {
            let json = serde_json::to_string(&ct).expect("serialize");
            let deserialized: ChangeType = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, ct);
        }
    }

    #[test]
    fn test_source_tool_kebab_case() {
        let json = serde_json::to_string(&SourceTool::ClaudeCode).unwrap();
        assert_eq!(json, r#""claude-code""#);

        let deserialized: SourceTool = serde_json::from_str(r#""claude-code""#).unwrap();
        assert_eq!(deserialized, SourceTool::ClaudeCode);
    }

    // ── Data contract tests for Overview/Timeline frontend gaps ──

    #[test]
    fn test_run_stats_serializes_jj_commits_field() {
        // The Overview sparkline needs total_jj_commits from RunStats
        let stats = RunStats {
            total_jj_commits: 42,
            ..Default::default()
        };
        let json = serde_json::to_value(&stats).unwrap();
        assert_eq!(json["total_jj_commits"], 42);
    }

    #[test]
    fn test_jj_change_serializes_fields_for_timeline() {
        // Timeline cards need: description, lines_added, lines_removed, timestamp, files
        let change = JjChange {
            change_id: "abc12345".to_string(),
            commit_id: "def67890".to_string(),
            description: "impl: src/reader/jsonl.rs".to_string(),
            timestamp: Utc::now(),
            files: vec!["src/reader/jsonl.rs".to_string()],
            lines_added: 150,
            lines_removed: 20,
            attributed_session_id: None,
        };
        let json = serde_json::to_value(&change).unwrap();
        assert_eq!(json["description"], "impl: src/reader/jsonl.rs");
        assert_eq!(json["lines_added"], 150);
        assert_eq!(json["lines_removed"], 20);
        assert!(json["timestamp"].is_string());
        assert_eq!(json["files"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn test_aggregate_file_change_serializes_discussed_field() {
        // Unexplained files linking needs discussed_in_conversation
        let fc = AggregateFileChange {
            path: "src/mystery.rs".to_string(),
            change_type: ChangeType::Modified,
            touch_count: 1,
            session_ids: vec![],
            total_lines_added: 10,
            total_lines_removed: 5,
            discussed_in_conversation: Some(false),
        };
        let json = serde_json::to_value(&fc).unwrap();
        assert_eq!(json["discussed_in_conversation"], false);
    }

    #[test]
    fn test_run_serializes_unexplained_files() {
        // Overview unexplained banner needs run.unexplained_files as string array
        let mut run = make_minimal_run();
        run.unexplained_files = vec!["foo.rs".to_string(), "bar.rs".to_string()];
        let json = serde_json::to_value(&run).unwrap();
        let arr = json["unexplained_files"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0], "foo.rs");
    }

    #[test]
    fn test_run_stats_serializes_pass_fail_counts() {
        // Outcome bar clickable segments need sessions_passed/failed/incomplete
        let stats = RunStats {
            sessions_passed: 73,
            sessions_failed: 5,
            sessions_incomplete: 2,
            ..Default::default()
        };
        let json = serde_json::to_value(&stats).unwrap();
        assert_eq!(json["sessions_passed"], 73);
        assert_eq!(json["sessions_failed"], 5);
        assert_eq!(json["sessions_incomplete"], 2);
    }
}
