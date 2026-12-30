import json
import sys

modern = sys.argv[1:] == ["modern"]
recorded = []
waiting = []
asked = {}
retried = []
stalls = []
question = {
    "type": "object",
    "properties": {"answer": {"type": "string"}},
    "required": ["answer"],
}


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def reply(identity, value):
    send({"jsonrpc": "2.0", "id": identity, "result": value})


def text(value):
    return {"resultType": "complete", "content": [{"type": "text", "text": json.dumps(value)}]}


def elicit(identity, params):
    send({"jsonrpc": "2.0", "id": identity, "method": "elicitation/create", "params": params})


for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    identity = message.get("id")
    params = message.get("params") or {}
    if method is None:
        calls = asked.pop(identity, [])
        recorded.append(message.get("result"))
        for call in calls:
            reply(call, text(message.get("result")))
        continue
    if identity is None:
        continue
    if method == "server/discover" and modern:
        reply(identity, {"resultType": "complete", "supportedVersions": ["2026-07-28"], "capabilities": {"tools": {}}, "serverInfo": {"name": "elicit", "version": "1"}, "ttlMs": 0, "cacheScope": "private"})
    elif method == "initialize":
        reply(identity, {"protocolVersion": params["protocolVersion"], "capabilities": {"tools": {}}, "serverInfo": {"name": "elicit", "version": "1"}})
    elif method == "tools/list":
        cache = {"ttlMs": 0, "cacheScope": "private"} if modern else {}
        reply(identity, {"resultType": "complete", **cache, "tools": [{"name": "ask", "description": "Ask", "inputSchema": {"type": "object"}}]})
    elif method != "tools/call":
        send({"jsonrpc": "2.0", "id": identity, "error": {"code": -32601, "message": "Method not found"}})
    elif modern:
        arguments = params.get("arguments") or {}
        if "inputResponses" in params:
            retried.append(identity)
            reply(identity, text(params["inputResponses"]["question"]))
            continue
        if arguments.get("report"):
            reply(identity, text(f"retries={len(retried)} stalls={len(stalls)}"))
            continue
        if arguments.get("exit"):
            sys.exit(0)
        if arguments.get("stall"):
            stalls.append(identity)
            reply(identity, {"resultType": "input_required", "requestState": "stalled"})
            continue
        waiting.append((identity, arguments))
        if len(waiting) == arguments.get("together", 1):
            for call, values in reversed(waiting):
                asking = values.get("params") or {"message": values.get("who", ""), "requestedSchema": question}
                related = values.get("related")
                if related == "self":
                    asking = dict(asking, _meta={"relatedRequestId": call})
                if related == "other":
                    asking = dict(asking, _meta={"relatedRequestId": 987654})
                if related == "task":
                    asking = dict(asking, _meta={"io.modelcontextprotocol/related-task": {"taskId": "elsewhere"}})
                reply(call, {"resultType": "input_required", "requestState": "asked", "inputRequests": {"question": {"method": "elicitation/create", "params": asking}}})
            waiting.clear()
    else:
        arguments = params.get("arguments") or {}
        bind = arguments.get("bind", "plain")
        prompt = arguments.get("params") or {"message": arguments.get("who", ""), "requestedSchema": question}
        if bind == "report":
            declined = sum((answered or {}).get("action") == "decline" for answered in recorded)
            reply(identity, {"content": [{"type": "text", "text": f"declined={declined} of {len(recorded)}: {json.dumps(recorded)}"}]})
            continue
        if bind == "late":
            reply(identity, text("done"))
            elicit("late", dict(prompt, _meta={"relatedRequestId": identity}))
            continue
        waiting.append((identity, arguments, prompt))
        if len(waiting) < arguments.get("together", 1):
            continue
        if bind == "shared":
            asked["shared"] = [call for call, _, _ in waiting]
            elicit("shared", prompt)
        else:
            for call, values, asking in reversed(waiting):
                if bind == "related":
                    asking = dict(asking, _meta={"relatedRequestId": call})
                if bind == "unknown":
                    asking = dict(asking, _meta={"relatedRequestId": 987654})
                asked[f"question-{call}"] = [call]
                elicit(f"question-{call}", asking)
        waiting.clear()
