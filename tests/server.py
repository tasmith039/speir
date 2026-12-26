"""Shared by the tests: an HTTP client, and a Speir running on a temporary folder."""
import atexit, http.client, json, os, pathlib, shutil, signal, socket, subprocess, tempfile, threading, time

ROOT = pathlib.Path(__file__).resolve().parent.parent
JSON, NDJSON = 'application/json', 'application/x-ndjson'


class Client:
    """One keep-alive connection per thread."""
    def __init__(self, port, host='127.0.0.1'):
        self.address, self.local = (host, port), threading.local()

    def __call__(self, method, path, body=None, ctype=JSON, timeout=120):
        if body is not None and not isinstance(body, (bytes, str)): body = json.dumps(body)
        if isinstance(body, str): body = body.encode()
        c = getattr(self.local, 'c', None)
        if c is None:
            c = self.local.c = http.client.HTTPConnection(*self.address, timeout=timeout)
        try:
            if c.sock is None:
                c.connect(); c.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            c.request(method, path, body, {'Content-Type': ctype})
            r = c.getresponse(); raw = r.read()
        except (http.client.HTTPException, OSError):
            c.close(); self.local.c = None
            raise
        try: return r.status, json.loads(raw)
        except ValueError: return r.status, raw.decode(errors='replace')


def free_port():
    with socket.socket() as s:
        s.bind(('127.0.0.1', 0)); return s.getsockname()[1]


class Server:
    """`with Server() as s: s.client('GET', '/')`"""
    def __init__(self, binary=None, env=None):
        self.binary = binary or os.environ.get('SPEIR_BINARY') or ROOT / 'target/release/speir'
        self.dir, self.port, self.env = tempfile.mkdtemp(prefix='speir-test-'), free_port(), env or {}
        self.client, self.process = Client(self.port), None
        atexit.register(self.clean)

    def launch(self):
        env = {**os.environ, 'SPEIR_LISTEN': f'127.0.0.1:{self.port}', 'SPEIR_DATA': f'{self.dir}/data', **self.env}
        with open(f'{self.dir}/log', 'ab') as log: self.process = subprocess.Popen([self.binary], env=env, stdout=log, stderr=log)

    def start(self):
        self.launch()
        for _ in range(600):
            try:
                self.client('GET', '/'); return self
            except OSError:
                if self.process.poll() is not None: break
                time.sleep(0.05)
        raise SystemExit('Speir did not start:\n' + open(f'{self.dir}/log').read())

    def stop(self, sig=signal.SIGTERM):
        self.process.send_signal(sig); self.process.wait(20)

    def __enter__(self): return self.start()

    def clean(self):
        if self.process and self.process.poll() is None: self.stop()
        shutil.rmtree(self.dir, ignore_errors=True)

    def __exit__(self, *_): self.clean()
