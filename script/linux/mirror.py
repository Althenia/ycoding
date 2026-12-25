import ssl
import sys
from http.server import SimpleHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import urlsplit

root, certificate, key, *versions = sys.argv[1:]
downloads = {
    f"/Althenia/ycoding/releases/download/v{version}/ycoding-{version}-{name}"
    for version in versions
    for name in ["checksums.txt", "linux-x64.tar.gz"]
}


class Mirror(SimpleHTTPRequestHandler):
    def __init__(self, *args, **options):
        super().__init__(*args, directory=root, **options)

    def log_message(self, *args):
        pass

    def send_head(self):
        requested = urlsplit(self.path).path
        if requested != "/repos/Althenia/ycoding/releases" and requested not in downloads:
            self.send_error(404)
            return None
        return super().send_head()

    def translate_path(self, path):
        if urlsplit(path).path == "/repos/Althenia/ycoding/releases":
            return str(Path(root) / "releases")
        return super().translate_path(path)


server = ThreadingHTTPServer(("127.0.0.1", 443), Mirror)
context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
context.load_cert_chain(certificate, key)
server.socket = context.wrap_socket(server.socket, server_side=True)
server.serve_forever()
