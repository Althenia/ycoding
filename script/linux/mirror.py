import ssl
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

root, certificate, key = sys.argv[1:4]


class Mirror(SimpleHTTPRequestHandler):
    def __init__(self, *args, **options):
        super().__init__(*args, directory=root, **options)

    def log_message(self, *args):
        pass

    def translate_path(self, path):
        if path.startswith("/repos/Althenia/ycoding/releases"):
            return str(Path(root) / "releases")
        return super().translate_path(path)


server = ThreadingHTTPServer(("127.0.0.1", 443), Mirror)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(certificate, key)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
