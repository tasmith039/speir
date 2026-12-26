"""Random requests for one feature at a time, sent to a real Elasticsearch on localhost:9200 and to a Speir each script
starts itself, with the same records in both. Prints every difference.

    cargo build --release
    tests/fuzzers/nested.py 1 400        seed, and how many requests
    tests/fuzzers/highlight.py 1 400     also: plain, loose
    tests/fuzzers/complete.py 1 400 many   or: one, equal
    tests/fuzzers/strings.py             the same requests every time, as scores.py

Differences that are known: the README's "Where it differs", ties between completions, and scores' last digits.
"""
import json,os,random,sys,math,pathlib,urllib.request,urllib.error
sys.path.insert(0,str(pathlib.Path(__file__).resolve().parent.parent))
ES=os.environ.get('ES','http://localhost:9200') # Another one, to run several of these at once.
def call(h,m,p,b=None,ct='application/json'):
    d=b.encode() if isinstance(b,str) else json.dumps(b).encode() if b is not None else None
    r=urllib.request.Request(h+p,data=d,method=m,headers={'content-type':ct})
    try:
        with urllib.request.urlopen(r) as x: t=x.read(); s=x.status
    except urllib.error.HTTPError as e: t=e.read(); s=e.code
    try: return s,json.loads(t or b'null')
    except ValueError: return s,t.decode()
from server import Server
def why(e):
    # What went wrong at the bottom of it.
    if e.get('failed_shards'): e=e['failed_shards'][0]['reason']
    said=json.dumps(e.get('root_cause',e))
    while e.get('caused_by'): e=e['caused_by']; said=f"{e['type']}: {e['reason']}"
    return said
R=random.Random(5)
W='red fox lamp desk oak pine small running foxes chair box the of quick brown cat dog runner blue table old new'.split()
MAP={'properties':{'title':{'type':'text','fields':{'raw':{'type':'keyword'},'x':{'type':'text','analyzer':'english'}}},'body':{'type':'text','analyzer':'english'},'brand':{'type':'keyword'},'low':{'type':'keyword','normalizer':'lowercase'},'tags':{'type':'keyword'},'price':{'type':'float'},'n':{'type':'integer'},'day':{'type':'date'},'ok':{'type':'boolean'},'fl':{'type':'flattened'},'nd':{'type':'integer','index':False},'parts':{'type':'nested','properties':{'k':{'type':'keyword'},'v':{'type':'integer'}}},'bin':{'type':'binary'},'al':{'type':'alias','path':'brand'},'list':{'type':'text'}}}
def words(a,b): return ' '.join(R.choice(W) for _ in range(R.randint(a,b)))
def doc(i):
    d={'title':words(1,6),'body':words(3,30)+'. '+words(3,20).capitalize()+'.','brand':R.choice(['Acme','acme x','Bolt','Fox','red']),'low':R.choice(['AB','ab c','Abc','red']),'tags':R.sample(['a','b','c','red fox'],R.randint(0,3)),'price':R.choice([1,1.5,2,5,9.99,20]),'n':R.randint(0,30),'day':f'2026-0{R.randint(1,6)}-1{R.randint(0,9)}','ok':R.random()<.5,'fl':{'a':R.choice(['b','red','fox']),'c':{'d':R.choice(['x','red'])}},'nd':R.randint(0,5),'parts':[{'k':R.choice('xyz'),'v':R.randint(0,5)} for _ in range(R.randint(0,3))],'list':[words(1,4) for _ in range(R.randint(0,3))]}
    if R.random()<.2: d.pop(R.choice(['brand','price','n','day','title']))
    return d
DOCS=[doc(i) for i in range(400)]
class Diff:
    broken=() # What Elasticsearch says when it's itself that's broken.
    def __init__(s,mapping=MAP,docs=DOCS,settings=None):
        s.server=Server().start(); s.sp=f'http://127.0.0.1:{s.server.port}'; s.n=s.bad=s.refused=0
        s.setup(mapping,docs,settings)
    def setup(s,mapping,docs,settings=None):
        s.both('DELETE','/s',quiet=True); s.both('PUT','/s',{'mappings':mapping,'settings':{'number_of_replicas':0,**(settings or {})}})
        s.both('POST','/s/_bulk?refresh=true',''.join(json.dumps({'index':{'_id':str(i)}})+'\n'+json.dumps(d)+'\n' for i,d in enumerate(docs)),ct='application/x-ndjson')
        call(ES,'PUT','/s/_settings',{'index':{'highlight':{'max_analyzed_offset':1000000}}})
    def both(s,m,p,b=None,ct='application/json',quiet=False):
        a,c=call(ES,m,p,b,ct),call(s.sp,m,p,b,ct)
        if not quiet and ((a[0]<300)!=(c[0]<300) or (isinstance(a[1],dict) and a[1].get('errors')!=c[1].get('errors'))): print('SETUP',m,p,a[0],json.dumps(a[1])[:300],c[0],json.dumps(c[1])[:300])
        return a,c
    def close(s,a,b):
        if isinstance(a,dict) and isinstance(b,dict): return a.keys()==b.keys() and all(s.close(a[k],b[k]) for k in a)
        if isinstance(a,list) and isinstance(b,list): return len(a)==len(b) and all(map(s.close,a,b))
        if isinstance(a,bool) or isinstance(b,bool): return a is b
        if isinstance(a,(int,float)) and isinstance(b,(int,float)): return math.isclose(a,b,rel_tol=2e-6,abs_tol=1e-7)
        return a==b
    def search(s,body,name='',path='/s/_search',cut=500,strip=('_source',)):
        s.n+=1
        b={'size':1000,'track_total_hits':True,**body}
        a,c=call(ES,'POST',path,b),call(s.sp,'POST',path,b)
        clean=lambda r:{'hits':{**r['hits'],'hits':[{k:v for k,v in h.items() if k not in strip} for h in r['hits']['hits']]},'aggs':r.get('aggregations'),'suggest':r.get('suggest')}
        label=name or json.dumps(body)[:900]
        if a[0]!=200 and c[0]!=200:
            e=[x[1]['error'] for x in (a,c)]; return
        if a[0]!=200 or c[0]!=200:
            w=a if a[0]!=200 else c
            if c[0]!=200 and 'Speir' in c[1]['error']['reason']: s.refused+=1; print('refused',label,'\n   ',c[1]['error']['reason'][:200]); return
            if a[0]!=200 and any(k in why(a[1]['error']) for k in s.broken): return
            s.bad+=1; print('STATUS',label,'\n    es',a[0],'speir',c[0],why(w[1]['error'])[:cut]); return
        x,y=clean(a[1]),clean(c[1])
        if s.close(x,y): return
        # Scores that only differ in rounding can swap places.
        def sorted_(r):
            out=[]; last=None
            for h in r['hits']['hits']:
                if h.get('_score') is None: return r
                if last is not None and not isinstance(h['_score'],str) and not isinstance(last,str) and abs(h['_score']-last)<=3e-6*abs(last): out[-1].append(h)
                else: out.append([h]); last=h['_score']
            return {**r,'hits':{**r['hits'],'hits':[h for g in out for h in sorted(g,key=lambda h:int(h['_id']) if h.get('_id','').isdigit() else 0)]}}
        x,y=sorted_(x),sorted_(y)
        if s.close(x,y): return
        s.bad+=1; print('DIFF',s.bad,label)
        if x['hits'].get('total')!=y['hits'].get('total') or x['hits']['max_score']!=y['hits']['max_score']: print('    total',x['hits'].get('total'),y['hits'].get('total'),'max',x['hits']['max_score'],y['hits']['max_score'])
        l,m=[[h['_id'] for h in r['hits']['hits']] for r in (x,y)]
        if len(l)!=len(m): print('    only es',[i for i in l if i not in m][:9],'only speir',[i for i in m if i not in l][:9],'of',len(l),len(m))
        for h,g in zip(x['hits']['hits'],y['hits']['hits']):
            if not s.close(h,g) and h.get('highlight')!=g.get('highlight') and h['_id']==g['_id']:
                a,b=h.get('highlight') or {},g.get('highlight') or {}
                for k in sorted({*a,*b}):
                    if a.get(k)!=b.get(k): s.near(h['_id'],k,json.dumps(a.get(k),ensure_ascii=False),json.dumps(b.get(k),ensure_ascii=False))
                break
            if not s.close(h,g): print('    es   ',json.dumps(h,ensure_ascii=False)[:cut]); print('    speir',json.dumps(g,ensure_ascii=False)[:cut]); break
        for k in ('aggs','suggest'):
            if not s.close(x[k],y[k]): print('    es   ',k,json.dumps(x[k],ensure_ascii=False)[:cut]); print('    speir',k,json.dumps(y[k],ensure_ascii=False)[:cut])
    def near(s,i,k,x,y):
        n=next((j for j,(p,q) in enumerate(zip(x,y)) if p!=q),min(len(x),len(y))); f=max(0,n-150)
        print('    ',i,k,'\n       es   ',x[f:n+150],'\n       speir',y[f:n+150])
    def q(s,q,**kw): s.search({'query':q},**kw)
    def done(s): print(f'{s.n} requests, {s.bad} differ, {s.refused} refused'); s.server.stop(); call(ES,'DELETE','/s')
