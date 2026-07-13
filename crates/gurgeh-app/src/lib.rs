/// Embedded static frontend files for Gurgeh.
pub const INDEX_HTML: &str = include_str!("../static/index.html");
pub const STYLE_CSS: &str = include_str!("../static/style.css");
pub const APP_JS: &str = include_str!("../static/app.js");

/// Format a duration in seconds as a human-readable "time ago" string.
/// Mirrors the frontend timeAgo() function in app.js.
pub fn time_ago(seconds_ago: i64) -> String {
    if seconds_ago < 60 {
        return "just now".to_string();
    }
    if seconds_ago < 3600 {
        return format!("{}m ago", seconds_ago / 60);
    }
    if seconds_ago < 86400 {
        let h = seconds_ago / 3600;
        let m = (seconds_ago % 3600) / 60;
        return if m > 0 {
            format!("{}h {}m ago", h, m)
        } else {
            format!("{}h ago", h)
        };
    }
    if seconds_ago < 604800 {
        return format!("{}d ago", seconds_ago / 86400);
    }
    "over a week ago".to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_time_ago_just_now() {
        assert_eq!(time_ago(0), "just now");
        assert_eq!(time_ago(30), "just now");
        assert_eq!(time_ago(59), "just now");
    }

    #[test]
    fn test_time_ago_minutes() {
        assert_eq!(time_ago(60), "1m ago");
        assert_eq!(time_ago(120), "2m ago");
        assert_eq!(time_ago(3599), "59m ago");
    }

    #[test]
    fn test_time_ago_hours_with_minutes() {
        assert_eq!(time_ago(3600), "1h ago"); // exactly 1h, 0m
        assert_eq!(time_ago(3660), "1h 1m ago"); // 1h 1m
        assert_eq!(time_ago(7200), "2h ago"); // exactly 2h
        assert_eq!(time_ago(7200 + 44 * 60), "2h 44m ago"); // 2h 44m
    }

    #[test]
    fn test_time_ago_distinguishes_close_hours() {
        // The bug: 7h 44m and 3h 42m both showed "7h ago" / "3h ago"
        // Now they should show distinct values
        let t1 = 7 * 3600 + 44 * 60; // 7h 44m
        let t2 = 3 * 3600 + 42 * 60; // 3h 42m
        assert_eq!(time_ago(t1), "7h 44m ago");
        assert_eq!(time_ago(t2), "3h 42m ago");
        assert_ne!(time_ago(t1), time_ago(t2));
    }

    #[test]
    fn test_time_ago_days() {
        assert_eq!(time_ago(86400), "1d ago");
        assert_eq!(time_ago(86400 * 3), "3d ago");
    }

    #[test]
    fn test_time_ago_over_a_week() {
        assert_eq!(time_ago(604800), "over a week ago");
        assert_eq!(time_ago(1_000_000), "over a week ago");
    }

    #[test]
    fn test_app_js_contains_matching_time_ago_logic() {
        // Verify the frontend timeAgo function includes hours+minutes format
        assert!(
            APP_JS.contains("${h}h ${m}m ago"),
            "app.js should format hours with minutes"
        );
        assert!(
            APP_JS.contains("${h}h ago"),
            "app.js should handle exact hours"
        );
    }

    // ═══════════════════════════════════════════════════════════
    // REVIEW-MODE STRING-GREP TESTS — Lane A (sub-step 2 frontend)
    //
    // The frontend at `/review/current` is a single-file plain-JS SPA.
    // These tests assert that the JS contains the markers that wire the
    // review-mode UI to the API contract pinned in gurgeh-schema.
    //
    // They are intentionally string-grep tests, not behavior tests:
    // we are pinning that the review-mode UI lives in app.js (no separate
    // bundle, no extra deps) and that it consumes the exact API surface
    // sub-step 1 + 2 produced.
    // ═══════════════════════════════════════════════════════════

    #[test]
    fn test_app_js_detects_review_current_pathname() {
        // Detection mechanism: app.js checks window.location.pathname for
        // the `/review/current` URL and switches to review mode instead of
        // the dashboard hash router. Pinning the pathname literal ensures
        // we do not silently break the URL the CLI opens.
        assert!(
            APP_JS.contains("/review/current"),
            "app.js should reference the /review/current path for detection"
        );
        assert!(
            APP_JS.contains("location.pathname") || APP_JS.contains("window.location.pathname"),
            "app.js should detect review mode via window.location.pathname"
        );
    }

    #[test]
    fn test_app_js_calls_review_current_api() {
        // app.js must fetch the API contract endpoint pinned in
        // crates/gurgeh-cli/src/server.rs (`/api/review/current`).
        assert!(
            APP_JS.contains("/api/review/current"),
            "app.js should call GET /api/review/current"
        );
    }

    #[test]
    fn test_app_js_has_review_mode_renderer() {
        // Review mode is its own renderer — distinct from the dashboard.
        // Pinning the function/class names keeps Lane B / future work
        // from accidentally folding review-mode logic into the dashboard.
        assert!(
            APP_JS.contains("review-mode"),
            "app.js should mark the review-mode container with class 'review-mode'"
        );
        assert!(
            APP_JS.contains("renderReviewMode") || APP_JS.contains("showReviewMode"),
            "app.js should have a dedicated review-mode renderer function"
        );
    }

    #[test]
    fn test_app_js_renders_review_prompt_fields() {
        // Pin the API contract field names the UI reads. These match
        // ReviewCurrentResponse / ReviewPrompt / ReviewTask / ReviewFile
        // in gurgeh-schema. If the schema renames a field, both the
        // schema and these tests fail in lockstep — that is the point.
        assert!(
            APP_JS.contains("user_message"),
            "app.js should render ReviewPrompt.user_message"
        );
        assert!(
            APP_JS.contains("proposed_mr_description"),
            "app.js should render ReviewCurrentResponse.proposed_mr_description"
        );
        assert!(
            APP_JS.contains("lines_added"),
            "app.js should render ReviewFile.lines_added"
        );
        assert!(
            APP_JS.contains("lines_removed"),
            "app.js should render ReviewFile.lines_removed"
        );
    }

    #[test]
    fn test_app_js_renders_task_status_labels() {
        // TaskStatus enum from gurgeh-schema has 5 variants:
        // pending / in_progress / completed / failed / unknown.
        // The UI must surface human-readable labels for each.
        assert!(
            APP_JS.contains("Completed"),
            "app.js should label completed tasks"
        );
        assert!(
            APP_JS.contains("In Progress") || APP_JS.contains("in_progress"),
            "app.js should label in-progress tasks"
        );
        assert!(
            APP_JS.contains("Pending"),
            "app.js should label pending tasks"
        );
        assert!(
            APP_JS.contains("Failed"),
            "app.js should label failed tasks"
        );
        assert!(
            APP_JS.contains("Unknown"),
            "app.js should label unknown tasks"
        );
    }

    #[test]
    fn test_app_js_has_two_action_buttons() {
        // Two buttons per the design doc: "Mark understood" (no-op
        // placeholder for the wedge) and "Run gurgeh commit" (shows
        // a copyable command sequence — no in-browser action).
        assert!(
            APP_JS.contains("Mark understood"),
            "app.js should have a 'Mark understood' button"
        );
        assert!(
            APP_JS.contains("Run gurgeh commit"),
            "app.js should have a 'Run gurgeh commit' button"
        );
    }

    #[test]
    fn test_app_js_shows_copyable_commit_commands() {
        // The "Run gurgeh commit" button must surface the literal
        // commands the engineer copies into their terminal.
        assert!(
            APP_JS.contains("gurgeh commit"),
            "app.js should show the `gurgeh commit` command literal"
        );
        assert!(
            APP_JS.contains("--per-task"),
            "app.js should show the --per-task flag for per-task commits"
        );
        assert!(
            APP_JS.contains("gurgeh mr-update") || APP_JS.contains("mr-update"),
            "app.js should show the `gurgeh mr-update` follow-up command"
        );
    }

    #[test]
    fn test_app_js_has_empty_state_for_no_prompts() {
        // When `prompts` is empty, the design doc requires a friendly
        // message that names the next step (`gurgeh ingest`).
        assert!(
            APP_JS.contains("No agent work since your last git commit"),
            "app.js should show the empty-state message when prompts.length === 0"
        );
        assert!(
            APP_JS.contains("gurgeh ingest"),
            "app.js should reference `gurgeh ingest` in the empty state"
        );
    }

    #[test]
    fn test_app_js_dashboard_routes_still_intact() {
        // Regression guard: review-mode work must not break the existing
        // dashboard. Mirror of test_app_js_contains_matching_time_ago_logic.
        assert!(
            APP_JS.contains("route('/'"),
            "dashboard root route still registered"
        );
        assert!(
            APP_JS.contains("/prompts/:id"),
            "prompt detail route still registered"
        );
        assert!(
            APP_JS.contains("showDashboard"),
            "showDashboard renderer still defined"
        );
        assert!(
            APP_JS.contains("showConversation"),
            "showConversation renderer still defined"
        );
    }

    // ═══════════════════════════════════════════════════════════
    // PROMPT-DETAIL WOW-MOMENT TESTS (ITW-33 slice, unblocks ITW-43)
    //
    // Three demo moments the prompt-detail view must stage:
    // (a) observed-vs-narrated callout, (b) tool rows showing the
    // RESULT + observed exit code, (c) unexplained-files panel.
    // Same string-grep pattern as the review-mode tests above.
    // ═══════════════════════════════════════════════════════════

    #[test]
    fn test_app_js_tool_rows_render_result_and_observed_exit() {
        // (b) A tool row must show the tool's RESULT when expanded — not
        // just the input — and surface the observed exit code the API
        // joins onto tool_calls (exit_code / exit_code_source).
        assert!(
            APP_JS.contains("tc.result"),
            "renderToolCall should render the tool result body"
        );
        assert!(
            APP_JS.contains("exit_code_source"),
            "renderToolCall should read the joined exit_code_source field"
        );
        assert!(
            APP_JS.contains("tool-call-exit"),
            "tool rows should carry an exit-code chip element"
        );
    }

    #[test]
    fn test_app_js_renders_observed_vs_narrated_callout() {
        // (a) When an observed failure contradicts an assistant success
        // claim, the prompt view shows a verification callout with both
        // sides — the demo's money frame.
        assert!(
            APP_JS.contains("verification-callout"),
            "prompt view should render a verification callout container"
        );
        assert!(
            APP_JS.contains("Agent said"),
            "callout should label the narrated side"
        );
        assert!(
            APP_JS.contains("Observed"),
            "callout should label the observed side"
        );
        assert!(
            APP_JS.contains("observed"),
            "callout logic should key on exit_code_source === 'observed'"
        );
    }

    #[test]
    fn test_app_js_renders_unexplained_files_panel() {
        // (c) The prompt detail response serves `unexplained_files` (array);
        // the view must flag them. (The old sidebar read a nonexistent
        // `unexplained_count` flat field on the detail shape.)
        assert!(
            APP_JS.contains("unexplained_files"),
            "prompt view should read prompt.unexplained_files"
        );
        assert!(
            APP_JS.contains("unexplained-panel") || APP_JS.contains("unexplained-flag"),
            "prompt view should render a dedicated unexplained-files element"
        );
        assert!(
            APP_JS.contains("nobody mentioned") || APP_JS.contains("never mentioned"),
            "unexplained flag should say the file was changed but never mentioned"
        );
    }

    #[test]
    fn test_app_js_renders_redaction_markers_distinctly() {
        // ITW-31: the dashboard shows THAT something was redacted, never
        // what — [REDACTED:rule:hash] substrings render as styled chips.
        assert!(
            APP_JS.contains("REDACTED"),
            "app.js should detect [REDACTED:…] markers in tool output"
        );
        assert!(
            APP_JS.contains("redaction-marker"),
            "markers should be wrapped in a .redaction-marker element"
        );
    }

    #[test]
    fn test_style_css_styles_redaction_markers() {
        assert!(
            STYLE_CSS.contains(".redaction-marker"),
            "style.css should style redaction markers"
        );
    }

    #[test]
    fn test_style_css_has_wow_moment_classes() {
        assert!(
            STYLE_CSS.contains(".verification-callout"),
            "style.css should style the verification callout"
        );
        assert!(
            STYLE_CSS.contains(".tool-call-exit"),
            "style.css should style the tool-row exit chip"
        );
        assert!(
            STYLE_CSS.contains(".unexplained-panel") || STYLE_CSS.contains(".unexplained-flag"),
            "style.css should style the unexplained-files element"
        );
    }

    #[test]
    fn test_index_html_unchanged_for_review_mode() {
        // Review mode reuses the existing INDEX_HTML; the SPA shell does
        // not need a separate template. Pin the existing structure so
        // we notice if review work accidentally modifies the shell.
        assert!(
            INDEX_HTML.contains(r#"id="main-content""#),
            "main-content container still present"
        );
        assert!(
            INDEX_HTML.contains(r#"src="/static/app.js""#),
            "app.js script tag still wired"
        );
    }

    #[test]
    fn test_style_css_has_review_mode_classes() {
        // CSS must define the review-mode container and the per-element
        // visual classes the JS adds (file-diff added/removed colors,
        // task-status indicators).
        assert!(
            STYLE_CSS.contains(".review-mode"),
            "style.css should style the .review-mode container"
        );
        assert!(
            STYLE_CSS.contains(".review-file-added") || STYLE_CSS.contains(".lines-added"),
            "style.css should color lines added (green)"
        );
        assert!(
            STYLE_CSS.contains(".review-file-removed") || STYLE_CSS.contains(".lines-removed"),
            "style.css should color lines removed (red)"
        );
    }
}
