#!/usr/bin/env python3
"""Make backups while records are saved, changed and deleted, files are merged and indexes come and go. Then start a new Speir
from each, and check that it has everything that was confirmed before the backup, and nothing from after it."""
import argparse, base64, http.client, json, os, pathlib, random, shutil, subprocess, tarfile, tempfile, threading, time
from server import Client, NDJSON, Server

a = argparse.ArgumentParser(description=__doc__); a.add_argument('--rounds', type=int, default=6); a.add_argument('--binary'); a = a.parse_args()
r, wrong = random.Random(3), 0
LONG = 'long-' + 'x' * 200  # Its path doesn't fit in the header of a tar.
def check(ok, *what):
    global wrong
    if not ok: wrong += 1; print('WRONG', *what)

def download(port, headers={}, most=None):
    c = http.client.HTTPConnection('127.0.0.1', port, timeout=60); c.request('GET', '/_backup', headers=headers); got = c.getresponse()
    if most is not None: got.read(most); c.sock and c.sock.close(); got.close(); return
    body = got.read(); return got.status, dict(got.getheaders()), body

written = {}  # Each writer's records, as id -> list of (when it was sent, when it was confirmed, value).
def writer(n, server, stop):
    c, i, mine = Client(server.port), 0, r.__class__(n)
    while not stop.is_set():
        i += 1; ids = {f'{n}-{mine.randrange(300)}': mine.choice([None, i, i, i]) for _ in range(mine.choice([1, 20, 200]))}
        body = ''.join(json.dumps({'delete': {'_id': k}}) + '\n' if v is None else json.dumps({'index': {'_id': k}}) + '\n' + json.dumps({'v': v, 'text': f'word{v} ' * 40}) + '\n' for k, v in ids.items())
        sent = time.monotonic(); status, answer = c('POST', '/busy/_bulk' + mine.choice(['', '?refresh=true']), body, NDJSON); done = time.monotonic()
        if status != 200: check(False, answer); return
        for k, v in ids.items(): written.setdefault(k, []).append((sent, done, v))
def changer(server, stop):
    """Indexes with an alias each come and go, and files are merged."""
    c, n = Client(server.port), 0
    while not stop.is_set():
        n += 1
        for request in (('PUT', f'/made-{n}/_doc/1', {'n': n}), ('POST', '/_aliases', {'actions': [{'add': {'index': f'made-{n}', 'alias': 'now'}}] + [{'remove_index': {'index': f'made-{n - 1}'}}] * (n > 1)}), ('POST', f'/busy/_forcemerge?max_num_segments={r.choice([1, 3])}')):
            status, answer = c(*request); check(status in (200, 201), request, answer)

with Server(a.binary) as server:
    c = server.client
    # Everything else that's kept: settings, templates, synonyms, scripts, pipelines, a closed index and one with a long name.
    for request in (('PUT', '/busy', {'mappings': {'properties': {'v': {'type': 'integer'}}}}), ('PUT', '/_synonyms/some', {'synonyms_set': [{'id': 'a', 'synonyms': 'tent, shelter'}]}), ('PUT', '/_index_template/t', {'index_patterns': ['later-*'], 'template': {'mappings': {'properties': {'a': {'type': 'keyword'}}}}}),
                    ('PUT', '/_scripts/s', {'script': {'lang': 'painless', 'source': "doc['v'].value * 2"}}), ('PUT', '/_ingest/pipeline/p', {'processors': [{'set': {'field': 'from', 'value': 'p'}}]}), ('PUT', f'/{LONG}/_doc/1?refresh=true', {'a': 1}), ('PUT', '/shut/_doc/1', {'a': 1}), ('POST', '/shut/_close', None),
                    ('PUT', '/words', {'settings': {'analysis': {'filter': {'f': {'type': 'synonym_graph', 'synonyms_set': 'some', 'updateable': True}}, 'analyzer': {'x': {'tokenizer': 'standard', 'filter': ['lowercase', 'f']}}}}, 'mappings': {'properties': {'t': {'type': 'text', 'search_analyzer': 'x', 'analyzer': 'standard'}}}}), ('PUT', '/words/_doc/1', {'t': 'a shelter'})):
        status, answer = c(*request); assert status in (200, 201), (request, answer)
    stop = threading.Event(); threads = [threading.Thread(target=writer, args=(w, server, stop)) for w in range(3)] + [threading.Thread(target=changer, args=(server, stop))]
    for t in threads: t.start()
    made = []
    for _ in range(a.rounds):
        time.sleep(r.uniform(.1, 1)); began = time.monotonic(); status, headers, body = download(server.port); made.append((began, time.monotonic(), body))
        check(status == 200 and headers['content-type'] == 'application/x-tar' and int(headers['content-length']) == len(body) and headers['content-disposition'].startswith('attachment; filename="speir-'), status, headers, body[:200])
    download(server.port, most=1000)  # Whoever asked hangs up.
    stop.set()
    for t in threads: t.join()
    for _ in range(100):
        if not [f for f in os.listdir(f'{server.dir}/data') if f.startswith('.')]: break
        time.sleep(.1)
    check(not [f for f in os.listdir(f'{server.dir}/data') if f.startswith('.')], 'left behind', os.listdir(f'{server.dir}/data'))
    check(download(server.port)[0] == 200, 'no backup after one that was cut off')
    for n, (began, ended, body) in enumerate(made):
        new = Server(a.binary); tar = pathlib.Path(new.dir, 'b.tar'); tar.write_bytes(body); data = pathlib.Path(new.dir, 'data'); data.mkdir()
        with tarfile.open(tar) as t: names = t.getnames(); check(any(len(x) > 200 for x in names), 'no long path')
        subprocess.run(['tar', 'xf', tar, '-C', data], check=True)
        if n == 0: other = pathlib.Path(new.dir, 'other'); tarfile.open(tar).extractall(other, filter='data'); check(subprocess.run(['diff', '-r', data, other]).returncode == 0, 'unpacked in another way it is not the same')
        with new:
            c = new.client
            have = {h['_id']: h['_source']['v'] for h in c('POST', '/busy/_search', {'size': 10000, 'sort': ['v']})[1]['hits']['hits']}
            for k, own in written.items():
                before = [w for w in own if w[1] < began]; during = [w for w in own if w[1] >= began and w[0] <= ended]
                fine = [before[-1][2] if before else None] + [w[2] for w in during]
                check(have.get(k) in fine, f'backup {n}: {k} is {have.get(k)}, and could be {fine}')
            check(set(have) <= set(written), 'records from nowhere')
            s, now = c('GET', '/_alias/now'); there = sorted(i for i in c('GET', '/_mapping')[1] if i.startswith('made-')) if s == 200 else []
            check(s == 404 or len(now) == 1 and set(now) <= set(there) and len(there) < 3 and c('GET', '/now/_count')[1]['count'] == 1, f'backup {n}: aliases', now, there)
            check(c('GET', f'/{LONG}/_doc/1')[0] == 200 and c('GET', '/shut/_doc/1')[0] == 400, 'the other indexes')
            check(c('POST', '/words/_search', {'query': {'match': {'t': 'tent'}}})[1]['hits']['total']['value'] == 1, 'synonyms')
            check(all(c('GET', x)[0] == 200 for x in ('/_index_template/t', '/_scripts/s', '/_ingest/pipeline/p')), 'templates, scripts and pipelines')
            # It goes on as usual, and cleans up the files it came with.
            check(c('PUT', '/busy/_doc/new?refresh=true', {'v': 1})[0] == 201 and c('POST', '/busy/_forcemerge?max_num_segments=1')[0] == 200, 'saving in the restored one'); time.sleep(.3)
            folder = next(data.glob('busy/data-*')); ids = {f.name.split('.')[0] for f in folder.iterdir() if len(f.name) > 32 and not f.name.startswith('.')}
            check(len(ids) <= 2, f'backup {n}: files of {len(ids)} segments after merging them into one')

# Only for whoever may see everything, and one at a time.
with Server(a.binary, {'SPEIR_PASSWORD': 'made up'}) as server:
    basic = {'Authorization': 'Basic ' + base64.b64encode(b'elastic:made up').decode()}
    def ask(method, path, body=None, headers=basic):
        c = http.client.HTTPConnection('127.0.0.1', server.port, timeout=60); c.request(method, path, body if body is None or isinstance(body, bytes) else json.dumps(body), {'Content-Type': 'application/json', **headers}); x = c.getresponse(); return x.status, json.loads(x.read())
    key = lambda **o: {'Authorization': 'ApiKey ' + ask('POST', '/_security/api_key', {'name': 'k', **o})[1]['encoded']}
    few, whole = key(role_descriptors={'r': {'indices': [{'names': ['*'], 'privileges': ['all']}]}}), key()
    check(download(server.port)[0] == 401 and download(server.port, few)[0] == 403 and download(server.port, whole)[0] == 200, 'who may make a backup')
    ask('PUT', '/large/_doc/1', {'x': [base64.b64encode(os.urandom(30)).decode() for _ in range(700_000)]})
    c = http.client.HTTPConnection('127.0.0.1', server.port, timeout=60); c.request('GET', '/_backup', headers=basic); first = c.getresponse()
    status, _, body = download(server.port, basic); check(status == 429 and b'another backup is being made' in body, 'two at a time', status)
    first.read(); check(download(server.port, basic)[0] == 200, 'one after the other')

print(f"{len(made)} backups made during {sum(map(len, written.values()))} writes, {'all fine' if not wrong else f'{wrong} problems'}")
raise SystemExit(wrong > 0)
