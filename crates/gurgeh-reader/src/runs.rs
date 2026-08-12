//! Run grouping: group parsed Sessions into Runs.
//!
//! - Ralph loops: consecutive sessions with same PROMPT.md, gap < 10 min.
//! - Agent Teams: sessions sharing a `lead_session_id`.
//! - Interactive: fallback, one session per run.

use std::collections::HashMap;

use chrono::Duration;
use uuid::Uuid;

use gurgeh_schema::{
    AggregateFileChange, ChangeType, MessageRole, Run, RunOutcome, RunStats, RunTeamInfo, RunType,
    Session, SessionOutcome, TeamRole, TeammateInfo,
};

/// Group a list of Sessions into Runs.
pub fn group_sessions_into_runs(sessions: &mut [Session], project_path: &str) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut grouped_ids: std::collections::HashSet<Uuid> = std::collections::HashSet::new();

    // Phase 1: Ralph loop detection
    let ralph_runs = detect_ralph_runs(sessions);
    for ralph_run in ralph_runs {
        for &sid in &ralph_run.session_ids {
            grouped_ids.insert(sid);
        }
        runs.push(ralph_run);
    }

    // Phase 2: Agent Team detection
    let team_runs = detect_team_runs(sessions, &grouped_ids);
    for team_run in team_runs {
        for &sid in &team_run.session_ids {
            grouped_ids.insert(sid);
        }
        runs.push(team_run);
    }

    // Phase 3: Interactive fallback
    for session in sessions.iter() {
        if grouped_ids.contains(&session.id) {
            continue;
        }
        let run = create_interactive_run(session, project_path);
        runs.push(run);
    }

    // Assign run_id back to sessions
    for run in &runs {
        for session in sessions.iter_mut() {
            if run.session_ids.contains(&session.id) {
                session.run_id = Some(run.id);
            }
        }
    }

    runs
}

// ─────────────────────────────────────────────────────────────
// Ralph loop detection
// ─────────────────────────────────────────────────────────────

#[allow(
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "ralph_sessions is non-empty (early return above); group indices derive from it"
)]
fn detect_ralph_runs(sessions: &mut [Session]) -> Vec<Run> {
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

    let mut runs = Vec::new();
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
            runs.push(finalize_ralph_run(&mut current_group, sessions));
            current_group = vec![idx];
        }
    }

    // Finalize last group
    if !current_group.is_empty() {
        runs.push(finalize_ralph_run(&mut current_group, sessions));
    }

    runs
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
    reason = "group_indices is a non-empty ralph group built by detect_ralph_runs; iteration_count bounded by group size"
)]
fn finalize_ralph_run(group_indices: &mut [usize], sessions: &mut [Session]) -> Run {
    let project_path = sessions[group_indices[0]].project_path.clone();
    let mut run = Run::new(RunType::RalphLoop, project_path);

    let prompt = get_first_user_text(&sessions[group_indices[0]]);
    run.ralph_prompt = Some(prompt);

    // Assign iteration indices
    for (iteration_idx, &session_idx) in group_indices.iter().enumerate() {
        sessions[session_idx].ralph_iteration_index = Some(iteration_idx as u32);
    }

    let session_ids: Vec<Uuid> = group_indices.iter().map(|&i| sessions[i].id).collect();

    let session_refs: Vec<&Session> = group_indices.iter().map(|&i| &sessions[i]).collect();

    populate_run(&mut run, &session_ids, &session_refs);
    run
}

// ─────────────────────────────────────────────────────────────
// Agent Team detection
// ─────────────────────────────────────────────────────────────

#[allow(
    clippy::indexing_slicing,
    clippy::excessive_nesting,
    clippy::arithmetic_side_effects,
    reason = "indices come from lead_groups (or_default().push) — every group is non-empty; sequential guard chain; bounded counters"
)]
fn detect_team_runs(
    sessions: &[Session],
    already_grouped: &std::collections::HashSet<Uuid>,
) -> Vec<Run> {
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

    let mut runs = Vec::new();

    for (lead_id, indices) in lead_groups {
        if indices.len() < 2 {
            // A single session with team info but no teammates found
            // Still create a team run for it
        }

        let project_path = sessions[indices[0]].project_path.clone();
        let mut run = Run::new(RunType::AgentTeam, project_path);

        // Build team info
        let mut teammates = Vec::new();
        for &idx in &indices {
            let s = &sessions[idx];
            if s.id != lead_id {
                if let Some(ref team) = s.team {
                    teammates.push(TeammateInfo {
                        session_id: s.id,
                        spawn_prompt: team.spawn_prompt.clone(),
                        file_ownership: team.file_ownership.clone(),
                    });
                }
            }
        }

        run.team_info = Some(RunTeamInfo {
            lead_session_id: lead_id,
            teammates,
        });

        let session_ids: Vec<Uuid> = indices.iter().map(|&i| sessions[i].id).collect();
        let session_refs: Vec<&Session> = indices.iter().map(|&i| &sessions[i]).collect();
        populate_run(&mut run, &session_ids, &session_refs);
        runs.push(run);
    }

    runs
}

// ─────────────────────────────────────────────────────────────
// Interactive fallback
// ─────────────────────────────────────────────────────────────

fn create_interactive_run(session: &Session, project_path: &str) -> Run {
    let mut run = Run::new(RunType::Interactive, project_path.to_string());
    populate_run(&mut run, &[session.id], &[session]);
    run
}

// ─────────────────────────────────────────────────────────────
// Run population (stats, outcome, files)
// ─────────────────────────────────────────────────────────────

fn populate_run(run: &mut Run, session_ids: &[Uuid], sessions: &[&Session]) {
    run.session_ids = session_ids.to_vec();
    run.id = Run::deterministic_id(session_ids);

    if let Some(first) = sessions.first() {
        run.started_at = first.started_at;
        run.repo_root.clone_from(&first.repo_root);
        run.branch.clone_from(&first.branch);
    }
    if let Some(last) = sessions.last() {
        run.ended_at = last.ended_at;
    }

    // Find actual min/max across all sessions
    for s in sessions {
        if s.started_at < run.started_at {
            run.started_at = s.started_at;
        }
        if s.ended_at > run.ended_at {
            run.ended_at = s.ended_at;
        }
    }

    let duration = run.ended_at.signed_duration_since(run.started_at);
    run.duration_seconds = duration.num_seconds().unsigned_abs();

    // Stats
    run.stats = compute_stats(sessions);

    // Outcome
    run.outcome = compute_outcome(sessions);

    // Aggregate file changes
    run.files_changed = compute_aggregate_files(sessions);

    // Unexplained files: VCS-baseline when jj data exists, repo-scoped
    // transcript heuristic otherwise (ITW-18).
    run.unexplained_files = crate::unexplained::unexplained_files_for(sessions, &run.project_path);
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::arithmetic_side_effects,
    reason = "counts and sums bounded by session sizes; u32 is the wire width"
)]
fn compute_stats(sessions: &[&Session]) -> RunStats {
    let mut stats = RunStats {
        session_count: sessions.len() as u32,
        ..Default::default()
    };

    for s in sessions {
        stats.total_files_changed += s.files_changed.len() as u32;
        stats.total_lines_added += s.files_changed.iter().map(|f| f.lines_added).sum::<u32>();
        stats.total_lines_removed += s.files_changed.iter().map(|f| f.lines_removed).sum::<u32>();
        stats.total_jj_commits += s.jj_changes.len() as u32;
        stats.total_commands += s.commands.len() as u32;
        stats.compaction_count += s.compactions.len() as u32;

        match s.outcome {
            SessionOutcome::Success => stats.sessions_passed += 1,
            SessionOutcome::TestFailure | SessionOutcome::BuildFailure => {
                stats.sessions_failed += 1;
            }
            SessionOutcome::Incomplete | SessionOutcome::Unknown => {
                stats.sessions_incomplete += 1;
            }
        }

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
fn compute_outcome(sessions: &[&Session]) -> RunOutcome {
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
        RunOutcome::AllPassed
    } else if passed > 0 && failed > 0 {
        RunOutcome::PartialFailure { passed, failed }
    } else if failed > 0 {
        RunOutcome::AllFailed
    } else {
        RunOutcome::Unknown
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
    reason = "test fixtures with known shapes — positional assertion idiom"
)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use gurgeh_schema::{
        AgentTeamInfo, CommandExecution, ConversationMessage, FileChange, MessageRole,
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

    #[test]
    fn run_unexplained_is_scoped_to_the_repo_and_uses_vcs_baseline() {
        // Runs share the prompt-level unexplained semantics (ITW-18):
        // out-of-repo writes never flag, and when jj snapshots exist the
        // VCS diff is the baseline — transcript-visible changes don't flag.
        let mut s = make_simple_session(SessionOutcome::Success);
        s.files_changed = vec![
            FileChange {
                path: "/project/src/a.rs".to_string(),
                change_type: ChangeType::Modified,
                previous_path: None,
                lines_added: 1,
                lines_removed: 0,
                discussed_in_conversation: Some(false),
            },
            FileChange {
                path: "/tmp/scratch.txt".to_string(),
                change_type: ChangeType::Created,
                previous_path: None,
                lines_added: 1,
                lines_removed: 0,
                discussed_in_conversation: Some(false),
            },
        ];
        s.jj_changes.push(gurgeh_schema::JjChange {
            change_id: "zzzzzzzz".to_string(),
            commit_id: "deadbeef".to_string(),
            description: String::new(),
            timestamp: Utc::now(),
            files: vec!["src/a.rs".to_string(), "src/b.rs".to_string()],
            lines_added: 1,
            lines_removed: 0,
            attributed_session_id: None,
            task_id: None,
            repo_root: Some("/project".to_string()),
        });
        let run = create_interactive_run(&s, "/project");
        assert_eq!(
            run.unexplained_files,
            vec!["/project/src/b.rs".to_string()],
            "run-level unexplained must be VCS-baseline and repo-scoped"
        );
    }

    #[test]
    fn test_ralph_run_grouping() {
        let base = Utc::now();
        let prompt = "# Ralph Loop\nPick FIRST [ ] task\nCommit and exit";

        let mut sessions: Vec<Session> = (0..5)
            .map(|i| make_ralph_session(base + Duration::minutes(i * 5), prompt))
            .collect();

        let runs = group_sessions_into_runs(&mut sessions, "/project");

        // All 5 should be in one Ralph run
        let ralph_runs: Vec<&Run> = runs
            .iter()
            .filter(|r| r.run_type == RunType::RalphLoop)
            .collect();
        assert_eq!(ralph_runs.len(), 1, "should have 1 Ralph run");
        assert_eq!(ralph_runs[0].session_ids.len(), 5);
        assert_eq!(ralph_runs[0].stats.session_count, 5);
        assert_eq!(ralph_runs[0].outcome, RunOutcome::AllPassed);
    }

    #[test]
    fn test_ralph_run_splitting() {
        let base = Utc::now();
        let prompt = "# Ralph Loop\nPick FIRST [ ] task\nCommit and exit";

        let mut sessions: Vec<Session> = Vec::new();

        // First batch: 3 sessions, 5 min apart
        for i in 0..3 {
            sessions.push(make_ralph_session(base + Duration::minutes(i * 5), prompt));
        }

        // Gap of 3 hours
        for i in 0..2 {
            sessions.push(make_ralph_session(
                base + Duration::hours(3) + Duration::minutes(i * 5),
                prompt,
            ));
        }

        let runs = group_sessions_into_runs(&mut sessions, "/project");

        let ralph_runs: Vec<&Run> = runs
            .iter()
            .filter(|r| r.run_type == RunType::RalphLoop)
            .collect();
        assert_eq!(ralph_runs.len(), 2, "should split into 2 Ralph runs");
        assert_eq!(ralph_runs[0].session_ids.len(), 3);
        assert_eq!(ralph_runs[1].session_ids.len(), 2);
    }

    #[test]
    fn test_ralph_iteration_index() {
        let base = Utc::now();
        let prompt = "# Ralph Loop\nPick FIRST [ ] task\nCommit and exit";

        let mut sessions: Vec<Session> = (0..4)
            .map(|i| make_ralph_session(base + Duration::minutes(i * 5), prompt))
            .collect();

        let _runs = group_sessions_into_runs(&mut sessions, "/project");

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
    fn test_interactive_fallback() {
        let mut sessions = vec![make_simple_session(SessionOutcome::Success)];
        let runs = group_sessions_into_runs(&mut sessions, "/project");

        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_type, RunType::Interactive);
        assert_eq!(runs[0].session_ids.len(), 1);
    }

    #[test]
    fn test_run_outcome_partial_failure() {
        let mut sessions = vec![
            make_simple_session(SessionOutcome::Success),
            make_simple_session(SessionOutcome::Success),
            make_simple_session(SessionOutcome::TestFailure),
        ];

        // Force these to not be Ralph
        for s in &mut sessions {
            s.is_ralph_iteration = false;
        }

        // Since they aren't Ralph, each becomes its own interactive run.
        // Let's test the compute_outcome function directly instead.
        let refs: Vec<&Session> = sessions.iter().collect();
        let outcome = compute_outcome(&refs);
        assert_eq!(
            outcome,
            RunOutcome::PartialFailure {
                passed: 2,
                failed: 1
            }
        );
    }

    #[test]
    fn test_run_outcome_all_failed() {
        let sessions = [
            make_simple_session(SessionOutcome::TestFailure),
            make_simple_session(SessionOutcome::BuildFailure),
        ];
        let refs: Vec<&Session> = sessions.iter().collect();
        let outcome = compute_outcome(&refs);
        assert_eq!(outcome, RunOutcome::AllFailed);
    }

    #[test]
    fn test_cross_session_file_tracking() {
        let mut s1 = make_simple_session(SessionOutcome::Success);
        let mut s2 = make_simple_session(SessionOutcome::Success);
        let mut s3 = make_simple_session(SessionOutcome::Success);

        // All three touch src/lib.rs
        s1.files_changed = vec![FileChange {
            path: "src/lib.rs".to_string(),
            change_type: ChangeType::Modified,
            previous_path: None,
            lines_added: 10,
            lines_removed: 5,
            discussed_in_conversation: Some(true),
        }];
        s2.files_changed = vec![FileChange {
            path: "src/lib.rs".to_string(),
            change_type: ChangeType::Modified,
            previous_path: None,
            lines_added: 20,
            lines_removed: 3,
            discussed_in_conversation: Some(true),
        }];
        s3.files_changed = vec![FileChange {
            path: "src/lib.rs".to_string(),
            change_type: ChangeType::Modified,
            previous_path: None,
            lines_added: 5,
            lines_removed: 2,
            discussed_in_conversation: Some(false),
        }];

        let refs: Vec<&Session> = vec![&s1, &s2, &s3];
        let agg = compute_aggregate_files(&refs);

        assert_eq!(agg.len(), 1);
        assert_eq!(agg[0].touch_count, 3);
        assert_eq!(agg[0].total_lines_added, 35);
        assert_eq!(agg[0].total_lines_removed, 10);
        // discussed = true because s1 discussed it
        assert_eq!(agg[0].discussed_in_conversation, Some(true));
    }

    #[test]
    fn test_run_stats_aggregation() {
        let mut s1 = make_simple_session(SessionOutcome::Success);
        let mut s2 = make_simple_session(SessionOutcome::TestFailure);

        s1.commands.push(CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
            exit_code_source: None,
            tool_use_id: None,
        });
        s2.commands.push(CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(1),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
            exit_code_source: None,
            tool_use_id: None,
        });

        let refs: Vec<&Session> = vec![&s1, &s2];
        let stats = compute_stats(&refs);

        assert_eq!(stats.session_count, 2);
        assert_eq!(stats.sessions_passed, 1);
        assert_eq!(stats.sessions_failed, 1);
        assert_eq!(stats.total_commands, 2);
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
        let runs = group_sessions_into_runs(&mut sessions, "/project");

        let team_runs: Vec<&Run> = runs
            .iter()
            .filter(|r| r.run_type == RunType::AgentTeam)
            .collect();
        assert_eq!(team_runs.len(), 1);
        assert_eq!(team_runs[0].session_ids.len(), 3);

        let team_info = team_runs[0].team_info.as_ref().unwrap();
        assert_eq!(team_info.lead_session_id, lead_id);
        assert_eq!(team_info.teammates.len(), 2);
    }

    #[test]
    fn test_group_sessions_into_runs_idempotent() {
        let base = Utc::now();
        let prompt = "# Ralph Loop\nDo the thing";

        // Build identical session lists twice
        let build_sessions = || -> Vec<Session> {
            (0..3)
                .map(|i| {
                    let src_id = format!("ralph-session-{i}");
                    let mut s = Session::new(src_id, "/project".to_string());
                    let t = base + Duration::minutes(i * 5);
                    s.started_at = t;
                    s.ended_at = t + Duration::minutes(3);
                    s.duration_seconds = 180;
                    s.is_ralph_iteration = true;
                    s.conversation.push(ConversationMessage {
                        index: 0,
                        source_uuid: "u1".to_string(),
                        role: MessageRole::User,
                        timestamp: t,
                        text: prompt.to_string(),
                        tool_calls: vec![],
                        is_compact_summary: false,
                    });
                    s.outcome = SessionOutcome::Success;
                    s
                })
                .collect()
        };

        let mut sessions1 = build_sessions();
        let mut sessions2 = build_sessions();

        let runs1 = group_sessions_into_runs(&mut sessions1, "/project");
        let runs2 = group_sessions_into_runs(&mut sessions2, "/project");

        assert_eq!(runs1.len(), runs2.len());
        for (r1, r2) in runs1.iter().zip(runs2.iter()) {
            assert_eq!(r1.id, r2.id, "run IDs must be identical across invocations");
        }

        // Session run_id assignments must also match
        for (s1, s2) in sessions1.iter().zip(sessions2.iter()) {
            assert_eq!(s1.id, s2.id);
            assert_eq!(s1.run_id, s2.run_id);
        }
    }

    #[test]
    fn test_interactive_run_id_deterministic() {
        let mut s1 = Session::new("interactive-001".to_string(), "/project".to_string());
        s1.started_at = Utc::now();
        s1.ended_at = s1.started_at + Duration::minutes(5);
        s1.duration_seconds = 300;
        s1.outcome = SessionOutcome::Success;

        let s2 = s1.clone();

        let mut sessions1 = vec![s1];
        let mut sessions2 = vec![s2];

        let runs1 = group_sessions_into_runs(&mut sessions1, "/project");
        let runs2 = group_sessions_into_runs(&mut sessions2, "/project");

        assert_eq!(
            runs1[0].id, runs2[0].id,
            "interactive run ID must be deterministic"
        );
    }
}
