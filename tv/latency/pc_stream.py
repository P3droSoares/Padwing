#!/usr/bin/env python3
"""PC side of the Phase 0 latency test.

Waits for the TV player on 47893/tcp, then starts an NVENC encoder fed by a
test pattern that shows a millisecond clock (wall clock mod 100 s). Each
access unit is sent as:  u32 len | u8 flags | u64 send_us | Annex-B AU.
A 10-byte config header goes first (see player.cc). The TV echoes send_us after appending; we print the round trip (network both
ways + TV append time). Display latency: photograph the PC clock
(clock.py) next to the TV with a phone and subtract.

usage: pc_stream.py [hevc|h264] [WxH] [fps] [Mbit]
"""
import socket, struct, subprocess, sys, threading, time

codec = sys.argv[1] if len(sys.argv) > 1 else 'hevc'
size = sys.argv[2] if len(sys.argv) > 2 else '3840x2160'
fps = int(sys.argv[3]) if len(sys.argv) > 3 else 60
mbit = float(sys.argv[4]) if len(sys.argv) > 4 else 40
w, h = map(int, size.split('x'))
AUD = b'\x00\x00\x01\x46\x01' if codec == 'hevc' else b'\x00\x00\x01\x09'


def ffmpeg_cmd():
    start_ms = int(time.time() * 1000)
    fs = h // 6
    text = "%%{eif\\:mod(%d+t*1000\\,100000)\\:d\\:5}" % start_ms
    vf = (f"drawbox=x='mod(t*{w//2}\\,{w})':y=0:w={w//40}:h={h}:color=white:t=fill,"
          f"drawtext=fontfile=/usr/share/fonts/liberation/LiberationMono-Bold.ttf:fontsize={fs}:fontcolor=white:"
          f"box=1:boxcolor=black:x=(w-tw)/2:y=(h-th)/2:text='{text}'")
    enc = 'hevc_nvenc' if codec == 'hevc' else 'h264_nvenc'
    return ['ffmpeg', '-hide_banner', '-loglevel', 'error', '-re',
            '-f', 'lavfi', '-i', f'color=c=0x203040:s={w}x{h}:r={fps}',
            '-vf', vf, '-c:v', enc, '-preset', 'p1', '-tune', 'ull',
            '-rc', 'cbr', '-b:v', f'{mbit}M', '-maxrate', f'{mbit}M',
            '-bufsize', f'{mbit / fps:.3f}M', '-bf', '0', '-g', str(fps * 10),
            '-zerolatency', '1', '-delay', '0', '-aud', '1',
            '-f', 'hevc' if codec == 'hevc' else 'h264', '-']


def is_key(au):
    i = 0
    while True:
        i = au.find(b'\x00\x00\x01', i)
        if i < 0 or i + 3 >= len(au):
            return False
        t = (au[i + 3] >> 1) & 0x3f if codec == 'hevc' else au[i + 3] & 0x1f
        if (codec == 'hevc' and t in (19, 20, 32)) or (codec != 'hevc' and t in (5, 7)):
            return True
        i += 3


def serve(c):
    c.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    c.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 8 << 20)
    c.sendall(b'PWCF' + struct.pack('<BHHB', 0 if codec == 'hevc' else 1, w, h, fps))
    p = subprocess.Popen(ffmpeg_cmd(), stdout=subprocess.PIPE, bufsize=0)
    rtts = []
    stop = threading.Event()

    def acks():
        buf = b''
        while not stop.is_set():
            d = c.recv(4096)
            if not d:
                break
            buf += d
            while len(buf) >= 8:
                (us,) = struct.unpack('<Q', buf[:8])
                buf = buf[8:]
                rtts.append(time.time() * 1e6 - us)

    def report():
        while not stop.is_set():
            time.sleep(1)
            r = sorted(rtts)
            rtts.clear()
            if r:
                print(f'ack rtt ms: p50={r[len(r)//2]/1000:.1f} p95={r[int(len(r)*.95)]/1000:.1f} max={r[-1]/1000:.1f} n={len(r)}', flush=True)

    threading.Thread(target=acks, daemon=True).start()
    threading.Thread(target=report, daemon=True).start()
    pending = b''
    try:
        while True:
            d = p.stdout.read(1 << 16)
            if not d:
                break
            pending += d
            # Every AUD starts a new access unit; send all complete ones.
            while True:
                j = pending.find(AUD, 1)
                if j < 0:
                    break
                au, pending = pending[:j], pending[j:]
                if au.startswith(b'\x00' + AUD):
                    pass
                hdr = struct.pack('<IBQ', 9 + len(au), 1 if is_key(au) else 0, int(time.time() * 1e6))
                c.sendall(hdr + au)
    except OSError as e:
        print('send ended:', e, flush=True)
    finally:
        stop.set()
        p.kill()
        c.close()


ls = socket.socket()
ls.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
ls.bind(('0.0.0.0', 47893))
ls.listen(1)
print(f'waiting for TV on 47893 ({codec} {w}x{h}@{fps} {mbit} Mbit/s)', flush=True)
while True:
    c, a = ls.accept()
    print('TV connected', a, flush=True)
    serve(c)
