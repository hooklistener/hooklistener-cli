"""Measure short waits against a loopback-only fake API that honors integer seconds."""
import json, os, subprocess, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from tempfile import TemporaryDirectory
from urllib.parse import urlparse, parse_qs

class Stub(BaseHTTPRequestHandler):
    def do_GET(self):
        delay = int(parse_qs(urlparse(self.path).query)['timeout'][0])
        self.server.calls.append(delay)
        time.sleep(delay)
        try:
            self.send_response(204)
            self.end_headers()
        except (BrokenPipeError, ConnectionResetError):
            pass  # The client may reach its local deadline before the server replies.

    def log_message(self, *args):
        pass

repo = Path(__file__).resolve().parents[2]
with TemporaryDirectory(dir=repo/'target') as home, ThreadingHTTPServer(('127.0.0.1',0), Stub) as server:
    threading.Thread(target=server.serve_forever,daemon=True).start()
    env=dict(PATH=os.environ['PATH'], HOME=home, HOOKLISTENER_TOKEN='fixture',
             HOOKLISTENER_ORG='northwind', HOOKLISTENER_API_URL='http://127.0.0.1:%s'%server.server_port)
    for family in ['inbox','endpoint']:
        for duration in ['0','500ms','1s','2s']:
            server.calls=[]
            start=time.monotonic()
            p=subprocess.run([repo/'target/debug/hooklistener','--json',family,'wait',
                '9f8e7d6c-5b4a-4c3d-8e2f-1a0b9c8d7e6f','--timeout',duration],
                env=env,capture_output=True,text=True,timeout=5)
            elapsed = time.monotonic()-start
            expected = {'0':0, '500ms':.5, '1s':1, '2s':2}[duration]
            assert server.calls == [int(expected + .5)], (duration,server.calls)
            assert expected <= elapsed < expected + .4, (duration,elapsed)
            assert p.returncode and json.loads(p.stdout)['error']['code']=='wait_timeout'
            print(family,duration,server.calls,round(elapsed*1000),'ms',p.returncode,'wait_timeout')
    server.shutdown()
