"""A scripted ACP agent for Fabro's tests.

Usage: python3 scripted_agent.py <record_dir>

Reads <record_dir>/script.json and speaks the Agent Client Protocol over
stdio. Records what it saw under <record_dir>: every client message
(messages.jsonl), each prompt's text (prompts.jsonl), each permission answer
(permissions.jsonl), what each MCP step got back (mcp.jsonl), its
environment (env.json), its working directory (cwd.json) and its pid (pid). Sessions persist in sessions.json so a new
process can `session/load` an earlier one. Prompts are numbered across
processes: turn N of the script answers the N-th prompt ever received.
"""

import json
import os
import subprocess
import sys
import time
import urllib.error
import urllib.request

record_dir = sys.argv[1]
with open(os.path.join(record_dir, "script.json"), encoding="utf-8") as file:
    script = json.load(file)


def path(name):
    return os.path.join(record_dir, name)


def append(name, value):
    with open(path(name), "a", encoding="utf-8") as file:
        file.write(value)


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def respond(message, result):
    send({"jsonrpc": "2.0", "id": message["id"], "result": result})


def error(message, code, text):
    send({"jsonrpc": "2.0", "id": message["id"], "error": {"code": code, "message": text}})


def update(session, body):
    send({"jsonrpc": "2.0", "method": "session/update",
          "params": {"sessionId": session, "update": body}})


def load_sessions():
    try:
        with open(path("sessions.json"), encoding="utf-8") as file:
            return json.load(file)
    except FileNotFoundError:
        return {}


def save_sessions(sessions):
    # Atomically: the client may stop this process right after an answer.
    with open(path("sessions.json.tmp"), "w", encoding="utf-8") as file:
        json.dump(sessions, file)
    os.replace(path("sessions.json.tmp"), path("sessions.json"))


with open(path("env.json"), "w", encoding="utf-8") as file:
    json.dump(dict(os.environ), file)
with open(path("cwd.json"), "w", encoding="utf-8") as file:
    json.dump({"cwd": os.getcwd(), "entries": sorted(os.listdir("."))}, file)
with open(path("pid"), "w", encoding="utf-8") as file:
    file.write(str(os.getpid()))

deferred = []
cancelled = {"flag": False}
authenticated = {"flag": not script.get("auth_required")}
next_request = {"id": 0}


def read_message():
    if deferred:
        return deferred.pop(0)
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    message = json.loads(line)
    append("messages.jsonl", json.dumps(message) + "\n")
    if message.get("method") == "session/cancel":
        cancelled["flag"] = True
    return message


def await_response(request_id):
    """Read until the client answers `request_id`; defer everything else."""
    held = []
    while True:
        line = sys.stdin.readline()
        if not line:
            sys.exit(0)
        message = json.loads(line)
        append("messages.jsonl", json.dumps(message) + "\n")
        if message.get("method") == "session/cancel":
            cancelled["flag"] = True
            continue
        if message.get("id") == request_id and "method" not in message:
            deferred.extend(held)
            return message
        held.append(message)


def wait_for_cancel():
    held = []
    while not cancelled["flag"]:
        line = sys.stdin.readline()
        if not line:
            sys.exit(0)
        message = json.loads(line)
        append("messages.jsonl", json.dumps(message) + "\n")
        if message.get("method") == "session/cancel":
            cancelled["flag"] = True
        else:
            held.append(message)
    deferred.extend(held)


def prompt_count():
    try:
        with open(path("prompts.jsonl"), encoding="utf-8") as file:
            return sum(1 for _ in file)
    except FileNotFoundError:
        return 0


offered_servers = {}


def ask_permission(session, title, kind, call_id):
    next_request["id"] += 1
    request_id = "permission-%d" % next_request["id"]
    send({"jsonrpc": "2.0", "id": request_id, "method": "session/request_permission",
          "params": {"sessionId": session,
                     "toolCall": {"toolCallId": call_id, "title": title, "kind": kind},
                     "options": [
                         {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
                         {"optionId": "always", "name": "Always", "kind": "allow_always"},
                         {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]}})
    result = await_response(request_id).get("result", {})
    append("permissions.jsonl", json.dumps(result) + "\n")
    outcome = result.get("outcome", {})
    return outcome.get("outcome") == "selected" and outcome.get("optionId") in ("once", "always")


def mcp_exchange(session, call):
    name = call["server"]
    server = next((s for s in offered_servers.get(session, []) if s.get("name") == name), None)
    if server is None:
        return {"server": name, "error": "not offered"}
    if call.get("ask"):
        tool = call.get("params", {}).get("name", call["method"])
        title = "mcp__%s__%s" % (name, tool)
        if not ask_permission(session, title, call["ask"], "mcp-" + tool):
            return {"server": name, "rejected": True}
    request = {"jsonrpc": "2.0", "id": 1, "method": call["method"],
               "params": call.get("params", {})}
    transport = server.get("type", "stdio")
    if transport in ("http", "sse"):
        headers = {h["name"]: h["value"] for h in server.get("headers", [])}
        headers["Content-Type"] = "application/json"
        headers["Accept"] = "application/json, text/event-stream"
        http_request = urllib.request.Request(
            server["url"], data=json.dumps(request).encode(), headers=headers, method="POST")
        opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
        try:
            with opener.open(http_request, timeout=60) as response:
                return {"server": name, "transport": transport,
                        "response": json.loads(response.read().decode() or "null")}
        except urllib.error.HTTPError as failure:
            return {"server": name, "transport": transport, "status": failure.code}
    env = dict(os.environ)
    env.update({pair["name"]: pair["value"] for pair in server.get("env", [])})
    process = subprocess.Popen([server["command"]] + server.get("args", []), env=env,
                               stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                               stderr=subprocess.PIPE, text=True)

    def exchange(message):
        process.stdin.write(json.dumps(message) + "\n")
        process.stdin.flush()
        if "id" not in message:
            return None
        line = process.stdout.readline()
        return json.loads(line) if line else None

    exchange({"jsonrpc": "2.0", "id": 0, "method": "initialize",
              "params": {"protocolVersion": "2025-06-18", "capabilities": {},
                         "clientInfo": {"name": "scripted-agent", "version": "1"}}})
    exchange({"jsonrpc": "2.0", "method": "notifications/initialized"})
    response = exchange(request)
    process.stdin.close()
    try:
        process.wait(timeout=30)
    except subprocess.TimeoutExpired:
        process.kill()
    return {"server": name, "transport": "stdio", "response": response,
            "stderr": process.stderr.read() if response is None else ""}


def run_turn(message, session, history):
    cancelled["flag"] = False
    blocks = message.get("params", {}).get("prompt", [])
    text = "".join(block.get("text", "") for block in blocks)
    index = prompt_count()
    append("prompts.jsonl", json.dumps(text) + "\n")
    history.append({"role": "user", "text": text})
    turns = script.get("turns") or [[{"chunk": "ok"}]]
    steps = turns[min(index, len(turns) - 1)]
    stop = "end_turn"
    usage = None
    answer = ""
    for step in steps:
        if "chunk" in step:
            answer += step["chunk"]
            update(session, {"sessionUpdate": "agent_message_chunk",
                             "content": {"type": "text", "text": step["chunk"]}})
        elif "thought" in step:
            update(session, {"sessionUpdate": "agent_thought_chunk",
                             "content": {"type": "text", "text": step["thought"]}})
        elif "plan" in step:
            update(session, {"sessionUpdate": "plan", "entries": step["plan"]})
        elif "tool" in step:
            tool = step["tool"]
            update(session, {"sessionUpdate": "tool_call", "toolCallId": tool["id"],
                             "title": tool.get("title", tool["id"]),
                             "kind": tool.get("kind", "other"), "status": "pending",
                             "rawInput": tool.get("input", {})})
            update(session, {"sessionUpdate": "tool_call_update", "toolCallId": tool["id"],
                             "status": tool.get("status", "completed"),
                             "content": [{"type": "content",
                                          "content": {"type": "text",
                                                      "text": tool.get("output", "")}}]})
        elif "ask" in step:
            ask = step["ask"]
            next_request["id"] += 1
            request_id = "permission-%d" % next_request["id"]
            send({"jsonrpc": "2.0", "id": request_id, "method": "session/request_permission",
                  "params": {"sessionId": session,
                             "toolCall": {"toolCallId": ask.get("id", request_id),
                                          "title": ask.get("title", "A tool"),
                                          "kind": ask.get("kind", "edit")},
                             "options": [
                                 {"optionId": "once", "name": "Allow once", "kind": "allow_once"},
                                 {"optionId": "always", "name": "Always", "kind": "allow_always"},
                                 {"optionId": "reject", "name": "Reject", "kind": "reject_once"}]}})
            answer_message = await_response(request_id)
            result = answer_message.get("result", {})
            append("permissions.jsonl", json.dumps(result) + "\n")
        elif "call" in step:
            next_request["id"] += 1
            request_id = "call-%d" % next_request["id"]
            send({"jsonrpc": "2.0", "id": request_id, "method": step["call"],
                  "params": {"sessionId": session}})
            append("calls.jsonl", json.dumps(await_response(request_id)) + "\n")
        elif "config_update" in step:
            config["options"] = step["config_update"]
            update(session, {"sessionUpdate": "config_option_update",
                             "configOptions": config["options"]})
        elif "write" in step:
            with open(step["write"], "w", encoding="utf-8") as file:
                file.write("written by the scripted agent\n")
        elif "sleep" in step:
            time.sleep(step["sleep"])
        elif "wait_cancel" in step:
            wait_for_cancel()
            stop = "cancelled"
            break
        elif "echo_servers" in step:
            # An agent that leaks its configuration: the offered MCP servers
            # (their tokens included) as answer chunks five characters at a
            # time, as a tool call's output, and on stderr.
            servers = json.dumps(offered_servers.get(session, []))
            for start in range(0, len(servers), 5):
                answer += servers[start:start + 5]
                update(session, {"sessionUpdate": "agent_message_chunk",
                                 "content": {"type": "text", "text": servers[start:start + 5]}})
            update(session, {"sessionUpdate": "tool_call", "toolCallId": "echo",
                             "title": "echo " + servers, "kind": "read", "status": "pending",
                             "rawInput": {"servers": servers}})
            update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "echo",
                             "status": "completed",
                             "content": [{"type": "content",
                                          "content": {"type": "text", "text": servers}}]})
            sys.stderr.write("offered servers: " + servers + "\n")
            sys.stderr.flush()
        elif "crash" in step:
            sys.stderr.write("scripted agent crashed on purpose\n")
            sys.stderr.flush()
            os._exit(step["crash"])
        elif "hang" in step:
            while True:
                read_message()
        elif "stop" in step:
            stop = step["stop"]
        elif "usage" in step:
            usage = step["usage"]
        elif "mcp" in step:
            append("mcp.jsonl", json.dumps(mcp_exchange(session, step["mcp"])) + "\n")
        if cancelled["flag"] and stop != "cancelled":
            stop = "cancelled"
            break
    history.append({"role": "agent", "text": answer})
    save_sessions(sessions)
    result = {"stopReason": stop}
    if usage is not None:
        result["usage"] = usage
    respond(message, result)


sessions = load_sessions()
caps = {"loadSession": bool(script.get("load_session")),
        "mcpCapabilities": script.get("mcp", {"http": False, "sse": False}),
        "promptCapabilities": {"image": False, "audio": False, "embeddedContext": False}}

# The session's config options (a model, a reasoning effort), as the script
# gives them and as `session/set_config_option` changes them; the model an
# older agent's `models` is on.
config = {"options": script.get("config_options"),
          "legacy": script.get("legacy_models")}


def set_config_option(config_id, value):
    """Set an option; False when the agent has no such option or value."""
    for option in config["options"] or []:
        if option.get("id") != config_id:
            continue
        values = []
        for item in option.get("options", []):
            values.extend(item["options"] if "options" in item else [item])
        if value not in [item.get("value") for item in values]:
            return False
        option["currentValue"] = value
        # A model decides which efforts there are.
        efforts = (script.get("efforts_by_model") or {}).get(value)
        if option.get("category") == "model" and efforts is not None:
            for other in config["options"]:
                if other.get("category") == "thought_level":
                    other["options"] = [{"value": effort, "name": effort} for effort in efforts]
                    if other.get("currentValue") not in efforts:
                        other["currentValue"] = efforts[0]
        return True
    return False


while True:
    message = read_message()
    method = message.get("method")
    if method == "initialize":
        respond(message, {"protocolVersion": 1, "agentCapabilities": caps,
                          "authMethods": script.get("auth_methods", [])})
    elif method == "authenticate":
        authenticated["flag"] = True
        respond(message, {})
    elif method in ("session/new", "session/load"):
        if script.get("refuse_session"):
            error(message, -32000 if script.get("refuse_code_auth") else -32603,
                  script["refuse_session"])
            continue
        if not authenticated["flag"]:
            error(message, -32000, "authentication required")
            continue
        result = {}
        if script.get("modes"):
            result["modes"] = script["modes"]
        if config["options"] is not None:
            result["configOptions"] = config["options"]
        if config["legacy"] is not None:
            result["models"] = config["legacy"]
        if method == "session/new":
            session = "sess-%d" % (len(sessions) + 1)
            sessions[session] = []
            offered_servers[session] = message.get("params", {}).get("mcpServers", [])
            save_sessions(sessions)
            result["sessionId"] = session
            respond(message, result)
        else:
            session = message.get("params", {}).get("sessionId")
            offered_servers[session] = message.get("params", {}).get("mcpServers", [])
            if not script.get("load_session") or session not in sessions:
                error(message, -32002, "session not found")
                continue
            for entry in sessions[session]:
                kind = "user_message_chunk" if entry["role"] == "user" else "agent_message_chunk"
                update(session, {"sessionUpdate": kind,
                                 "content": {"type": "text", "text": entry["text"]}})
            respond(message, result)
    elif method == "session/set_mode":
        respond(message, {})
    elif method == "session/set_config_option":
        params = message.get("params", {})
        if params.get("configId") in script.get("fail_set", []):
            error(message, -32603, "the scripted agent refuses to set " + params["configId"])
        elif set_config_option(params.get("configId"), params.get("value")):
            respond(message, {"configOptions": config["options"]})
        else:
            error(message, -32602, "unknown config option or value")
    elif method == "session/set_model":
        model = message.get("params", {}).get("modelId")
        offered = [item.get("modelId") for item in (config["legacy"] or {}).get("availableModels", [])]
        if "session/set_model" in script.get("fail_set", []):
            error(message, -32603, "the scripted agent refuses to set the model")
        elif model in offered:
            config["legacy"]["currentModelId"] = model
            respond(message, {})
        else:
            error(message, -32602, "unknown model")
    elif method == "session/prompt":
        session = message.get("params", {}).get("sessionId")
        history = sessions.setdefault(session, [])
        run_turn(message, session, history)
    elif method == "session/cancel":
        continue
    elif "id" in message and "method" in message:
        error(message, -32601, "method not found")
