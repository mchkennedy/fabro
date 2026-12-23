//! Only an admin changes what an ACP agent is or what surrounds it: the
//! agents, the default agent for runs, environments, the MCP server catalog
//! and server secrets. Everyone signed in can read them.

use axum::http::StatusCode;
use serde_json::{Value, json};

use super::users::{ALICE, BOB, bearer, multi_user_app, send, sign_in, status_of};

fn agent(id: &str) -> Value {
    json!({ "id": id, "display_name": "Agent", "command": ["agent", "--acp"] })
}

fn environment(id: &str) -> Value {
    json!({
        "id": id,
        "provider": "docker",
        "image": { "docker": "alpine:3.20", "dockerfile": null },
        "resources": { "cpu": null, "memory": null, "disk": null },
        "network": { "mode": "allow_all", "allow": [] },
        "lifecycle": { "preserve": false, "stop_on_terminal": true, "auto_stop": null },
        "labels": {},
        "env": {}
    })
}

fn mcp_server(id: &str) -> Value {
    json!({
        "id": id,
        "display_name": "MCP",
        "description": null,
        "transport": {
            "type": "http",
            "protocol": "streamable_http",
            "url": "https://example.com/mcp",
            "headers": {}
        },
        "startup_timeout_secs": 10,
        "tool_timeout_secs": 60
    })
}

fn without_id(mut body: Value) -> Value {
    body.as_object_mut().expect("an object").remove("id");
    body
}

#[tokio::test]
async fn a_non_admin_reads_but_cannot_change_the_server_configuration() {
    let (app, state, _dir) = multi_user_app("");
    sign_in(&state, ALICE, true).await;
    sign_in(&state, BOB, true).await;
    let alice = bearer(ALICE);
    let bob = bearer(BOB);

    // The first GitHub user is an admin and creates one of each.
    for (uri, body) in [
        ("/api/v1/acp-agents", agent("agent-one")),
        ("/api/v1/environments", environment("env-one")),
        ("/api/v1/mcp-servers", mcp_server("mcp-one")),
    ] {
        assert_eq!(
            status_of(&send(&app, "POST", uri, Some(&alice), Some(body)).await),
            StatusCode::CREATED,
            "{uri}"
        );
    }
    assert_eq!(
        status_of(
            &send(
                &app,
                "POST",
                "/api/v1/secrets",
                Some(&alice),
                Some(json!({ "name": "SHARED", "value": "v", "type": "token" }))
            )
            .await
        ),
        StatusCode::OK
    );

    // Bob reads every list.
    for uri in [
        "/api/v1/acp-agents",
        "/api/v1/environments",
        "/api/v1/mcp-servers",
        "/api/v1/secrets",
        "/api/v1/settings/run-agent",
    ] {
        assert_eq!(
            status_of(&send(&app, "GET", uri, Some(&bob), None).await),
            StatusCode::OK,
            "GET {uri}"
        );
    }

    // Bob changes nothing. The guard answers before the If-Match check.
    let refused = [
        ("POST", "/api/v1/acp-agents", Some(agent("agent-two"))),
        (
            "PUT",
            "/api/v1/acp-agents/agent-one",
            Some(without_id(agent("agent-one"))),
        ),
        ("DELETE", "/api/v1/acp-agents/agent-one", None),
        (
            "PUT",
            "/api/v1/settings/run-agent",
            Some(json!({ "backend": "api" })),
        ),
        ("DELETE", "/api/v1/settings/run-agent", None),
        ("POST", "/api/v1/environments", Some(environment("env-two"))),
        (
            "PUT",
            "/api/v1/environments/env-one",
            Some(without_id(environment("env-one"))),
        ),
        ("DELETE", "/api/v1/environments/env-one", None),
        ("POST", "/api/v1/mcp-servers", Some(mcp_server("mcp-two"))),
        (
            "PUT",
            "/api/v1/mcp-servers/mcp-one",
            Some(without_id(mcp_server("mcp-one"))),
        ),
        ("DELETE", "/api/v1/mcp-servers/mcp-one", None),
        (
            "POST",
            "/api/v1/secrets",
            Some(json!({ "name": "OTHER", "value": "v", "type": "token" })),
        ),
        (
            "DELETE",
            "/api/v1/secrets",
            Some(json!({ "name": "SHARED" })),
        ),
    ];
    for (method, uri, body) in refused {
        assert_eq!(
            status_of(&send(&app, method, uri, Some(&bob), body).await),
            StatusCode::FORBIDDEN,
            "{method} {uri}"
        );
    }

    // Nothing changed.
    let agents = super::super::helpers::response_json(
        send(&app, "GET", "/api/v1/acp-agents", Some(&bob), None).await,
        StatusCode::OK,
        "agents",
    )
    .await;
    assert_eq!(agents["meta"]["total"], 1);

    // The admin can still change them; the dev-token user is an admin too.
    assert_eq!(
        status_of(
            &send(
                &app,
                "PUT",
                "/api/v1/settings/run-agent",
                Some(&alice),
                Some(json!({ "backend": "api" }))
            )
            .await
        ),
        StatusCode::OK
    );
    assert_eq!(
        status_of(
            &send(
                &app,
                "POST",
                "/api/v1/mcp-servers",
                None,
                Some(mcp_server("mcp-dev"))
            )
            .await
        ),
        StatusCode::CREATED
    );
}
