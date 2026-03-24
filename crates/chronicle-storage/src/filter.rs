use chrono::{DateTime, Utc};
use chronicle_schema::{ReviewStatus, RunOutcome, RunType, SessionOutcome};

/// Filter for listing sessions from the index.
#[derive(Debug, Default, Clone)]
pub struct SessionFilter {
    pub project_path: Option<String>,
    pub run_id: Option<uuid::Uuid>,
    pub outcome: Option<SessionOutcome>,
    pub review_status: Option<ReviewStatus>,
    pub is_ralph_iteration: Option<bool>,
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    pub limit: Option<u32>,
}

impl SessionFilter {
    /// Build a WHERE clause and corresponding bind values.
    pub fn to_sql(&self) -> (String, Vec<String>) {
        let mut conditions = Vec::new();
        let mut values = Vec::new();

        if let Some(ref pp) = self.project_path {
            values.push(pp.clone());
            conditions.push(format!("project_path = ?{}", values.len()));
        }
        if let Some(ref rid) = self.run_id {
            values.push(rid.to_string());
            conditions.push(format!("run_id = ?{}", values.len()));
        }
        if let Some(ref o) = self.outcome {
            values.push(session_outcome_str(o).to_string());
            conditions.push(format!("outcome = ?{}", values.len()));
        }
        if let Some(ref rs) = self.review_status {
            values.push(review_status_str(rs).to_string());
            conditions.push(format!("review_status = ?{}", values.len()));
        }
        if let Some(is_ralph) = self.is_ralph_iteration {
            values.push((is_ralph as i32).to_string());
            conditions.push(format!("is_ralph_iteration = ?{}", values.len()));
        }
        if let Some(ref after) = self.after {
            values.push(after.to_rfc3339());
            conditions.push(format!("started_at >= ?{}", values.len()));
        }
        if let Some(ref before) = self.before {
            values.push(before.to_rfc3339());
            conditions.push(format!("started_at <= ?{}", values.len()));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        (where_clause, values)
    }
}

/// Filter for listing runs from the index.
#[derive(Debug, Default, Clone)]
pub struct RunFilter {
    pub project_path: Option<String>,
    pub run_type: Option<RunType>,
    pub review_status: Option<ReviewStatus>,
    pub outcome: Option<RunOutcome>,
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    pub limit: Option<u32>,
    pub sort_by: Option<RunSortField>,
    pub sort_order: Option<SortOrder>,
}

impl RunFilter {
    /// Build a WHERE clause and corresponding bind values.
    pub fn to_sql(&self) -> (String, Vec<String>) {
        let mut conditions = Vec::new();
        let mut values = Vec::new();

        if let Some(ref pp) = self.project_path {
            values.push(pp.clone());
            conditions.push(format!("project_path = ?{}", values.len()));
        }
        if let Some(ref rt) = self.run_type {
            values.push(run_type_str(rt).to_string());
            conditions.push(format!("run_type = ?{}", values.len()));
        }
        if let Some(ref rs) = self.review_status {
            values.push(review_status_str(rs).to_string());
            conditions.push(format!("review_status = ?{}", values.len()));
        }
        if let Some(ref o) = self.outcome {
            values.push(run_outcome_str(o).to_string());
            conditions.push(format!("outcome = ?{}", values.len()));
        }
        if let Some(ref after) = self.after {
            values.push(after.to_rfc3339());
            conditions.push(format!("started_at >= ?{}", values.len()));
        }
        if let Some(ref before) = self.before {
            values.push(before.to_rfc3339());
            conditions.push(format!("started_at <= ?{}", values.len()));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        (where_clause, values)
    }
}

/// Sort field for run listing.
#[derive(Debug, Clone)]
pub enum RunSortField {
    StartedAt,
    SessionCount,
    FilesChanged,
    Duration,
}

/// Sort order.
#[derive(Debug, Clone)]
pub enum SortOrder {
    Asc,
    Desc,
}

// ── Helpers ──────────────────────────────────────────────────

fn session_outcome_str(o: &SessionOutcome) -> &'static str {
    match o {
        SessionOutcome::Success => "success",
        SessionOutcome::TestFailure => "test_failure",
        SessionOutcome::BuildFailure => "build_failure",
        SessionOutcome::Incomplete => "incomplete",
        SessionOutcome::Unknown => "unknown",
    }
}

fn review_status_str(s: &ReviewStatus) -> &'static str {
    match s {
        ReviewStatus::Pending => "pending",
        ReviewStatus::InReview => "in_review",
        ReviewStatus::Approved => "approved",
        ReviewStatus::ChangesRequested => "changes_requested",
        ReviewStatus::Skipped => "skipped",
    }
}

fn run_type_str(rt: &RunType) -> &'static str {
    match rt {
        RunType::Interactive => "interactive",
        RunType::RalphLoop => "ralph_loop",
        RunType::AgentTeam => "agent_team",
        RunType::Manual => "manual",
    }
}

/// Filter for listing prompts from the index.
#[derive(Debug, Default, Clone)]
pub struct PromptFilter {
    pub project_path: Option<String>,
    pub prompt_type: Option<String>,
    pub review_status: Option<ReviewStatus>,
    pub outcome: Option<String>,
    pub sort_by: Option<PromptSortField>,
    pub sort_order: Option<SortOrder>,
    pub limit: Option<u32>,
}

impl PromptFilter {
    /// Build a WHERE clause and corresponding bind values.
    pub fn to_sql(&self) -> (String, Vec<String>) {
        let mut conditions = Vec::new();
        let mut values = Vec::new();

        if let Some(ref pp) = self.project_path {
            values.push(pp.clone());
            conditions.push(format!("project_path = ?{}", values.len()));
        }
        if let Some(ref pt) = self.prompt_type {
            values.push(pt.clone());
            conditions.push(format!("prompt_type = ?{}", values.len()));
        }
        if let Some(ref rs) = self.review_status {
            values.push(review_status_str(rs).to_string());
            conditions.push(format!("review_status = ?{}", values.len()));
        }
        if let Some(ref o) = self.outcome {
            values.push(o.clone());
            conditions.push(format!("outcome = ?{}", values.len()));
        }

        let where_clause = if conditions.is_empty() {
            String::new()
        } else {
            format!("WHERE {}", conditions.join(" AND "))
        };

        (where_clause, values)
    }
}

/// Sort field for prompt listing.
#[derive(Debug, Clone)]
pub enum PromptSortField {
    StartedAt,
    TaskCount,
    FilesChanged,
    Duration,
}

fn run_outcome_str(o: &RunOutcome) -> &'static str {
    match o {
        RunOutcome::AllPassed => "all_passed",
        RunOutcome::PartialFailure { .. } => "partial_failure",
        RunOutcome::AllFailed => "all_failed",
        RunOutcome::Unknown => "unknown",
    }
}
