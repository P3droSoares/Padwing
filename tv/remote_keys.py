#!/usr/bin/env python3
"""Send remote-control key presses to a Samsung TV over its local
WebSocket API (wss://TV:8002, the same one the SmartThings app uses).
The first connection makes the TV ask "Allow?"; accept it with the remote.

usage: remote_keys.py <tv-ip> KEY_1 KEY_2 ...   (no external dependencies)
"""
import base64, json, os, socket, ssl, struct, sys, time

tv, keys = sys.argv[1], sys.argv[2:]
name = base64.b64encode(b'Padwing').decode()
token_file = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..', '.devtools', 'tv-remote-token')
token = open(token_file).read().strip() if os.path.exists(token_file) else ''
path = f'/api/v2/channels/samsung.remote.control?name={name}' + (f'&token={token}' if token else '')

ctx = ssl.create_default_context()
ctx.check_hostname = False
ctx.verify_mode = ssl.CERT_NONE  # the TV uses a self-signed certificate
s = ctx.wrap_socket(socket.create_connection((tv, 8002), timeout=60))
key = base64.b64encode(os.urandom(16)).decode()
s.sendall((f'GET {path} HTTP/1.1\r\nHost: {tv}:8002\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n'
           f'Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n').encode())
resp = b''
while b'\r\n\r\n' not in resp:
    resp += s.recv(4096)
if b' 101 ' not in resp.split(b'\r\n')[0]:
    sys.exit('handshake failed: ' + resp.split(b'\r\n')[0].decode())
rest = resp.split(b'\r\n\r\n', 1)[1]


def recv_frame():
    global rest
    def need(n):
        global rest
        while len(rest) < n:
            d = s.recv(65536)
            if not d:
                raise EOFError
            rest += d
    need(2)
    ln = rest[1] & 0x7f
    off = 2
    if ln == 126:
        need(4); ln = struct.unpack('>H', rest[2:4])[0]; off = 4
    elif ln == 127:
        need(10); ln = struct.unpack('>Q', rest[2:10])[0]; off = 10
    need(off + ln)
    data, rest = rest[off:off + ln], rest[off + ln:]
    return data.decode(errors='replace')


def send_text(t):
    b = t.encode()
    mask = os.urandom(4)
    hdr = bytes([0x81]) + (bytes([0x80 | len(b)]) if len(b) < 126 else bytes([0x80 | 126]) + struct.pack('>H', len(b)))
    s.sendall(hdr + mask + bytes(c ^ mask[i % 4] for i, c in enumerate(b)))


# Wait for the TV to accept (ms.channel.connect) or refuse.
while True:
    m = json.loads(recv_frame())
    ev = m.get('event')
    print('tv:', ev, flush=True)
    if ev == 'ms.channel.connect':
        t = m.get('data', {}).get('token')
        if t:
            os.makedirs(os.path.dirname(token_file), exist_ok=True)
            with open(token_file, 'w') as f:
                f.write(t)
        break
    if ev == 'ms.channel.unauthorized':
        sys.exit('TV refused the connection')

time.sleep(2)  # let any "Allow?" dialog close before typing
def key(cmd, k):
    send_text(json.dumps({'method': 'ms.remote.control', 'params': {
        'Cmd': cmd, 'DataOfCmd': k, 'Option': 'false', 'TypeOfRemote': 'SendRemoteKey'}}))


# TEXT=... types a string into the TV's open on-screen keyboard field
# (replaces its content), then closes the keyboard.
if os.environ.get('TEXT'):
    send_text(json.dumps({'method': 'ms.remote.control', 'params': {
        'Cmd': base64.b64encode(os.environ['TEXT'].encode()).decode(),
        'DataOfCmd': 'base64', 'TypeOfRemote': 'SendInputString'}}))
    print('typed text', flush=True)
    time.sleep(1)
    if os.environ.get('NOEND') != '1':
        send_text(json.dumps({'method': 'ms.remote.control', 'params': {'TypeOfRemote': 'SendInputEnd'}}))
    print('input end', flush=True)
    time.sleep(1)

# PRESS=1 sends a separate press and release, like a physical button,
# for screens that ignore the single "Click" event.
for k in keys:
    if os.environ.get('PRESS') == '1':
        key('Press', k)
        time.sleep(0.12)
        key('Release', k)
    else:
        key('Click', k)
    print('sent', k, flush=True)
    time.sleep(float(os.environ.get("GAP", "0.6")))
