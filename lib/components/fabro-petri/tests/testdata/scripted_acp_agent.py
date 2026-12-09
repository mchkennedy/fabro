# A scripted ACP agent for Fabro's Petri tests: it speaks the Agent Client
# Protocol over stdio (`initialize`, `session/new`, `session/prompt`,
# `session/cancel`) and answers each prompt with the text of the first key of
# ACP_REPLIES (a JSON object; or the JSON file named by the first argument)
# the prompt contains, else "ok", reporting usage
# of 10 input and 5 output tokens per turn. It runs no tools and asks no
# permission. ACP_PROMPTS_RECORD, when set, gets every prompt's text, one
# JSON string per line.
import json
import os
import sys

SESSION = "sess-1"


def send(message):
    print(json.dumps(message), flush=True)


def respond(message, result):
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})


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
        respond(message, {"sessionId": SESSION})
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
