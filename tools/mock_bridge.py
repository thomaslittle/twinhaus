r"""A tiny fake Philips Hue bridge for developing Twinhaus without hardware.

Run it, then set these in %APPDATA%\Twinhaus\config.json (or a TWINHAUS_DATA folder):

    "bridge_ip": "127.0.0.1:8080", "username": "test"

It serves five lights, accepts state changes (printing each one) and answers
pairing requests with the username "test". Loopback only.
"""

import json, re
from http.server import BaseHTTPRequestHandler, HTTPServer

lights = {
    "1": {"name": "Desk Lamp", "state": {"on": True, "bri": 210, "hue": 6500, "sat": 200, "ct": 366, "colormode": "hs", "reachable": True}},
    "2": {"name": "Floor Lamp", "state": {"on": True, "bri": 155, "hue": 1800, "sat": 235, "ct": 366, "colormode": "hs", "reachable": True}},
    "3": {"name": "Bed Strip", "state": {"on": True, "bri": 110, "hue": 1200, "sat": 245, "ct": 366, "colormode": "hs", "reachable": True}},
    "4": {"name": "Ceiling Light", "state": {"on": False, "bri": 1, "hue": 0, "sat": 0, "ct": 366, "colormode": "ct", "reachable": True}},
    "5": {"name": "TV Bias", "state": {"on": True, "bri": 80, "hue": 4000, "sat": 190, "ct": 366, "colormode": "hs", "reachable": True}},
}


class H(BaseHTTPRequestHandler):
    def _send(self, obj, code=200):
        body = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        if re.fullmatch(r"/api/[^/]+/lights", self.path):
            self._send(lights)
        else:
            self._send({"error": "nope"}, 404)

    def do_PUT(self):
        m = re.fullmatch(r"/api/[^/]+/lights/(\d+)/state", self.path)
        n = int(self.headers.get("Content-Length", 0))
        raw = self.rfile.read(n) if n else b"{}"
        try:
            body = json.loads(raw)
        except Exception:
            body = {}
        if m:
            lid = m.group(1)
            st = lights[lid]["state"]
            st.update({k: v for k, v in body.items() if k not in ("transitiontime", "alert")})
            # Like a real bridge, colormode follows the last colour attribute set.
            if "ct" in body:
                st["colormode"] = "ct"
            elif "hue" in body or "sat" in body:
                st["colormode"] = "hs"
            print("PUT", lid, body, flush=True)
            self._send([{"success": {"/lights/" + lid + "/state": body}}])
        else:
            self._send([{"error": "bad"}], 404)

    def do_POST(self):
        n = int(self.headers.get("Content-Length", 0))
        if n:
            self.rfile.read(n)
        self._send([{"success": {"username": "test"}}])

    def log_message(self, *a):
        pass


if __name__ == "__main__":
    print("mock Hue bridge on http://127.0.0.1:8080", flush=True)
    HTTPServer(("127.0.0.1", 8080), H).serve_forever()
