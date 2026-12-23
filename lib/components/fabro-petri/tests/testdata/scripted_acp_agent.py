# A scripted ACP agent for Fabro's Petri tests: it speaks the Agent Client
# Protocol over stdio (`initialize`, `session/new`, `session/prompt`,
# `session/cancel`) and answers each prompt with the text of the first key of
# ACP_REPLIES (a JSON object; or the JSON file named by the first argument)
# the prompt contains, else "ok", reporting usage
# of 10 input and 5 output tokens per turn. It runs no tools and asks no
# permission. ACP_PROMPTS_RECORD, when set, gets every prompt's text, one
# JSON string per line. ACP_MODELS, a JSON list of `[value, name]` pairs,
# makes it offer those models (the first is current) and the reasoning
# efforts `low` and `high` (`low` is current) as session config options, and
# take `session/set_config_option`. ACP_TELEMETRY, when set, makes each turn
# report what Claude Code reports around its answer: its slash commands, a
# Read call created with an empty input and given its input and result as
# updates, and a usage_update with the context window and the model.
# ACP_ENV_RECORD, when set, gets a JSON object of the variables
# ACP_ENV_RECORD_KEYS names (comma-separated) that are set, and HOME, when
# the agent starts; each is printed to stderr too, so a test can see it
# masked.
# ACP_COST, a number of US dollars, makes each turn send a usage_update with
# the session's cumulative cost: that many dollars per turn so far.
import json
import os
import sys

if os.environ.get("ACP_ENV_RECORD"):
    _keys = [
        key.strip()
        for key in os.environ.get("ACP_ENV_RECORD_KEYS", "").split(",")
        if key.strip()
    ] + ["HOME"]
    _snapshot = {key: os.environ[key] for key in _keys if key in os.environ}
    with open(os.environ["ACP_ENV_RECORD"], "w", encoding="utf-8") as _record:
        _record.write(json.dumps(_snapshot, sort_keys=True))
    for _key, _value in _snapshot.items():
        print(f"{_key}={_value}", file=sys.stderr, flush=True)

SESSION = "sess-1"
MODELS = json.loads(os.environ.get("ACP_MODELS", "[]"))
CURRENT = {"model": MODELS[0][0] if MODELS else None, "effort": "low"}


def config_options():
    return [
        {
            "id": "model",
            "name": "Model",
            "category": "model",
            "type": "select",
            "currentValue": CURRENT["model"],
            "options": [{"value": value, "name": name} for value, name in MODELS],
        },
        {
            "id": "effort",
            "name": "Effort",
            "category": "thought_level",
            "type": "select",
            "currentValue": CURRENT["effort"],
            "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}],
        },
    ]


def send(message):
    print(json.dumps(message), flush=True)


def respond(message, result):
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})


def update(body):
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {"sessionId": SESSION, "update": body},
    })


def telemetry(turn):
    meta = {"claudeCode": {"toolName": "Read"}}
    call = "toolu_read_%d" % turn
    update({
        "sessionUpdate": "available_commands_update",
        "availableCommands": [{"name": "review", "description": "Review the diff"}],
    })
    update({
        "_meta": meta, "toolCallId": call, "sessionUpdate": "tool_call", "name": "Read",
        "rawInput": {}, "status": "pending", "title": "Read File", "kind": "read",
        "content": [], "locations": [],
    })
    update({
        "_meta": meta, "toolCallId": call, "sessionUpdate": "tool_call_update",
        "rawInput": {"file_path": "/workspace/README.md"}, "title": "Read README.md",
        "locations": [{"path": "/workspace/README.md"}],
    })
    update({
        "_meta": meta, "toolCallId": call, "sessionUpdate": "tool_call_update",
        "status": "completed", "rawOutput": "1\t# Readme",
    })
    update({
        "sessionUpdate": "usage_update", "used": 1200 * turn, "size": 200000,
        "_meta": {"_claude/model": "claude-sonnet-5-5"},
    })


TURNS = {"count": 0}


def prompt_turn(message):
    blocks = message.get("params", {}).get("prompt", [])
    text = "".join(block.get("text", "") for block in blocks if isinstance(block, dict))
    if os.environ.get("ACP_PROMPTS_RECORD"):
        with open(os.environ["ACP_PROMPTS_RECORD"], "a", encoding="utf-8") as record:
            record.write(json.dumps(text) + "\n")
    reply = "ok"
    if len(sys.argv) > 1:
        with open(sys.argv[1], encoding="utf-8") as file:
            replies = json.load(file)
    else:
        replies = json.loads(os.environ.get("ACP_REPLIES", "{}"))
    for key, value in replies.items():
        if key in text:
            reply = value
            break
    TURNS["count"] += 1
    if os.environ.get("ACP_TELEMETRY"):
        telemetry(TURNS["count"])
    if os.environ.get("ACP_COST"):
        update({
            "sessionUpdate": "usage_update", "used": 100 * TURNS["count"], "size": 200000,
            "cost": {"amount": float(os.environ["ACP_COST"]) * TURNS["count"], "currency": "USD"},
        })
    send({
        "jsonrpc": "2.0",
        "method": "session/update",
        "params": {
            "sessionId": SESSION,
            "update": {
                "sessionUpdate": "agent_message_chunk",
                "content": {"type": "text", "text": reply},
            },
        },
    })
    respond(message, {
        "stopReason": "end_turn",
        "usage": {"totalTokens": 15, "inputTokens": 10, "outputTokens": 5},
    })


for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    if method == "initialize":
        respond(message, {"protocolVersion": 1, "agentCapabilities": {}})
    elif method == "session/new":
        result = {"sessionId": SESSION}
        if MODELS:
            result["configOptions"] = config_options()
        respond(message, result)
    elif method == "session/set_config_option" and MODELS:
        params = message.get("params", {})
        CURRENT[params.get("configId")] = params.get("value")
        respond(message, {"configOptions": config_options()})
    elif method == "session/prompt":
        prompt_turn(message)
    elif method == "session/cancel":
        continue
    else:
        send({
            "jsonrpc": "2.0",
            "id": message.get("id"),
            "error": {"code": -32601, "message": "method not found"},
        })
