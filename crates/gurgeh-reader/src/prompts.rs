//! Prompt grouping: group parsed Sessions into Prompts.
//!
//! - Ralph loops: consecutive sessions with same first user message, gap < 10 min.
//! - Agent Teams: sessions sharing a `lead_session_id`.
//! - Interactive: fallback, one session per prompt.

use std::collections::HashMap;

use chrono::Duration;
use uuid::Uuid;

use gurgeh_schema::{
    AggregateFileChange, ChangeType, MessageRole, Prompt, PromptOutcome, PromptStats, PromptType,
    Session, SessionOutcome, TaskStatus,
};

use crate::tasks::{correlate_snapshots_to_tasks, extract_tasks};

/// Group a list of Sessions into Prompts.
pub fn group_sessions_into_prompts(sessions: &mut [Session], project_path: &str) -> Vec<Prompt> {
    let mut prompts = Vec::new();
    let mut grouped_ids: std::collections::HashSet<Uuid> = std::collections::HashSet::new();

    // Phase 1: Ralph loop detection
    let ralph_prompts = detect_ralph_prompts(sessions);
    for prompt in ralph_prompts {
        for &sid in &prompt.session_ids {
            grouped_ids.insert(sid);
        }
        prompts.push(prompt);
    }

    // Phase 2: Agent Team detection
    let team_prompts = detect_team_prompts(sessions, &grouped_ids);
    for prompt in team_prompts {
        for &sid in &prompt.session_ids {
            grouped_ids.insert(sid);
        }
        prompts.push(prompt);
    }

    // Phase 3: Interactive fallback
    for session in sessions.iter() {
        if grouped_ids.contains(&session.id) {
            continue;
        }
        let prompt = create_interactive_prompt(session, project_path);
        prompts.push(prompt);
    }

    // Assign prompt_id back to sessions
    for prompt in &prompts {
        for session in sessions.iter_mut() {
            if prompt.session_ids.contains(&session.id) {
                session.prompt_id = Some(prompt.id);
            }
        }
    }

    prompts
}

// ─────────────────────────────────────────────────────────────
// Ralph loop detection
// ─────────────────────────────────────────────────────────────

#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "ralph_sessions is non-empty (early return above); group indices derive from it"
)]
fn detect_ralph_prompts(sessions: &mut [Session]) -> Vec<Prompt> {
    let mut ralph_sessions: Vec<usize> = sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_ralph_iteration)
        .map(|(i, _)| i)
        .collect();

    if ralph_sessions.is_empty() {
        return Vec::new();
    }

    // Sort by started_at
    ralph_sessions.sort_by_key(|&i| sessions[i].started_at);

    let mut prompts = Vec::new();
    let mut current_group: Vec<usize> = vec![ralph_sessions[0]];

    for &idx in &ralph_sessions[1..] {
        let prev_idx = *current_group.last().unwrap();
        let prev = &sessions[prev_idx];
        let curr = &sessions[idx];

        let gap = curr.started_at.signed_duration_since(prev.ended_at);

        let same_prompt = get_first_user_text(prev) == get_first_user_text(curr);

        if gap < Duration::minutes(10) && same_prompt {
            current_group.push(idx);
        } else {
            // Finalize current group
            prompts.push(finalize_ralph_prompt(&mut current_group, sessions));
            current_group = vec![idx];
        }
    }

    // Finalize last group
    if !current_group.is_empty() {
        prompts.push(finalize_ralph_prompt(&mut current_group, sessions));
    }

    prompts
}

fn get_first_user_text(session: &Session) -> String {
    session
        .conversation
        .iter()
        .find(|m| m.role == MessageRole::User && !m.is_compact_summary)
        .map(|m| m.text.clone())
        .unwrap_or_default()
}

#[allow(
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    reason = "group_indices is a non-empty ralph group built by detect_ralph_prompts; iteration_idx bounded by group size"
)]
fn finalize_ralph_prompt(group_indices: &mut [usize], sessions: &mut [Session]) -> Prompt {
    let project_path = sessions[group_indices[0]].project_path.clone();
    let user_message = get_first_user_text(&sessions[group_indices[0]]);
    let iteration_count = group_indices.len() as u32;

    let mut prompt = Prompt::new(user_message, project_path);
    prompt.prompt_type = PromptType::RalphLoop { iteration_count };

    // Assign iteration indices
    for (iteration_idx, &session_idx) in group_indices.iter().enumerate() {
        sessions[session_idx].ralph_iteration_index = Some(iteration_idx as u32);
    }

    let session_ids: Vec<Uuid> = group_indices.iter().map(|&i| sessions[i].id).collect();

    let session_refs: Vec<&Session> = group_indices.iter().map(|&i| &sessions[i]).collect();

    populate_prompt(&mut prompt, &session_ids, &session_refs);
    prompt
}

// ─────────────────────────────────────────────────────────────
// Agent Team detection
// ─────────────────────────────────────────────────────────────

#[allow(
    clippy::indexing_slicing,
    reason = "indices come from lead_groups (or_default().push) — every group is non-empty"
)]
fn detect_team_prompts(
    sessions: &[Session],
    already_grouped: &std::collections::HashSet<Uuid>,
) -> Vec<Prompt> {
    use gurgeh_schema::TeamRole;

    // Group by lead_session_id
    let mut lead_groups: HashMap<Uuid, Vec<usize>> = HashMap::new();

    for (i, session) in sessions.iter().enumerate() {
        if already_grouped.contains(&session.id) {
            continue;
        }
        if let Some(ref team) = session.team {
            let lead_id = if team.role == TeamRole::Lead {
                session.id
            } else {
                team.lead_session_id
            };
            lead_groups.entry(lead_id).or_default().push(i);
        }
    }

    let mut prompts = Vec::new();

    for (_lead_id, indices) in lead_groups {
        let project_path = sessions[indices[0]].project_path.clone();
        let user_message = get_first_user_text(&sessions[indices[0]]);

        let mut prompt = Prompt::new(user_message, project_path);
        prompt.prompt_type = PromptType::AgentTeam;

        let session_ids: Vec<Uuid> = indices.iter().map(|&i| sessions[i].id).collect();
        let session_refs: Vec<&Session> = indices.iter().map(|&i| &sessions[i]).collect();
        populate_prompt(&mut prompt, &session_ids, &session_refs);
        prompts.push(prompt);
    }

    prompts
}

// ─────────────────────────────────────────────────────────────
// Interactive fallback
// ─────────────────────────────────────────────────────────────

fn create_interactive_prompt(session: &Session, project_path: &str) -> Prompt {
    let user_message = get_first_user_text(session);
    let mut prompt = Prompt::new(user_message, project_path.to_string());
    populate_prompt(&mut prompt, &[session.id], &[session]);
    prompt
}

// ─────────────────────────────────────────────────────────────
// Prompt population (stats, outcome, tasks, files)
// ─────────────────────────────────────────────────────────────

#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "counts and sums bounded by session sizes; u32 is the wire width"
)]
fn populate_prompt(prompt: &mut Prompt, session_ids: &[Uuid], sessions: &[&Session]) {
    // Deterministic identity: the same session set must always yield the same
    // prompt ID, or every re-ingest duplicates prompts and orphans reviews.
    prompt.id = Prompt::deterministic_id(session_ids);
    prompt.session_ids = session_ids.to_vec();

    if let Some(first) = sessions.first() {
        prompt.started_at = first.started_at;
        prompt.repo_root.clone_from(&first.repo_root);
        prompt.branch.clone_from(&first.branch);
    }
    if let Some(last) = sessions.last() {
        prompt.ended_at = last.ended_at;
    }

    // Find actual min/max across all sessions
    for s in sessions {
        if s.started_at < prompt.started_at {
            prompt.started_at = s.started_at;
        }
        if s.ended_at > prompt.ended_at {
            prompt.ended_at = s.ended_at;
        }
    }

    let duration = prompt.ended_at.signed_duration_since(prompt.started_at);
    prompt.duration_seconds = duration.num_seconds().unsigned_abs();

    // Collect all jj snapshots from sessions
    for s in sessions {
        prompt.jj_snapshots.extend(s.jj_changes.clone());
    }

    // Union of member sessions' discovered repo roots (multi-repo workspace
    // sessions, ITW-62): sorted + deduped, so the prompt knows every repo it
    // touched.
    let mut repo_roots: Vec<String> = sessions
        .iter()
        .flat_map(|s| s.repo_roots.iter().cloned())
        .collect();
    repo_roots.sort();
    repo_roots.dedup();
    prompt.repo_roots = repo_roots;

    // Extract tasks from the first session's conversation
    if let Some(first_session) = sessions.first() {
        let mut tasks = extract_tasks(&first_session.conversation, prompt.id);

        // Correlate jj snapshots to tasks
        let snapshot_pairs: Vec<(String, chrono::DateTime<chrono::Utc>)> = prompt
            .jj_snapshots
            .iter()
            .map(|snap| (snap.change_id.clone(), snap.timestamp))
            .collect();
        correlate_snapshots_to_tasks(&mut tasks, &snapshot_pairs);

        prompt.tasks = tasks;
    }

    // Stats
    prompt.stats = compute_stats(sessions, &prompt.tasks);

    // Outcome
    prompt.outcome = compute_outcome(sessions);

    // Aggregate file changes
    prompt.files_changed = compute_aggregate_files(sessions);

    // Unexplained files: VCS-baseline when jj data exists, repo-scoped
    // transcript heuristic otherwise (ITW-18).
    prompt.unexplained_files =
        crate::unexplained::unexplained_files_for(sessions, &prompt.project_path);
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "counts and sums bounded by session sizes; u32 is the wire width"
)]
fn compute_stats(sessions: &[&Session], tasks: &[gurgeh_schema::Task]) -> PromptStats {
    let mut stats = PromptStats {
        session_count: sessions.len() as u32,
        task_count: tasks.len() as u32,
        tasks_completed: tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Completed)
            .count() as u32,
        tasks_failed: tasks
            .iter()
            .filter(|t| t.status == TaskStatus::Failed)
            .count() as u32,
        ..Default::default()
    };

    for s in sessions {
        stats.total_files_changed += s.files_changed.len() as u32;
        stats.total_lines_added += s.files_changed.iter().map(|f| f.lines_added).sum::<u32>();
        stats.total_lines_removed += s.files_changed.iter().map(|f| f.lines_removed).sum::<u32>();
        stats.total_jj_snapshots += s.jj_changes.len() as u32;
        stats.total_commands += s.commands.len() as u32;

        if let Some(ref tokens) = s.token_usage {
            stats.total_tokens_in += tokens.input_tokens;
            stats.total_tokens_out += tokens.output_tokens;
        }
    }

    stats
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "pass/fail counts bounded by session count"
)]
fn compute_outcome(sessions: &[&Session]) -> PromptOutcome {
    let passed = sessions
        .iter()
        .filter(|s| s.outcome == SessionOutcome::Success)
        .count() as u32;
    let failed = sessions
        .iter()
        .filter(|s| {
            matches!(
                s.outcome,
                SessionOutcome::TestFailure | SessionOutcome::BuildFailure
            )
        })
        .count() as u32;

    if passed > 0 && failed == 0 {
        PromptOutcome::AllPassed
    } else if passed > 0 && failed > 0 {
        PromptOutcome::PartialFailure { passed, failed }
    } else if failed > 0 {
        PromptOutcome::AllFailed
    } else {
        PromptOutcome::Unknown
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "per-file sums bounded by transcript sizes"
)]
fn compute_aggregate_files(sessions: &[&Session]) -> Vec<AggregateFileChange> {
    let mut map: HashMap<String, AggregateFileChange> = HashMap::new();

    for session in sessions {
        for fc in &session.files_changed {
            let entry = map
                .entry(fc.path.clone())
                .or_insert_with(|| AggregateFileChange {
                    path: fc.path.clone(),
                    change_type: fc.change_type.clone(),
                    touch_count: 0,
                    session_ids: Vec::new(),
                    total_lines_added: 0,
                    total_lines_removed: 0,
                    discussed_in_conversation: None,
                });

            entry.touch_count += 1;
            entry.session_ids.push(session.id);
            entry.total_lines_added += fc.lines_added;
            entry.total_lines_removed += fc.lines_removed;

            // Merge change_type: Created wins over Modified
            if fc.change_type == ChangeType::Created {
                entry.change_type = ChangeType::Created;
            }

            // discussed = true if ANY session discussed it
            if fc.discussed_in_conversation == Some(true) {
                entry.discussed_in_conversation = Some(true);
            } else if entry.discussed_in_conversation.is_none() {
                entry.discussed_in_conversation = fc.discussed_in_conversation;
            }
        }
    }

    map.into_values().collect()
}

// ─────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "test fixtures with known shapes — positional/counter assertion idiom"
)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use gurgeh_schema::{
        AgentTeamInfo, CommandExecution, ConversationMessage, FileChange, MessageRole, TeamRole,
        TokenUsage,
    };

    fn make_ralph_session(started_at: chrono::DateTime<Utc>, prompt: &str) -> Session {
        let mut s = Session::new(Uuid::new_v4().to_string(), "/project".to_string());
        s.id = Uuid::new_v4();
        s.started_at = started_at;
        s.ended_at = started_at + Duration::minutes(3);
        s.duration_seconds = 180;
        s.is_ralph_iteration = true;
        s.conversation.push(ConversationMessage {
            index: 0,
            source_uuid: "u1".to_string(),
            role: MessageRole::User,
            timestamp: started_at,
            text: prompt.to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        });
        s.commands.push(CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            timestamp: started_at + Duration::minutes(2),
            duration_ms: None,
            exit_code_source: None,
            tool_use_id: None,
        });
        s.outcome = SessionOutcome::Success;
        s
    }

    fn make_simple_session(outcome: SessionOutcome) -> Session {
        let now = Utc::now();
        let mut s = Session::new(Uuid::new_v4().to_string(), "/project".to_string());
        s.id = Uuid::new_v4();
        s.started_at = now;
        s.ended_at = now + Duration::minutes(5);
        s.duration_seconds = 300;
        s.outcome = outcome;
        s.conversation.push(ConversationMessage {
            index: 0,
            source_uuid: "u1".to_string(),
            role: MessageRole::User,
            timestamp: now,
            text: "Do something useful".to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        });
        s.files_changed.push(FileChange {
            path: "src/lib.rs".to_string(),
            change_type: ChangeType::Modified,
            previous_path: None,
            lines_added: 10,
            lines_removed: 5,
            discussed_in_conversation: Some(true),
        });
        s
    }

    fn fc(path: &str, discussed: Option<bool>) -> FileChange {
        FileChange {
            path: path.to_string(),
            change_type: ChangeType::Modified,
            previous_path: None,
            lines_added: 1,
            lines_removed: 0,
            discussed_in_conversation: discussed,
        }
    }

    fn jj_change(files: &[&str], repo_root: Option<&str>) -> gurgeh_schema::JjChange {
        gurgeh_schema::JjChange {
            change_id: "zzzzzzzz".to_string(),
            commit_id: "deadbeef".to_string(),
            description: String::new(),
            timestamp: Utc::now(),
            files: files.iter().map(std::string::ToString::to_string).collect(),
            lines_added: 1,
            lines_removed: 0,
            attributed_session_id: None,
            task_id: None,
            repo_root: repo_root.map(std::string::ToString::to_string),
        }
    }

    #[test]
    fn unexplained_is_scoped_to_the_repo() {
        // ITW-18 audit: 58% of real-session flags were writes OUTSIDE the
        // repo (/tmp scratch, ~/.gstack state, memory dirs). A code-review
        // flag must only fire for files the repo actually owns.
        let mut s = make_simple_session(SessionOutcome::Success);
        s.files_changed = vec![
            fc("/project/src/a.rs", Some(false)),
            fc("/tmp/scratch.txt", Some(false)),
            fc("/Users/someone/.gstack/notes.md", Some(false)),
        ];
        let sessions = vec![&s];
        let mut prompt = Prompt::new("msg".to_string(), "/project".to_string());
        populate_prompt(&mut prompt, &[s.id], &sessions);
        assert_eq!(
            prompt.unexplained_files,
            vec!["/project/src/a.rs".to_string()],
            "out-of-repo writes must not raise the unexplained flag"
        );
    }

    #[test]
    fn vcs_baseline_flags_only_repo_changes_invisible_to_the_transcript() {
        // The approved gate-#3 definition: unexplained = VCS-diff files minus
        // transcript-visible changes. An Edit the reviewer can SEE in the
        // transcript is explained by construction; a VCS change with no
        // transcript trace is the headline story and must flag.
        let mut s = make_simple_session(SessionOutcome::Success);
        s.files_changed = vec![fc("/project/src/a.rs", Some(false))];
        s.jj_changes
            .push(jj_change(&["src/a.rs", "src/b.rs"], Some("/project")));
        let sessions = vec![&s];
        let mut prompt = Prompt::new("msg".to_string(), "/project".to_string());
        populate_prompt(&mut prompt, &[s.id], &sessions);
        assert_eq!(
            prompt.unexplained_files,
            vec!["/project/src/b.rs".to_string()],
            "transcript-visible changes must not flag; VCS-only changes must"
        );
    }

    #[test]
    fn vcs_baseline_respects_prose_mentions() {
        // A VCS-only change the conversation talked about is explained.
        let mut s = make_simple_session(SessionOutcome::Success);
        s.files_changed = vec![];
        s.conversation[0].text = "I regenerated docs/notes.md as agreed".to_string();
        s.jj_changes.push(jj_change(
            &["docs/notes.md", "docs/other.md"],
            Some("/project"),
        ));
        let sessions = vec![&s];
        let mut prompt = Prompt::new("msg".to_string(), "/project".to_string());
        populate_prompt(&mut prompt, &[s.id], &sessions);
        assert_eq!(
            prompt.unexplained_files,
            vec!["/project/docs/other.md".to_string()],
            "the prose-mentioned VCS change is explained; the unmentioned one flags"
        );
    }

    #[test]
    fn prompt_repo_roots_is_the_union_of_member_sessions_roots() {
        // Multi-repo workspace sessions (ITW-62): a Ralph pair whose
        // iterations touched different repos — the prompt carries the sorted,
        // deduplicated union.
        let base = Utc::now();
        let mut s1 = make_ralph_session(base, "ralph loop: fix tests");
        s1.repo_roots = vec!["/ws/repo-b".to_string(), "/ws/repo-a".to_string()];
        let mut s2 = make_ralph_session(base + Duration::minutes(5), "ralph loop: fix tests");
        s2.repo_roots = vec!["/ws/repo-b".to_string(), "/ws/repo-c".to_string()];

        let mut sessions = vec![s1, s2];
        let prompts = group_sessions_into_prompts(&mut sessions, "/ws");

        assert_eq!(prompts.len(), 1, "one ralph prompt over both sessions");
        assert_eq!(
            prompts[0].repo_roots,
            vec![
                "/ws/repo-a".to_string(),
                "/ws/repo-b".to_string(),
                "/ws/repo-c".to_string()
            ],
            "sorted, deduplicated union across member sessions"
        );
    }

    #[test]
    fn test_interactive_prompt_creation() {
        let mut sessions = vec![make_simple_session(SessionOutcome::Success)];
        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].prompt_type, PromptType::Interactive);
        assert_eq!(prompts[0].session_ids.len(), 1);
        assert_eq!(prompts[0].user_message, "Do something useful");
        assert_eq!(prompts[0].stats.session_count, 1);
        assert_eq!(prompts[0].outcome, PromptOutcome::AllPassed);
    }

    #[test]
    fn test_ralph_loop_grouping() {
        let base = Utc::now();
        let prompt_text = "# Ralph Loop\nPick FIRST [ ] task\nCommit and exit";

        let mut sessions: Vec<Session> = (0..5)
            .map(|i| make_ralph_session(base + Duration::minutes(i * 5), prompt_text))
            .collect();

        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        // All 5 should be in one Ralph prompt
        let ralph_prompts: Vec<&Prompt> = prompts
            .iter()
            .filter(|p| matches!(p.prompt_type, PromptType::RalphLoop { .. }))
            .collect();
        assert_eq!(ralph_prompts.len(), 1, "should have 1 Ralph prompt");
        assert_eq!(ralph_prompts[0].session_ids.len(), 5);
        assert_eq!(ralph_prompts[0].stats.session_count, 5);
        assert_eq!(ralph_prompts[0].outcome, PromptOutcome::AllPassed);
        assert_eq!(
            ralph_prompts[0].prompt_type,
            PromptType::RalphLoop { iteration_count: 5 }
        );
    }

    #[test]
    fn test_ralph_loop_splitting() {
        let base = Utc::now();
        let prompt_text = "# Ralph Loop\nPick FIRST [ ] task\nCommit and exit";

        let mut sessions: Vec<Session> = Vec::new();

        // First batch: 3 sessions, 5 min apart
        for i in 0..3 {
            sessions.push(make_ralph_session(
                base + Duration::minutes(i * 5),
                prompt_text,
            ));
        }

        // Gap of 3 hours
        for i in 0..2 {
            sessions.push(make_ralph_session(
                base + Duration::hours(3) + Duration::minutes(i * 5),
                prompt_text,
            ));
        }

        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        let ralph_prompts: Vec<&Prompt> = prompts
            .iter()
            .filter(|p| matches!(p.prompt_type, PromptType::RalphLoop { .. }))
            .collect();
        assert_eq!(ralph_prompts.len(), 2, "should split into 2 Ralph prompts");
        assert_eq!(ralph_prompts[0].session_ids.len(), 3);
        assert_eq!(ralph_prompts[1].session_ids.len(), 2);
        assert_eq!(
            ralph_prompts[0].prompt_type,
            PromptType::RalphLoop { iteration_count: 3 }
        );
        assert_eq!(
            ralph_prompts[1].prompt_type,
            PromptType::RalphLoop { iteration_count: 2 }
        );
    }

    #[test]
    fn test_agent_team_grouping() {
        let lead_id = Uuid::new_v4();

        let mut lead = make_simple_session(SessionOutcome::Success);
        lead.id = lead_id;
        lead.team = Some(AgentTeamInfo {
            role: TeamRole::Lead,
            lead_session_id: lead_id,
            teammate_session_ids: vec![],
            spawn_prompt: None,
            file_ownership: None,
        });

        let mut t1 = make_simple_session(SessionOutcome::Success);
        t1.team = Some(AgentTeamInfo {
            role: TeamRole::Teammate,
            lead_session_id: lead_id,
            teammate_session_ids: vec![],
            spawn_prompt: Some("Handle reader".to_string()),
            file_ownership: Some("crates/reader/**".to_string()),
        });

        let mut t2 = make_simple_session(SessionOutcome::Success);
        t2.team = Some(AgentTeamInfo {
            role: TeamRole::Teammate,
            lead_session_id: lead_id,
            teammate_session_ids: vec![],
            spawn_prompt: Some("Handle storage".to_string()),
            file_ownership: Some("crates/storage/**".to_string()),
        });

        let mut sessions = vec![lead, t1, t2];
        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        let team_prompts: Vec<&Prompt> = prompts
            .iter()
            .filter(|p| p.prompt_type == PromptType::AgentTeam)
            .collect();
        assert_eq!(team_prompts.len(), 1);
        assert_eq!(team_prompts[0].session_ids.len(), 3);
    }

    #[test]
    fn test_prompt_id_assigned_back_to_sessions() {
        let mut sessions = vec![
            make_simple_session(SessionOutcome::Success),
            make_simple_session(SessionOutcome::Success),
        ];

        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        // Each session should have its prompt_id set
        for session in &sessions {
            assert!(
                session.prompt_id.is_some(),
                "session should have prompt_id assigned"
            );
        }

        // Each session's prompt_id should match one of the prompts
        for session in &sessions {
            let pid = session.prompt_id.unwrap();
            assert!(
                prompts.iter().any(|p| p.id == pid),
                "session prompt_id should match an existing prompt"
            );
        }
    }

    #[test]
    fn test_ralph_iteration_index_assigned() {
        let base = Utc::now();
        let prompt_text = "# Ralph Loop\nPick FIRST [ ] task\nCommit and exit";

        let mut sessions: Vec<Session> = (0..4)
            .map(|i| make_ralph_session(base + Duration::minutes(i * 5), prompt_text))
            .collect();

        let _prompts = group_sessions_into_prompts(&mut sessions, "/project");

        // Check iteration indices
        for (i, session) in sessions.iter().enumerate() {
            assert_eq!(
                session.ralph_iteration_index,
                Some(i as u32),
                "session {i} should have index {i}"
            );
        }
    }

    #[test]
    fn test_stats_computation() {
        let mut s1 = make_simple_session(SessionOutcome::Success);
        let mut s2 = make_simple_session(SessionOutcome::TestFailure);

        s1.token_usage = Some(TokenUsage {
            input_tokens: 1000,
            output_tokens: 500,
            estimated_cost_usd: None,
        });
        s2.token_usage = Some(TokenUsage {
            input_tokens: 2000,
            output_tokens: 800,
            estimated_cost_usd: None,
        });

        let refs: Vec<&Session> = vec![&s1, &s2];
        let tasks = vec![];
        let stats = compute_stats(&refs, &tasks);

        assert_eq!(stats.session_count, 2);
        assert_eq!(stats.total_tokens_in, 3000);
        assert_eq!(stats.total_tokens_out, 1300);
        assert_eq!(stats.total_files_changed, 2);
    }

    #[test]
    fn test_outcome_partial_failure() {
        let s1 = make_simple_session(SessionOutcome::Success);
        let s2 = make_simple_session(SessionOutcome::Success);
        let s3 = make_simple_session(SessionOutcome::TestFailure);

        let refs: Vec<&Session> = vec![&s1, &s2, &s3];
        let outcome = compute_outcome(&refs);
        assert_eq!(
            outcome,
            PromptOutcome::PartialFailure {
                passed: 2,
                failed: 1
            }
        );
    }

    #[test]
    fn test_outcome_all_failed() {
        let s1 = make_simple_session(SessionOutcome::TestFailure);
        let s2 = make_simple_session(SessionOutcome::BuildFailure);

        let refs: Vec<&Session> = vec![&s1, &s2];
        let outcome = compute_outcome(&refs);
        assert_eq!(outcome, PromptOutcome::AllFailed);
    }

    #[test]
    fn test_outcome_all_passed() {
        let s1 = make_simple_session(SessionOutcome::Success);
        let s2 = make_simple_session(SessionOutcome::Success);

        let refs: Vec<&Session> = vec![&s1, &s2];
        let outcome = compute_outcome(&refs);
        assert_eq!(outcome, PromptOutcome::AllPassed);
    }

    #[test]
    fn test_outcome_unknown() {
        let s1 = make_simple_session(SessionOutcome::Incomplete);
        let s2 = make_simple_session(SessionOutcome::Unknown);

        let refs: Vec<&Session> = vec![&s1, &s2];
        let outcome = compute_outcome(&refs);
        assert_eq!(outcome, PromptOutcome::Unknown);
    }

    #[test]
    fn test_grouping_same_sessions_twice_yields_same_prompt_ids() {
        // Re-ingesting the same transcripts must not mint new prompt IDs —
        // otherwise every ingest duplicates the dashboard and orphans reviews.
        let now = Utc::now();
        let build = || {
            vec![
                make_ralph_session(now, "Fix all the warnings"),
                make_ralph_session(now + Duration::minutes(5), "Fix all the warnings"),
            ]
        };

        // Same source ids → same deterministic session ids across "ingests"
        let mut first = build();
        let mut second = build();
        for (a, b) in first.iter_mut().zip(second.iter_mut()) {
            b.id = a.id;
            b.source_session_id = a.source_session_id.clone();
        }

        let prompts_a = group_sessions_into_prompts(&mut first, "/project");
        let prompts_b = group_sessions_into_prompts(&mut second, "/project");

        let mut ids_a: Vec<Uuid> = prompts_a.iter().map(|p| p.id).collect();
        let mut ids_b: Vec<Uuid> = prompts_b.iter().map(|p| p.id).collect();
        ids_a.sort();
        ids_b.sort();
        assert_eq!(
            ids_a, ids_b,
            "same sessions must always produce the same prompt IDs"
        );
    }
}
