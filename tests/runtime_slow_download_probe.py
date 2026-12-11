"""Exercise the packaged Windows runtime with a body slower than the old limit.

Loopback only, synthetic data, no device commands. Normal process startup may
enumerate USB devices. The actual HTTP body takes 125 seconds by default.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

p = argparse.ArgumentParser(description=__doc__)
p.add_argument('--runtime', type=Path, required=True)
p.add_argument('--evidence', type=Path, required=True)
p.add_argument('--expect-old-timeout', action='store_true')
a = p.parse_args()
a.evidence.mkdir(parents=True, exist_ok=False)
profile = a.evidence / 'profile'
profile.mkdir()
counts = dict(starts=0, polls=0, beats=0)
lock = threading.Lock()
finished = threading.Event()
slow_started = threading.Event()
body_sent = threading.Event()
stop = threading.Event()
timings = {}
events = []

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def do_POST(self):
        length = int(self.headers.get('Content-Length', 0))
        if not 0 <= length < 65536:
            self.send_error(400)
            return
        self.rfile.read(length)
        slow = False
        with lock:
            if self.path == '/v1/relay/start':
                counts['starts'] += 1
                body = {'relay_token': 'SYNTHETIC_TEST_TOKEN', 'session_control': 1}
                if counts['starts'] > 1:
                    timings['reconnected_after'] = time.monotonic() - timings['body_start']
                    finished.set()
            elif self.path == '/v1/relay/alive':
                counts['beats'] += 1
                body = {'alive': True, 'session_control': 1, 'session_state': 'paired'}
            elif self.path == '/v1/relay/poll':
                counts['polls'] += 1
                body = {'operation_active': True, 'session_control': 1,
                        'session_state': 'paired', 'pairing_offer': None}
                if counts['polls'] == 1:
                    slow = True
                    body['synthetic_padding'] = 'x' * (4 * 1024 * 1024)
                elif counts['starts'] == 1:
                    timings['next_poll_after'] = time.monotonic() - timings['body_start']
                    finished.set()
            else:
                self.send_error(404)
                return
        data = json.dumps(body, separators=(',', ':')).encode()
        self.send_response(200)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        self.end_headers()
        try:
            if slow:
                timings['body_start'] = time.monotonic()
                slow_started.set()
                parts = 125
                for i in range(parts):
                    if stop.wait(max(0, timings['body_start'] + i + 1 - time.monotonic())):
                        return
                    self.wfile.write(data[len(data)*i//parts:len(data)*(i+1)//parts])
                    self.wfile.flush()
                body_sent.set()
            else:
                self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError): pass

server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
threading.Thread(target=server.serve_forever, daemon=True).start()
process = subprocess.Popen([str(a.runtime.resolve()), 'connect', '--server',
                           f'http://127.0.0.1:{server.server_port}'],
    cwd=a.runtime.resolve().parent, env=dict(os.environ, LOCALAPPDATA=str(profile.resolve())),
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0), text=True)
def read_events():
    for line in process.stdout:
        if line.startswith('VISOR_EVENT '): events.append(json.loads(line[len('VISOR_EVENT '):]))
reader = threading.Thread(target=read_events, daemon=True)
reader.start()
try:
    assert slow_started.wait(15), 'Runtime never requested the synthetic download'
    assert finished.wait(145), 'Runtime neither completed nor reconnected within the test window'
    with lock: result = dict(counts)
    assert result['beats'] >= 25, result
    if a.expect_old_timeout:
        assert result['starts'] == 2, result
        assert 119 <= timings['reconnected_after'] < 125, timings
    else:
        assert body_sent.is_set() and result['starts'] == 1 and result['polls'] >= 2, result
        assert 125 <= timings['next_poll_after'] < 140, timings
finally:
    stop.set()
    process.kill()
    process.wait(timeout=5)
    reader.join(timeout=3)
    server.shutdown()
    server.server_close()
logs = list((profile / 'Visor/Companion/Diagnostics').glob('*.log'))
contents = '\n'.join(path.read_text() for path in logs)
assert 'SYNTHETIC_TEST_TOKEN' not in contents
if not a.expect_old_timeout:
    completed = [line for line in contents.splitlines() if 'step=Complete area=poll' in line]
    assert any(int(line.split('elapsed_ms=')[1].split()[0]) >= 125000 for line in completed)
    assert not any(e['kind'] == 'reconnecting' for e in events), events
record = {'expected_old_timeout': a.expect_old_timeout, 'counts': result,
          'timings': {k:v for k,v in timings.items() if k != 'body_start'},
          'usb_commands_sent': 0, 'log_files': len(logs)}
(a.evidence / 'result.json').write_text(json.dumps(record, indent=2))
print(json.dumps(record))
