"""Loopback-only real runtime check. Server never supplies USB commands.

Exercises busy admission then a failed heartbeat and an unchanged fresh offer.
Only local USB enumeration/host observation is performed by normal startup.
"""
import argparse
import json
import os
from pathlib import Path
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

p = argparse.ArgumentParser()
p.add_argument('--runtime', type=Path, required=True)
p.add_argument('--evidence', type=Path, required=True)
p.add_argument('--expect-old-bug', action='store_true')
p.add_argument('--pause-route', choices=['poll','alive'])
p.add_argument('--join-race', action='store_true')
a = p.parse_args()
if a.join_race and a.pause_route != 'alive':
    p.error('--join-race requires --pause-route alive')
a.evidence.mkdir(parents=True, exist_ok=True)
profile = a.evidence / 'profile'
profile.mkdir(exist_ok=True)
state = dict(starts=0, polls=0, beats=0)
pause = {'session_control':1,'closed':True,'session_state':'paused','pause_reason':'capacity_reclaimed',
         'reconnect_required':True,'pairing_offer':None}
lock = threading.Lock()
events = []
recovered = threading.Event()
alive_held = threading.Event()
poll_failed = threading.Event()
class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_): pass
    def do_POST(self):
        size = int(self.headers.get('Content-Length', 0))
        assert size < 65536
        self.rfile.read(size)
        status = 200
        retry = None
        delay = 0
        wait_alive = False
        with lock:
            if self.path == '/v1/relay/start':
                state['starts'] += 1
                if state['starts'] == 1:
                    status, retry = 429, '2'
                    body = {'error': {'code': 'relay_busy', 'message': 'PRIVATE_SENTINEL_DO_NOT_LOG'}}
                else:
                    body = {'relay_token': 'SYNTHETIC_TOKEN_DO_NOT_LOG'}
                    if a.pause_route: body['session_control'] = 1
            elif self.path == '/v1/relay/alive':
                state['beats'] += 1
                if state['beats'] == 1 and not a.pause_route: status = 503
                body = {'alive': status == 200}
                if a.pause_route == 'alive': body = pause
                elif a.pause_route: body.update(session_control=1, session_state='pending')
            elif self.path == '/v1/relay/poll':
                state['polls'] += 1
                if state['polls'] == 2: delay = 5
                body = {'operation_active': True, 'connection_state': 'waiting',
                        'pairing_offer': {'pairing_id': 'synthetic-pair', 'user_code': 'ABCDE-FGHJK',
                                          'expires_at': int(time.time()) + 240}}
                if a.pause_route:
                    body.update(operation_active=False, session_control=1, session_state='pending')
                    if state['polls'] == 2:
                        if a.pause_route == 'poll': body, delay = pause, 0
                        else:
                            delay = 11
                            # A stale response must not reopen an authenticated
                            # terminal pause or execute even this invalid command.
                            body = {'session_control':1,'session_state':'paired','pairing_offer':None,
                                    'command':{'id':'late-test','expires_at':int(time.time())+60,
                                               'request':{'op':'test.must-never-run'}}}
                            if a.join_race: delay, status, body, wait_alive = 0, 503, {}, True
            else:
                raise AssertionError('Unexpected endpoint')
        if a.join_race and self.path == '/v1/relay/alive':
            alive_held.set()
            assert poll_failed.wait(15)
            time.sleep(.3)
        if wait_alive: assert alive_held.wait(15)
        if delay: time.sleep(delay)
        data = json.dumps(body).encode()
        self.send_response(status)
        self.send_header('Content-Type', 'application/json')
        self.send_header('Content-Length', str(len(data)))
        if retry: self.send_header('Retry-After', retry)
        self.end_headers()
        try: self.wfile.write(data)
        except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError): pass
        if wait_alive: poll_failed.set()

server = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
thread = threading.Thread(target=server.serve_forever, daemon=True)
thread.start()
process = subprocess.Popen([str(a.runtime.resolve()), 'connect', '--server',
                            f'http://127.0.0.1:{server.server_port}', '--desktop'],
    cwd=a.runtime.resolve().parent, env=dict(os.environ, LOCALAPPDATA=str(profile.resolve())),
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
    creationflags=getattr(subprocess, 'CREATE_NO_WINDOW', 0), text=True)
process.stdin.buffer.write(b'start\n')
process.stdin.buffer.flush()
def read():
    had_offer = False
    interrupted = False
    for line in process.stdout:
        if not line.startswith('VISOR_EVENT '): continue
        event = json.loads(line[len('VISOR_EVENT '):])
        events.append(event)
        if event['kind'] == 'website_unavailable' and had_offer: interrupted = True
        if event['kind'] == 'pairing':
            had_offer = True
            if interrupted and not a.pause_route: recovered.set()
        if event['kind'] == 'connection_paused' and a.pause_route: recovered.set()
reader = threading.Thread(target=read, daemon=True)
reader.start()
try:
    observed = recovered.wait(20 if a.pause_route else 14)
    if a.pause_route and observed:
        kinds = [event['kind'] for event in events]
        assert 'connection_pausing' in kinds
        assert 'paired' not in kinds[kinds.index('connection_pausing'):]
        before = dict(state)
        time.sleep(4)
        assert state == before, ('HTTP continued after pause', before, state)
finally:
    process.kill()
    process.wait(timeout=5)
    reader.join(timeout=3)
    server.shutdown()
    server.server_close()
assert state['starts'] == 2, state
if a.pause_route != 'poll': assert state['beats'] >= 1, state
assert any(e['kind'] == 'pairing' for e in events)
assert observed != a.expect_old_bug, (observed, state, [e['kind'] for e in events])
logs = list((profile / 'Visor/Companion/Diagnostics').glob('*.log'))
if not a.expect_old_bug:
    assert any(e.get('reason') == 'server_busy' and 2 <= e.get('seconds', 0) <= 3 for e in events)
    assert 1 <= len(logs) <= 2
    contents = '\n'.join(f.read_text() for f in logs)
    for secret in ['PRIVATE_SENTINEL_DO_NOT_LOG', 'SYNTHETIC_TOKEN_DO_NOT_LOG', 'ABCDE-FGHJK', 'synthetic-pair']:
        assert secret not in contents
    assert 'status=429' in contents and 'area=server_busy' in contents
    if not a.pause_route: assert 'status=503' in contents
    assert all(f.stat().st_size <= 256 * 1024 for f in logs)
result = dict(old_bug_expected=a.expect_old_bug, pause_route=a.pause_route, expected_event_observed=observed,
              join_race=a.join_race, counts=state, log_files=len(logs), usb_commands_sent=0)
(a.evidence / 'result.json').write_text(json.dumps(result, indent=2))
print(json.dumps(result))
