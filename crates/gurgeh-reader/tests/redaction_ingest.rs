//! Ingest-time minimization (design §2a + RQ2): the same denylist that
//! guards capture also runs where the JSONL transcript populates
//! `ToolCall.result` / input content — `~/.gurgeh` never holds denylisted
//! file bodies, even for retroactive ingest. One matcher, two call sites.

use std::io::BufReader;

use gurgeh_reader::jsonl::parse_jsonl_reader;

fn transcript(project: &str) -> String {
    let mk_use = |id: &str, name: &str, input: serde_json::Value, uuid: &str, parent: &str| {
        serde_json::json!({
            "type": "assistant", "sessionId": "redact-1", "cwd": project,
            "timestamp": "2026-03-19T10:00:00.000Z", "uuid": uuid, "parentUuid": parent,
            "message": {"role": "assistant", "content": [
                {"type": "tool_use", "id": id, "name": name, "input": input}
            ]}
        })
        .to_string()
    };
    let mk_result = |id: &str, content: &str, uuid: &str, parent: &str| {
        serde_json::json!({
            "type": "user", "sessionId": "redact-1", "cwd": project,
            "timestamp": "2026-03-19T10:00:05.000Z", "uuid": uuid, "parentUuid": parent,
            "message": {"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": id, "content": content}
            ]}
        })
        .to_string()
    };
    let user = serde_json::json!({
        "type": "user", "sessionId": "redact-1", "cwd": project,
        "timestamp": "2026-03-19T09:59:00.000Z", "uuid": "u0", "parentUuid": null,
        "message": {"role": "user", "content": "debug the config"}
    })
    .to_string();

    [
        user,
        mk_use("t1", "Read", serde_json::json!({"file_path": format!("{project}/.env")}), "a1", "u0"),
        mk_result("t1", "DB_PASSWORD=hunter2sup3rsecret\nSTRIPE_KEY=sk_live_abc", "u1", "a1"),
        mk_use(
            "t2",
            "Write",
            serde_json::json!({"file_path": format!("{project}/.env.production"), "content": "API_KEY=realkey123456"}),
            "a2",
            "u1",
        ),
        mk_result("t2", "ok", "u2", "a2"),
        mk_use("t3", "Read", serde_json::json!({"file_path": format!("{project}/prod.acmekey")}), "a3", "u2"),
        mk_result("t3", "ACME-PRIVATE-MATERIAL", "u3", "a3"),
        mk_use("t4", "Read", serde_json::json!({"file_path": format!("{project}/README.md")}), "a4", "u3"),
        mk_result("t4", "just a readme", "u4", "a4"),
    ]
    .join("\n")
        + "\n"
}

fn tool_result<'a>(session: &'a gurgeh_schema::Session, tool_use_id: &str) -> &'a str {
    session
        .conversation
        .iter()
        .flat_map(|m| m.tool_calls.iter())
        .find(|tc| tc.tool_use_id.as_deref() == Some(tool_use_id))
        .and_then(|tc| tc.result.as_deref())
        .unwrap_or("")
}

#[test]
fn ingest_drops_denylisted_file_bodies_but_keeps_the_events() {
    let project = tempfile::TempDir::new().unwrap();
    let project_path = project.path().to_string_lossy().to_string();
    // Per-repo user glob (RQ6) — must apply at ingest too (RQ2).
    std::fs::create_dir_all(project.path().join(".gurgeh")).unwrap();
    std::fs::write(
        project.path().join(".gurgeh/redaction.toml"),
        "[capture]\nderive = false\ndeny = [\"*.acmekey\"]\n",
    )
    .unwrap();

    let raw = transcript(&project_path);
    let session = parse_jsonl_reader(BufReader::new(raw.as_bytes()), &project_path)
        .expect("transcript parses");

    // .env body gone, marker + event kept.
    let env_result = tool_result(&session, "t1");
    assert!(
        !env_result.contains("hunter2sup3rsecret") && !env_result.contains("sk_live_abc"),
        ".env body must not reach the store: {env_result}"
    );
    assert!(
        env_result.contains("[REDACTED:path-denylist"),
        "marker shows THAT it was redacted: {env_result}"
    );

    // Write to a denylisted path: input content scrubbed too.
    let write_tc = session
        .conversation
        .iter()
        .flat_map(|m| m.tool_calls.iter())
        .find(|tc| tc.tool_use_id.as_deref() == Some("t2"))
        .expect("write tool call kept");
    let input_str = write_tc.input.to_string();
    assert!(
        !input_str.contains("realkey123456"),
        "denylisted Write content must be scrubbed: {input_str}"
    );
    assert!(
        input_str.contains(".env.production"),
        "the path itself is kept — the event stays reviewable: {input_str}"
    );

    // User glob applied at ingest (one matcher, two call sites).
    let acme = tool_result(&session, "t3");
    assert!(
        !acme.contains("ACME-PRIVATE-MATERIAL"),
        "user-glob file body must not reach the store: {acme}"
    );

    // Control: ordinary files untouched.
    assert_eq!(tool_result(&session, "t4"), "just a readme");
}
