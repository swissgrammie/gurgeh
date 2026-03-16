/// Embedded static frontend files for Chronicle.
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
        assert_eq!(time_ago(3600), "1h ago");         // exactly 1h, 0m
        assert_eq!(time_ago(3660), "1h 1m ago");      // 1h 1m
        assert_eq!(time_ago(7200), "2h ago");          // exactly 2h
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
        assert!(APP_JS.contains("${h}h ${m}m ago"), "app.js should format hours with minutes");
        assert!(APP_JS.contains("${h}h ago"), "app.js should handle exact hours");
    }
}
