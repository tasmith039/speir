#!/usr/bin/env python3
"""Reading and changing many records: scrolls, points in time, slices, `_update_by_query`, `_delete_by_query`, `_reindex`.

    tests/fuzzers/bulk.py 1 300            seed, and how many rounds
    tests/fuzzers/bulk.py 1 0 messages     only the requests that are wrong in some way, and what is said about them
"""
from common import *
import http.server,re,threading
R.seed(int(sys.argv[1]) if len(sys.argv)>1 else 1); N=int(sys.argv[2]) if len(sys.argv)>2 else 200; MODE=sys.argv[3] if len(sys.argv)>3 else ''

class Mark(http.server.BaseHTTPRequestHandler):
    """The same as the pipeline that Elasticsearch gets below."""
    def do_POST(s):
        docs=json.loads(s.rfile.read(int(s.headers['content-length'])))['docs']
        raw=json.dumps({'docs':[{'_source':{**d['_source'],'by':'mark'}} for d in docs]}).encode()
        s.send_response(200); s.send_header('content-length',str(len(raw))); s.end_headers(); s.wfile.write(raw)
    def log_message(s,*a): pass
web=http.server.ThreadingHTTPServer(('127.0.0.1',0),Mark); threading.Thread(target=web.serve_forever,daemon=True).start()
sp=Server(env={'SPEIR_PROCESSORS':f'mark=http://127.0.0.1:{web.server_port}/'}).start(); SP=f'http://127.0.0.1:{sp.port}'
call(ES,'PUT','/_ingest/pipeline/mark',{'processors':[{'set':{'field':'by','value':'mark'}}]})
M={'properties':{'n':{'type':'integer'},'t':{'type':'text'},'k':{'type':'keyword'},'d':{'type':'date'}}}
SET={'number_of_shards':1,'number_of_replicas':0}
bad=done=0
class Close(Diff):
    def __init__(s): pass
CLOSE=Close().close
def both(m,p,b=None,ct='application/json'): return call(ES,m,p,b,ct),call(SP,m,p,b,ct)
def clean(r):
    if isinstance(r,dict): return {k:clean(v) for k,v in r.items() if k not in ('took','_scroll_id','pit_id','_shards','index_uuid','shard','root_cause','_seq_no')}
    if isinstance(r,list): return [clean(v) for v in r]
    return re.sub(r'(seqNo \[)\d+',r'\1N',r) if isinstance(r,str) else r
def why(r):
    e=r[1].get('error') if isinstance(r[1],dict) else None
    if not isinstance(e,dict): return None
    if e.get('failed_shards'): e=e['failed_shards'][0]['reason']
    return re.sub(r'^\[\d+:\d+\] ','',e['reason'] or '')
def differ(what,a,c):
    global bad; bad+=1
    print('\nDIFF',what[:700]); print('  es   ',json.dumps(a)[:700]); print('  speir',json.dumps(c)[:700])
def same(m,p,b=None,words=False):
    """Send it to both, and compare the whole answer."""
    global done; done+=1
    a,c=both(m,p,b); x,y=clean(a[1]),clean(c[1])
    label=f'{m} {p} {json.dumps(b)}'
    if a[0]!=c[0]: differ(label,[a[0],why(a) or x],[c[0],why(c) or y])
    elif 'error' in (x or {}):
        if words and why(a)!=why(c): differ(label,why(a),why(c))
    elif x!=y: differ(label,x,y)
    return a,c
def fill(name,docs,mapping=M):
    both('DELETE','/'+name)
    a,c=both('PUT','/'+name,{'settings':SET,'mappings':mapping}); assert a[0]==c[0]==200,(a,c)
    lines=''.join(json.dumps({'index':{'_id':i,**({'routing':d['r']} if 'r' in d else {})}})+'\n'+json.dumps({k:v for k,v in d.items() if k!='r'})+'\n' for i,d in docs.items())
    if lines: a,c=both('POST',f'/{name}/_bulk?refresh=true',lines,'application/x-ndjson'); assert not a[1]['errors'] and not c[1]['errors']
def doc():
    d={'n':R.randint(0,9),'t':' '.join(R.choice(W) for _ in range(R.randint(1,5))),'k':R.choice('abcdef'),'d':f'2026-0{R.randint(1,9)}-01'}
    if R.random()<.15: d.pop(R.choice(list(d)))
    if R.random()<.1: d['r']=R.choice('xyz')
    return d
def dump(name):
    """Everything in an index, from both."""
    both('POST',f'/{name}/_refresh')
    return [(r[0],sorted((h['_id'],h['_version'],h.get('_routing'),json.dumps(h['_source'],sort_keys=True)) for h in r[1]['hits']['hits']) if r[0]==200 else why(r)) for r in both('POST',f'/{name}/_search',{'size':2000,'version':True})]
def check(name,what):
    a,c=dump(name)
    if a!=c:
        if a[0]==c[0]==200: x,y=[{h[0]:h for h in r[1]} for r in (a,c)]; a,c=[[len(r[1]),[h for h in r[1] if x.get(h[0])!=y.get(h[0])][:4]] for r in (a,c)]
        differ(f'{name} after {what}',a,c)

# ---- requests that are wrong, or about nothing ----------------------------------------------------------------------
if MODE!='random':
    fill('a',{str(i):{'n':i%3,'t':'red lamp %d'%i,'k':'k%d'%i} for i in range(7)}); fill('b',{'1':{'n':1},'2':{'n':2}}); fill('shut',{'1':{'n':1}}); both('POST','/shut/_close'); both('DELETE','/c'); both('DELETE','/none')
    say=lambda *a: same(*a,words=True)
    S='/a/_search?scroll=1m'
    for b in ({'size':0},{'from':1},{'from':0},{'search_after':[1],'sort':['n']},{'collapse':{'field':'k'}},{'rescore':{'window_size':2,'query':{'rescore_query':{'match_all':{}}}}},{'track_total_hits':False},{'track_total_hits':3},{'track_total_hits':True},{'size':10001},{'pit':{'id':'x'}},{'size':0,'from':3},{'slice':{'id':1,'max':1}},{'slice':{'id':3,'max':3}},{'slice':{'id':-1,'max':3}},{'slice':{'id':0}},{'slice':{'id':0,'max':2000}},{'slice':{'id':0,'max':2,'x':1}},{'sort':'nope'},{'size':2,'sort':['n','k'],'aggs':{'x':{'terms':{'field':'k'}}}}): say('POST',S,b)
    for u in ('scroll=2d','scroll=abc','scroll=0','scroll=-1','scroll=1.5m','scroll=1m&request_cache=true','scroll=1m&request_cache=false','scroll=1m&rest_total_hits_as_int=true','scroll=1m&from=2'): say('POST','/a/_search?'+u,{})
    for i in ('none','shut'):
        for u in ('','&ignore_unavailable=true'): say('POST',f'/{i}/_search?scroll=1m{u}',{}); say('POST',f'/{i}/_pit?keep_alive=1m{u}'); say('POST',f'/{i}/_update_by_query?refresh{u}'); say('POST',f'/{i}/_delete_by_query?refresh{u}',{'query':{'match_all':{}}})
    say('POST','/a/_search',{'slice':{'id':0,'max':2}})
    for m,p,b in (('POST','',{}),('GET','',None),('POST','',{'scroll':'1m'}),('POST','',{'scroll_id':'abc'}),('POST','',{'scroll_id':'abc','x':1}),('DELETE','',{}),('DELETE','',None),('DELETE','',{'scroll_id':[]}),('DELETE','',{'scroll_id':'abc'}),('DELETE','/_all',None)): same(m,'/_search/scroll'+p,b)
    for u in ('','?keep_alive=x','?keep_alive=3d'): say('POST','/a/_pit'+u)
    for b in (None,{},{'id':'x'},{'x':1}): same('DELETE','/_pit',b)
    for b in ({'pit':{}},{'pit':{'id':'x','y':1}}): same('POST','/_search',b)
    def with_id(m,p,make,open_=lambda h:call(h,'POST','/a/_pit?keep_alive=1m')[1]['id'],words=True):
        global done; done+=1
        a,c=[call(h,m,p,make(open_(h))) for h in (ES,SP)]
        if a[0]!=c[0] or (clean(a[1])!=clean(c[1]) if 'error' not in (a[1] or {}) else words and why(a)!=why(c)): differ(f'{m} {p} {json.dumps(make("ID"))}',[a[0],why(a) or clean(a[1])],[c[0],why(c) or clean(c[1])])
    P=lambda **k:lambda i:{'pit':{'id':i},**k}
    for p in ('/a/_search','/_search?routing=x','/_search?preference=x','/_search?ignore_unavailable=true','/a/_search?routing=x','/_search?scroll=1m','/_search','/_search?rest_total_hits_as_int=true'): with_id('POST',p,P())
    for b in (P(size=0),P(sort=['_score']),P(sort=['n'],size=3),P(sort=['n','k'],size=3),P(sort=[{'n':'desc'},{'k':'desc'}],search_after=[1,'k4']),P(sort=['n'],search_after=[1]),P(sort=['n','k'],search_after=[1]),P(sort=['n'],search_after=[1,2,3]),P(sort=['k'],search_after=['k2',99999999999],track_total_hits=False),P(from_=1),P(**{'from':2}),P(sort=['k'],**{'from':2}),P(collapse={'field':'k'}),P(sort=['k'],collapse={'field':'k'},search_after=['k3']),P(slice={'id':0,'max':1}),P(search_after=[1]),P(aggs={'x':{'sum':{'field':'n'}}},size=1),P(track_total_hits=2),P(size=20000),lambda i:{'pit':{'id':i,'keep_alive':'5d'}}): with_id('POST','/_search',b)
    with_id('DELETE','/_pit',lambda i:{'id':i}); scroll=lambda h:call(h,'POST',S,{'size':2})[1]['_scroll_id']
    for b in (lambda i:{'scroll_id':i},lambda i:{'scroll_id':i,'scroll':'1m'},lambda i:{'scroll_id':i,'scroll':'9d'}): with_id('POST','/_search/scroll',b,scroll)
    with_id('DELETE','/_search/scroll',lambda i:{'scroll_id':[i]},scroll); with_id('DELETE','/_search/scroll',lambda i:{'scroll_id':i},scroll)
    U='/a/_update_by_query?refresh=true'
    for u in ('','&max_docs=0','&max_docs=-1','&max_docs=3','&max_docs=x','&size=3','&from=1','&conflicts=x','&conflicts=proceed','&slices=0','&slices=x','&slices=auto','&slices=3','&slices=9&max_docs=3','&slices=1','&q=n:1','&q=n:1&sort=k:desc&max_docs=1','&scroll_size=2','&scroll_size=0','&scroll_size=20000','&scroll=1m','&search_timeout=1m','&timeout=1m','&wait_for_active_shards=1','&routing=x','&stats=x','&version=true','&nope=1','&pipeline=none','&pipeline=mark','&pipeline=_none','&requests_per_second=-1'):
        same('POST',U+u,{}); same('POST',U.replace('update','delete')+u+'&max_docs=0'*('max_docs' not in u),{'query':{'term':{'n':77}}})
    for b in ({'max_docs':2},{'max_docs':0},{'max_docs':-1},{'conflicts':'proceed'},{'conflicts':'x'},{'slice':{'id':0,'max':1}},{'sort':['n'],'max_docs':1},{'query':{'nope':{}}},{'query':None},{'nope':1},{'size':2},{'query':{'term':{'n':99}}},[]): same('POST',U,b); 
    same('POST',U+'&max_docs=2',{'max_docs':1}); same('POST',U+'&max_docs=1',{'max_docs':1}); same('POST',U+'&slices=2',{'slice':{'id':0,'max':2}})
    for b in (None,{},{'query':None},{'query':{'term':{'n':99}}}): same('POST','/a/_delete_by_query?refresh=true',b)
    X='/_reindex?refresh=true'; src=lambda **k:{'source':{'index':'a',**k.pop('source',{})},'dest':{'index':'c',**k.pop('dest',{})},**k}
    for b in (None,{},{'source':{'index':'a'}},{'dest':{'index':'c'}},src(dest={'index':'a'}),src(source={'index':'none'}),src(source={'index':'shut'}),src(dest={'index':'shut'}),src(dest={'index':'BAD'}),src(source={'query':{'term':{'n':99}}}),src(nope=1),src(source={'nope':1}),src(dest={'nope':1}),src(max_docs=2,source={'sort':['n','k']}),src(),src(),src(dest={'op_type':'create'}),src(dest={'op_type':'create'},conflicts='proceed'),src(dest={'op_type':'x'}),src(dest={'version_type':'x'}),src(dest={'version_type':'internal'}),src(dest={'version_type':'external'}),src(dest={'version_type':'external'},conflicts='proceed'),src(dest={'version_type':'external_gte'}),src(dest={'version_type':'external','op_type':'create'}),
              src(dest={'routing':'discard'}),src(dest={'routing':'keep'}),src(dest={'routing':'=q'}),src(dest={'routing':'q'}),src(dest={'pipeline':'mark'}),src(dest={'pipeline':'none'}),src(conflicts='x'),src(max_docs=0),src(max_docs=-1),src(source={'size':2}),src(source={'size':0}),src(source={'size':20000}),src(source={'index':['a','b']}),src(source={'index':'a,b'}),src(source={'index':[]}),src(source={'index':['a','c']}),src(source={'_source':['n']}),src(source={'_source':False}),src(source={'_source':{'excludes':['t']}}),src(source={'sort':[{'n':'desc'},'k']},max_docs=3),src(source={'slice':{'id':0,'max':1}}),src(size=2),src(source={'query':{'nope':{}}})):
        same('POST',X,b); check('c',json.dumps(b)); (R.random()<.3 or b in (src(),)) and both('DELETE','/c')
    for i in ('x','x:1','speir:99999'): same('GET','/_tasks/'+i)
    # In the background.
    ids=[r[1]['task'] for r in both('POST','/_reindex?wait_for_completion=false&slices=2',src(source={'index':'b'},dest={'index':'c2'}))]
    a,c=[call(h,'GET',f'/_tasks/{i}?wait_for_completion=true&timeout=10s') for h,i in zip((ES,SP),ids)]
    for r in (a,c):
        t=r[1]['task']; [t.pop(k) for k in ('node','id','start_time_in_millis','running_time_in_nanos')]; [x.pop('slices') for x in (t['status'],r[1]['response'])]; [x.pop('batches') for x in (t['status'],r[1]['response'])]
    if clean(a[1])!=clean(c[1]): differ('task',clean(a[1]),clean(c[1]))
    ids=[r[1]['task'] for r in both('POST','/a/_update_by_query?wait_for_completion=false',{'query':{'nope':{}}})] if both('POST','/a/_update_by_query?wait_for_completion=false',{'query':{'nope':{}}})[0][0]==200 else []
    if ids:
        a,c=[call(h,'GET',f'/_tasks/{i}?wait_for_completion=true') for h,i in zip((ES,SP),ids)]; print('task that fails',a[0],sorted(a[1]),c[0],sorted(c[1]))

# ---- random jobs and pages ------------------------------------------------------------------------------------------
def query():
    return R.choice([None,{'match_all':{}},{'match':{'t':R.choice(W)}},{'range':{'n':{'gte':R.randint(0,9)}}},{'terms':{'k':R.sample('abcdef',2)}},{'bool':{'must_not':[{'term':{'n':R.randint(0,9)}}]}},{'bool':{'should':[{'match':{'t':R.choice(W)}},{'match':{'t':R.choice(W)}}]}},{'exists':{'field':'k'}}])
def change(name):
    """Something else that happens meanwhile. What's deleted isn't written again: Elasticsearch remembers its version for a minute."""
    ids=[i for i in range(400) if i%10!=3]
    both('POST',f'/{name}/_bulk?refresh=true',''.join(json.dumps({'index':{'_id':str(i)}})+'\n'+json.dumps({'n':5,'t':'changed meanwhile','uid':i})+'\n' for i in R.choices(ids,k=R.randint(1,40)))+json.dumps({'delete':{'_id':str(R.randint(0,29)*10+3)}})+'\n','application/x-ndjson')
KEYS=[None,['_doc'],[{'n':'asc'},{'uid':'asc'}],[{'k':{'order':'desc','missing':'_first'}},{'uid':'desc'}],[{'d':'desc'},{'n':'asc'},{'uid':'asc'}],['_score',{'uid':'asc'}],['uid']]
def pages(host,kind,name,body,sl,changes):
    out=[]
    if kind=='scroll':
        r=call(host,'POST',f'/{name}/_search?scroll=1m',{**body,**({'slice':sl} if sl else {})})
        while True:
            assert r[0]==200,(r,body)
            out.append(clean(r[1]))
            if changes: yield out,False
            if not r[1]['hits']['hits']: break
            r=call(host,'POST','/_search/scroll',{'scroll':'1m','scroll_id':r[1]['_scroll_id']})
        call(host,'DELETE','/_search/scroll',{'scroll_id':r[1]['_scroll_id']})
    else:
        pit=call(host,'POST',f'/{name}/_pit?keep_alive=1m')[1]['id']; after=None
        while True:
            r=call(host,'POST','/_search',{**body,'pit':{'id':pit,'keep_alive':'1m'},**({'slice':sl} if sl else {}),**({'search_after':after} if after else {})}); assert r[0]==200,(r,body)
            pit=r[1]['pit_id']; hits=r[1]['hits']['hits']; out.append(clean(r[1]))
            if changes: yield out,False
            if not hits: break
            after=hits[-1]['sort']
        call(host,'DELETE','/_pit',{'id':pit})
    yield out,True
def rounds():
    n=R.choice([0,1,5,60,300]); docs={str(i):{**doc(),'uid':i} for i in range(n)}
    fill('x',docs,{'properties':{**M['properties'],'uid':{'type':'integer'}}}); both('DELETE','/y')
    if R.random()<.5: change('x')
    for _ in range(4):
        # Pages: the same order when it's a full one, otherwise the same records.
        kind=R.choice(['scroll','pit']); q=query(); sort=R.choice(KEYS); body={'size':R.choice([1,3,50,1000]) if n<100 else R.choice([30,77,1000])}
        # How rare a word is counts deleted records too, until files are merged, and that's at another time in each.
        if q and (not sort or '_score' in sort): q={'constant_score':{'filter':q,'boost':1.5}}
        if q: body['query']=q
        if sort: body['sort']=sort
        elif kind=='pit': body['sort']=['_shard_doc']
        if kind=='pit' and R.random()<.3: body['track_total_hits']=False
        if R.random()<.3: body['version']=True
        if R.random()<.3 and kind=='scroll': body['aggs']={'k':{'terms':{'field':'k','order':{'_key':'asc'}}}}
        parts=R.choice([1,1,1,2,5]); changes=R.random()<.4 and parts==1
        got=[[],[]]
        for s in range(parts):
            sl={'id':s,'max':parts} if parts>1 else None
            its=[pages(h,kind,'x',body,sl,changes) for h in (ES,SP)]
            while its:
                step=[next(i) for i in its]
                if changes and R.random()<.5: change('x')
                if step[0][1]!=step[1][1]: differ(f'pages of {kind} {json.dumps(body)}',len(step[0][0]),len(step[1][0])); break
                if step[0][1]: [g.append(o) for g,(o,_) in zip(got,step)]; break
        global done; done+=1
        total_order=sort and {'uid':'asc'} in sort or sort==['uid'] or sort and {'uid':'desc'} in sort
        strip=lambda h:{k:(v[:-1] if kind=='pit' and k=='sort' else v) for k,v in h.items() if k!='sort' or total_order}
        flat=[[strip(h) for part in g for page in part for h in page['hits']['hits']] for g in got]
        if parts>1 or not total_order: flat=[sorted(f,key=lambda h:int(h['_id'])) for f in flat]
        if not CLOSE(*flat): differ(f'{kind} {parts} parts, changes {changes}, {json.dumps(body)}',flat[0],flat[1])
        if parts==1:
            heads=[[{**page,'hits':{k:v for k,v in page['hits'].items() if k!='hits'},'n':len(page['hits']['hits'])} for page in g[0]] for g in got]
            if not CLOSE(*heads): differ(f'pages of {kind} {json.dumps(body)}',heads[0],heads[1])
    for _ in range(6):
        what=R.choice(['update','delete','reindex','reindex']); q=query(); most=R.choice([None,None,None,1,7,150]); par=['refresh=true']; proceed=R.random()<.5
        slices=R.choice([1,1,1,2,4]); size=R.choice([None,None,3,50])
        if slices>1 and (most is None or most>=slices): par.append(f'slices={slices}')
        else: slices=1
        # Which ones are done when not all are is only the same with an order.
        ordered=most is not None or not proceed and what=='reindex'
        if ordered and slices>1: most=None; par=['refresh=true']; slices=1; ordered=not proceed and what=='reindex'
        if what=='reindex':
            b={'source':{'index':'x'},'dest':{'index':'y'}}
            if q: b['source']['query']=q
            if ordered: b['source']['sort']=['uid']
            if size: b['source']['size']=size
            if R.random()<.3: b['source']['_source']=R.choice([['n','uid'],{'excludes':['t']}])
            b['dest'].update(R.choice([{},{'op_type':'create'},{'version_type':'external'},{'version_type':'external_gte'},{'version_type':'internal'}])); b['dest'].update(R.choice([{},{},{'pipeline':'mark'}])); b['dest'].update(R.choice([{},{'routing':'discard'},{'routing':'=z'}]))
            if proceed: b['conflicts']='proceed'
            p='/_reindex'
        else:
            b={'query':q or {'match_all':{}}}
            if what=='delete' and R.random()<.8: b={'query':{'bool':{'must':[b['query']],'filter':[{'term':{'k':R.choice('abcdef')}}]}}}
            if ordered: b['sort']=['uid']
            if size: par.append(f'scroll_size={size}')
            if what=='update' and R.random()<.5: par.append('pipeline=mark')
            if proceed: par.append('conflicts=proceed')
            p=f'/x/_{what}_by_query'
        if most: b['max_docs']=most
        a,c=both('POST',f'{p}?{"&".join(par)}',b); label=f'{p}?{"&".join(par)} {json.dumps(b)}'; done+=1
        x,y=clean(a[1]),clean(c[1])
        if slices>1:
            for r in (x,y): r.pop('slices',None); r.pop('batches',None)
        if a[0]!=c[0] or not CLOSE(x,y): differ(label,[a[0],x],[c[0],y])
        check('x',label); check('y',label)
if MODE!='messages':
    for i in range(N): rounds()
print(f'{done} compared, {bad} differ')
for i in ('a','b','c','c2','x','y','shut'): call(ES,'DELETE','/'+i)
sp.__exit__(None,None,None)
