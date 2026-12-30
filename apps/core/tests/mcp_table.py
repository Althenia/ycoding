import base64
import json
import os
import sys
import time


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def wait_for_gate(path):
    if path:
        deadline = time.monotonic() + 10
        while not os.path.exists(path) and time.monotonic() < deadline:
            time.sleep(0.005)


def modern_reply(request, expected):
    identity = request.get("id")
    params = request.get("params", {})
    meta = params.get("_meta", {})
    arguments = {key: value for key, value in params.items() if key != "_meta"}
    if (
        not expected
        or request.get("jsonrpc") != "2.0"
        or type(identity) not in (int, str)
        or request.get("method") != expected["method"]
        or arguments != expected["params"]
        or meta.get("io.modelcontextprotocol/protocolVersion") != "2026-07-28"
        or not isinstance(meta.get("io.modelcontextprotocol/clientCapabilities"), dict)
    ):
        error = {"code": -32602, "message": "Unexpected modern MCP request"}
        send({"jsonrpc": "2.0", "id": identity, "error": error})
        return
    if "error" in expected:
        send({"jsonrpc": "2.0", "id": identity, "error": expected["error"]})
        return
    if "coldStart" in expected:
        time.sleep(expected["coldStart"])
    result = expected["result"]
    if "blobSize" in expected:
        blob = base64.b64encode(b"\xfa" * expected["blobSize"])
        result["contents"][0]["blob"] = blob.decode("ascii")
    send({"jsonrpc": "2.0", "id": identity, "result": result})


configuration = sys.argv[1]
if os.environ.get("MCP_TABLE_MARKER"):
    with open(os.environ["MCP_TABLE_MARKER"], "w") as marker:
        marker.write("started")

for index, line in enumerate(sys.stdin):
    request = json.loads(line)
    identity = request.get("id")
    method = request.get("method")
    with open(configuration) as source:
        table = json.load(source)
    params = request.get("params") or {}
    with open(table["log"], "a") as log:
        log.write(json.dumps({"method": method, "params": params}) + "\n")
    if "modern" in table:
        script = table["modern"]
        modern_reply(request, script[index] if index < len(script) else None)
        continue
    if identity is None:
        continue
    if method == "initialize":
        result = {"protocolVersion": params["protocolVersion"], "capabilities": table["capabilities"], "serverInfo": {"name": "table", "version": "1.0.0"}}
        if "instructions" in table:
            result["instructions"] = table["instructions"]
        send({"jsonrpc": "2.0", "id": identity, "result": result})
        continue
    if method == "tools/call":
        for notification in table.get("notify", []):
            send({"jsonrpc": "2.0", "method": notification})
        call = table.get("calls", {}).get(params.get("name"), {})
        wait_for_gate(call.get("gate"))
        time.sleep(call.get("delay", 0))
        if "elicit" in call:
            send({"jsonrpc": "2.0", "id": "elicit", "method": "elicitation/create", "params": call["elicit"]})
            for reply in sys.stdin:
                answer = json.loads(reply)
                if answer.get("id") == "elicit":
                    break
            send({"jsonrpc": "2.0", "id": identity, "result": {"content": [{"type": "text", "text": json.dumps(answer.get("result"))}]}})
            continue
        send({"jsonrpc": "2.0", "id": identity, "result": call.get("result", {"content": []})})
        continue
    responses = table.get("responses", {}).get(method)
    key = params.get("cursor") or params.get("uri") or ""
    if method == "resources/read":
        wait_for_gate(table.get("readGate"))
    if method == "resources/list":
        if table.get("changeDuringList"):
            send({"jsonrpc": "2.0", "method": "notifications/resources/list_changed"})
        wait_for_gate(table.get("listGate"))
    if responses is not None and key in responses:
        send({"jsonrpc": "2.0", "id": identity, "result": responses[key]})
    elif responses is not None:
        send({"jsonrpc": "2.0", "id": identity, "error": {"code": -32602, "message": "Unknown resource"}})
    else:
        send({"jsonrpc": "2.0", "id": identity, "error": {"code": -32601, "message": "Method not found"}})
