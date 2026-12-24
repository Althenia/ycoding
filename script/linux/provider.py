import json
from http.server import BaseHTTPRequestHandler

REPLY = "Fixture reply from the local test provider."


def text_of(message):
    content = message.get("content")
    if isinstance(content, list):
        return " ".join(part.get("text", "") for part in content if isinstance(part, dict))
    return content or ""


class Provider(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        if not self.path.endswith("/chat/completions"):
            self.send_response(404)
            self.end_headers()
            return
        body = json.loads(self.rfile.read(int(self.headers["content-length"])))
        messages = body["messages"]
        asked = max((i for i, m in enumerate(messages) if m["role"] == "user" and "CALLS=" in text_of(m)), default=None)
        calls = []
        if asked is not None and body.get("tools") and not any(m["role"] == "tool" for m in messages[asked:]):
            calls = json.JSONDecoder().raw_decode(text_of(messages[asked]).split("CALLS=", 1)[1])[0]
        delta = {"role": "assistant", "content": REPLY}
        if calls:
            delta = {"role": "assistant", "tool_calls": [
                {"index": i, "id": f"call_{len(messages)}_{i}", "type": "function", "function": {"name": name, "arguments": json.dumps(arguments)}}
                for i, (name, arguments) in enumerate(calls)]}
        chunk = {"id": "c1", "object": "chat.completion.chunk", "created": 1, "model": body.get("model")}
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        for event in (
            {**chunk, "choices": [{"index": 0, "delta": delta, "finish_reason": None}]},
            {**chunk, "choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls" if calls else "stop"}]},
            {**chunk, "choices": [], "usage": {"prompt_tokens": 100, "completion_tokens": 10, "total_tokens": 110}},
        ):
            self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")
