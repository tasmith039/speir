#!/usr/bin/env python3
"""Check processors: what they're sent, what is saved, and that nothing is saved when one fails."""
import json, threading, time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from server import NDJSON, Server, free_port

calls = []

class Upper(BaseHTTPRequestHandler):
    """Turns `raw` into `text`. Some records make it misbehave."""
    def log_message(self, *_): pass
    def do_POST(self):
        asked = json.loads(self.rfile.read(int(self.headers['Content-Length']))); calls.append(asked); how = asked['docs'][0]['_source'].get('how')
        if how == 'slow': time.sleep(1.5)
        if how == 'hang': time.sleep(4)
        docs = [{'error': {'reason': 'not a letter'}} if d['_source'].get('raw') == 'bad' else {'_source': {'text': d['_source'].get('raw', '').upper(), 'from': d['_id'], 'pipeline': asked['pipeline']}} for d in asked['docs']]
        status, body = {'500': (500, 'oops'), 'text': (200, 'hello'), 'short': (200, '{"docs": []}'), 'empty': (200, '{"docs": [{}]}'), 'move': (302, '')}.get(how, (200, json.dumps({'docs': docs})))
        try: self.send_response(status); self.send_header('Location', '/'); self.send_header('Content-Length', str(len(body.encode()))); self.end_headers(); self.wfile.write(body.encode())
        except OSError: pass

port = free_port(); processor = ThreadingHTTPServer(('127.0.0.1', port), Upper); threading.Thread(target=processor.serve_forever, daemon=True).start()

with Server(env={'SPEIR_PROCESSORS': f'upper=http://127.0.0.1:{port}/, gone=http://127.0.0.1:{free_port()}/', 'SPEIR_PROCESSOR_TIMEOUT': '3'}) as server:
    call = server.client
    def lines(*rows): return ''.join(json.dumps(r) + '\n' for r in rows)
    def source(i, index='a'): return call('GET', f'/{index}/_doc/{i}')[1].get('_source')
    assert list(call('GET', '/_ingest/pipeline')[1]) == ['gone', 'upper'] and call('GET', '/_ingest/pipeline/no')[0] == 404 and call('PUT', '/_ingest/pipeline/x', {})[0] == 400
    # One record.
    assert call('PUT', '/a/_doc/1?pipeline=upper', {'raw': 'hey'})[0] == 201 and source(1) == {'text': 'HEY', 'from': '1', 'pipeline': 'upper'}
    assert calls[-1] == {'pipeline': 'upper', 'docs': [{'_index': 'a', '_id': '1', '_source': {'raw': 'hey'}}]}
    made = call('POST', '/a/_doc?pipeline=upper', {'raw': 'x'})[1]['_id']; assert source(made)['from'] == made
    assert call('PUT', '/a/_create/1?pipeline=upper', {'raw': 'x'})[0] == 409
    # Nothing is saved when it goes wrong, and the error says what did.
    for how, status, says in (('500', 502, 'status 500: oops'), ('text', 502, "isn't JSON"), ('short', 502, 'a list of 1'), ('empty', 502, 'without a \"_source\"'), ('move', 502, 'status 302'), ('hang', 502, "didn't")):
        got = call('PUT', f'/a/_doc/{how}?pipeline=upper', {'how': how}); assert got[0] == status and says in got[1]['error']['reason'], got; assert source(how) is None
    for name, status in (('gone', 502), ('nope', 400)): assert call('PUT', f'/a/_doc/z?pipeline={name}', {})[0] == status and source('z') is None
    got = call('PUT', '/a/_doc/1?pipeline=upper', {'raw': 'bad'}); assert got[0] == 400 and 'not a letter' in got[1]['error']['reason'] and source(1)['text'] == 'HEY'
    # Many: in batches, in order, and only the bad ones fail.
    calls.clear(); rows = [r for i in range(250) for r in ({'index': {'_id': f'm{i}'}}, {'raw': 'bad' if i == 7 else f'r{i}'})]
    status, r = call('POST', '/a/_bulk?pipeline=upper&refresh=true', lines(*rows), NDJSON)
    assert r['errors'] and [len(c['docs']) for c in calls] == [100, 100, 50] and [i for i, x in enumerate(r['items']) if 'error' in x['index']] == [7], r
    assert source('m249')['text'] == 'R249' and source('m7') is None
    r = call('POST', '/_bulk', lines({'index': {'_index': 'a', '_id': 'p', 'pipeline': 'upper'}}, {'raw': 'p'}, {'index': {'_index': 'a', '_id': 'q'}}, {'raw': 'q'}, {'delete': {'_index': 'a', '_id': 'm1'}}), NDJSON)[1]
    assert not r['errors'] and source('p')['text'] == 'P' and source('q') == {'raw': 'q'} and source('m1') is None
    assert call('POST', '/a/_bulk?pipeline=upper', lines({'update': {'_id': 'p'}}, {'doc': {}}), NDJSON)[1]['items'][0]['update']['result'] == 'noop'
    # An index's own processor, changed later, and kept over a restart.
    # (One that isn't there is only a mistake when something is written, as in Elasticsearch.)
    assert call('PUT', '/c', {'settings': {'default_pipeline': 'nope'}})[0] == 200 and call('PUT', '/c/_doc/1', {'raw': 'c'})[0] == 400
    assert call('PUT', '/b', {'settings': {'index': {'default_pipeline': 'upper'}}})[0] == 200
    call('PUT', '/b/_doc/1', {'raw': 'b'}); call('PUT', '/b/_doc/2?pipeline=_none', {'raw': 'b'}); call('POST', '/b/_bulk', lines({'index': {'_id': '3'}}, {'raw': 'c'}), NDJSON)
    assert [source(i, 'b').get('text') for i in (1, 2, 3)] == ['B', None, 'C']
    server.stop(); server.start(); assert call('GET', '/b/_settings')[1]['b']['settings']['index']['default_pipeline'] == 'upper'
    call('PUT', '/b/_doc/4', {'raw': 'd'}); assert source(4, 'b')['text'] == 'D'
    assert call('PUT', '/b/_settings', {'default_pipeline': None})[0] == 200; call('PUT', '/b/_doc/5', {'raw': 'e'}); assert source(5, 'b') == {'raw': 'e'}
    assert call('POST', '/_ingest/pipeline/upper/_simulate', {'docs': [{'_source': {'raw': 's'}}, {'_source': {'raw': 'bad'}}]})[1]['docs'][0]['doc']['_source']['text'] == 'S'
    # A slow processor doesn't hold up searches or other writes to the same index, however many requests wait for it.
    waiting = [threading.Thread(target=lambda i=i: call('PUT', f'/a/_doc/s{i}?pipeline=upper', {'how': 'slow', 'raw': 's'})) for i in range(40)]
    for t in waiting: t.start()
    time.sleep(.3); slowest = 0
    for _ in range(50): t = time.time(); assert call('POST', '/a/_search', {})[0] == 200; slowest = max(slowest, time.time() - t)
    assert slowest < .5, slowest
    for t in waiting: t.join()
    assert all(source(f's{i}') for i in range(40))
print(f'processors: all fine ({slowest * 1000:.0f} ms was the slowest search while 40 requests waited for a slow one)')
