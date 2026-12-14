#!/usr/bin/env python3
"""PC side of the Phase 0 TV probe.

47890/tcp  HTTP: receives the probe report (POST /probe) and prints it
47891/udp  echo, and "blast <mbit>": sends 1200-byte datagrams for 2 s
47892/tcp  echo (control-channel round trip)
"""
import http.server, json, socket, sys, threading, time

OUT = sys.argv[1] if len(sys.argv) > 1 else 'probe-report.json'


class H(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        body = self.rfile.read(int(self.headers.get('Content-Length', 0)))
        if self.path == '/log':
            self.send_response(200)
            self.send_header('Access-Control-Allow-Origin', '*')
            self.end_headers()
            print('tv:', body.decode(errors='replace'), flush=True)
            return
        self.send_response(200)
        self.send_header('Access-Control-Allow-Origin', '*')
        self.end_headers()
        try:
            data = json.loads(body)
        except Exception:
            data = {'raw': body.decode(errors='replace')}
        with open(OUT, 'w') as f:
            json.dump(data, f, indent=1, ensure_ascii=False)
        print(time.strftime('%H:%M:%S'), 'report from', self.client_address[0], 'wasm lines:', len(data.get('wasm', [])), flush=True)

    def do_OPTIONS(self):
        self.send_response(200)
        self.send_header('Access-Control-Allow-Origin', '*')
        self.send_header('Access-Control-Allow-Headers', '*')
        self.end_headers()

    def log_message(self, *a):
        pass


def udp():
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(('0.0.0.0', 47891))
    payload = b'\x00' * 1200
    while True:
        d, a = s.recvfrom(2048)
        if d.startswith(b'blast'):
            mbit = float(d.split()[1])
            pps = mbit * 1e6 / 8 / 1200
            end = time.perf_counter() + 2.0
            sent = 0
            t0 = time.perf_counter()
            while time.perf_counter() < end:
                due = int((time.perf_counter() - t0) * pps)
                while sent < due:
                    s.sendto(payload, a)
                    sent += 1
            print('blast', mbit, 'Mbit/s ->', a, 'sent', sent, flush=True)
        else:
            s.sendto(d, a)
            print('udp', d[:16], 'from', a, flush=True)


def tcp():
    ls = socket.socket()
    ls.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    ls.bind(('0.0.0.0', 47892))
    ls.listen(4)
    while True:
        c, a = ls.accept()
        c.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        print('tcp from', a, flush=True)
        def echo(c=c):
            while True:
                d = c.recv(4096)
                if not d:
                    break
                c.sendall(d)
        threading.Thread(target=echo, daemon=True).start()


threading.Thread(target=udp, daemon=True).start()
threading.Thread(target=tcp, daemon=True).start()
http.server.ThreadingHTTPServer(('0.0.0.0', 47890), H).serve_forever()
