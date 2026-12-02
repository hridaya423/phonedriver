#!/usr/bin/env python3
"""The server the testbed's `net` screen talks to when launched with `-netbase http://<this host>:<port>`.

    python3 netserver.py [port]      (default 18931; listens on every interface)

Answers /api/orders 200, /api/missing 404, /api/address 422, /api/sync 200 after 3 s, /api/code/<text> 401, anything
else 204, and never answers /api/ping. Each request is written to standard output as one JSON line when it is
answered (a ping when it arrives), with its method, path (the code of /api/code/ left out) and status: the record
a count is checked against.
"""

import json
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

STATUS = {"/api/orders": 200, "/api/missing": 404, "/api/address": 422, "/api/sync": 200}


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log(self, path, status):
        print(json.dumps({"t": round(time.time() * 1000), "method": self.command, "path": path, "status": status}), flush=True)

    def answer(self):
        path = self.path.split("?")[0]
        if path == "/api/ping":
            self.log(path, None)
            time.sleep(60)
            return
        if path == "/api/sync":
            time.sleep(3)
        status = 401 if path.startswith("/api/code/") else STATUS.get(path, 204)
        shown = "/api/code" if path.startswith("/api/code/") else path
        body = b"{}"
        self.send_response(status, "X")
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Connection", "close")
        self.end_headers()
        self.wfile.write(body)
        self.log(shown, status)

    do_GET = do_POST = do_PUT = do_DELETE = answer

    def log_message(self, *args):
        pass


if __name__ == "__main__":
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 18931
    server = ThreadingHTTPServer(("0.0.0.0", port), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    print(json.dumps({"listening": port}), flush=True)
    while True:
        time.sleep(3600)
