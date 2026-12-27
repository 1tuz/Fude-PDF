"""Serve dist locally and stop the server before WebKit reloads the document."""
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
from pathlib import Path
from subprocess import Popen, PIPE
from threading import Thread
import sys
import os

os.chdir(Path(__file__).resolve().parents[1])
class Handler(SimpleHTTPRequestHandler):
    def __init__(self,*args,**kwargs):
        super().__init__(*args,directory='dist',**kwargs)
    def log_message(self,*args): pass

class Server(ThreadingHTTPServer):
    request_queue_size = 128

with Server(('127.0.0.1',0),Handler) as server:
    thread = Thread(target=server.serve_forever,daemon=True)
    thread.start()
    stopped = False
    with Popen(['./.webkit-check','390',str(server.server_port),'offline'], stdout=PIPE,text=True) as test:
        for line in test.stdout:
            print(line.rstrip(),flush=True)
            if 'READY FOR OFFLINE' in line:
                server.shutdown()
                server.server_close()
                stopped = True
        sys.exit(test.wait() or (0 if stopped else 1))
