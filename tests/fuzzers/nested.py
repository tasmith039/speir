"""nested scores and inner_hits"""
import sys
SEED,N=int(sys.argv[1]),int(sys.argv[2])
import common; from common import *
Q=random.Random(SEED); c=Q.choice; ri=Q.randint
P={'k':{'type':'keyword','ignore_above':6},'n':{'type':'integer'},'f':{'type':'float'},'d':{'type':'date'},'b':{'type':'boolean'},'t':{'type':'text','fields':{'raw':{'type':'keyword'}}},'s':{'type':'keyword','normalizer':'lowercase'},'u':{'type':'unsigned_long'},'h':{'type':'keyword','index':False},'st':{'type':'keyword','store':True},'o':{'properties':{'x':{'type':'keyword'}}},'cp':{'type':'keyword'},'ck':{'type':'keyword','copy_to':'p.cp'}}
MAP={'properties':{'title':{'type':'text'},'g':{'type':'keyword'},'m':{'type':'integer'},'p':{'type':'nested','properties':P},'o':{'properties':{'q':{'type':'nested','dynamic':False,'properties':{'k':{'type':'keyword'},'n':{'type':'long'}}}}}}}
def some(f): return f() if Q.random()<.8 else [f() for _ in range(ri(0,3))]
def obj():
    o={}
    for k,f in {'k':lambda:c(['a','b','c','dd','toolongone']),'n':lambda:ri(0,9),'f':lambda:ri(0,8)/4,'d':lambda:f'2026-0{ri(1,4)}-1{ri(0,9)}','b':lambda:c([True,False]),'t':lambda:c(['Red fox','blue','red']),'s':lambda:c(['Ab','AB','c']),'u':lambda:c([1,2,2**63+5]),'h':lambda:c('xy'),'st':lambda:c('xyz'),'ck':lambda:c('mno')}.items():
        if Q.random()<.6: o[k]=some(f)
    if Q.random()<.3: o['o']={'x':c('pq')}
    if Q.random()<.1: o['k']=None
    return o
def objs(f):
    r=Q.random()
    return f() if r<.15 else [] if r<.2 else [f() if Q.random()<.95 else None for _ in range(ri(1,5))]
def q(): 
    o={}
    if Q.random()<.8: o['k']=c('ab')
    if Q.random()<.8: o['n']=ri(0,5)
    if Q.random()<.2: o['zz']=c([1,'w'])
    return o
def doc(i):
    d={'title':c(['red fox','blue lamp','red lamp']),'g':c('xyz'),'m':ri(0,9)}
    if Q.random()<.85: d['p']=objs(obj)
    r=Q.random()
    if r<.3: d['o']={'q':objs(q)}
    elif r<.6: d['o']=[{'q':objs(q)} for _ in range(ri(1,3))]
    elif r<.7: d['o.q']=objs(q)
    return d
def boost(o):
    if Q.random()<.25: o['boost']=c([.5,2,3])
    return o
NM=0
def name(o):
    global NM
    if Q.random()<.15: NM+=1; o['_name']='n%d'%NM
    return o
def leaf(p):
    if p=='o.q': return c([lambda:{'term':{'o.q.k':name(boost({'value':c('ab')}))}},lambda:{'range':{'o.q.n':name(boost({'gte':ri(0,5)}))}},lambda:{'match_all':name(boost({}))},lambda:{'exists':name({'field':'o.q.k'})}])()
    return c([lambda:{'term':{'p.k':name(boost({'value':c(['a','b','c','dd','zz'])}))}},lambda:{'term':{'p.k':name(boost({'value':c(['a','b','c'])}))}},lambda:{'term':{'p.b':name(boost({'value':c([True,False])}))}},lambda:{'match':{'p.s':name(boost({'query':'aB'}))}},lambda:{'term':{'p.n':name(boost({'value':ri(0,9)}))}},lambda:{'range':{'p.f':name(boost({'gte':ri(0,8)/4}))}},lambda:{'range':{'p.d':name(boost({'lt':'2026-03-01'}))}},lambda:{'terms':name(boost({'p.k':['a','c']}))},lambda:{'exists':name(boost({'field':c(['p.k','p.n','p.o','p.d'])}))},lambda:{'match_all':name(boost({}))},lambda:{'term':{'p.h':'x'}},lambda:{'term':{'p.o.x':'p'}},lambda:{'term':{'p.cp':'m'}},lambda:{'term':{'p.t.raw':'red'}},lambda:{'term':{'p.u':1}},lambda:{'match_none':{}},lambda:{'constant_score':name(boost({'filter':{'term':{'p.k':'a'}}}))}])()
def cond(p,depth=0):
    if depth>1 or Q.random()<.5: return leaf(p)
    b={}
    for k in ('must','filter','should','must_not'):
        if Q.random()<.45: b[k]=[cond(p,depth+1) for _ in range(ri(1,2 if k!='should' else 3))]
    if 'should' in b and Q.random()<.25: b['minimum_should_match']=ri(0,3)
    return {'bool':name(boost(b))}
IH=0
def ih(p):
    global IH
    IH+=1; o={'name':'i%d'%IH}
    if Q.random()<.5: o['size']=c([0,1,2,5,100])
    if Q.random()<.2: o['from']=c([0,1,3]); o['size']=min(o.get('size',3),90)
    if Q.random()<.4:
        f=[p+'.'+x for x in (['k','n'] if p=='o.q' else ['k','n','f','d','b','s','u','st','o.x','t.raw','h'])]
        o['sort']=[c([lambda x=c(f):x,lambda x=c(f):{x:c(['asc','desc'])},lambda x=c(f):{x:{'order':c(['asc','desc']),'missing':c(['_first','_last'])}},lambda x=p+'.n':{x:{'order':c(['asc','desc']),'mode':c(['min','max','sum','avg','median'])}},lambda:'_score',lambda:{'_score':'asc'},lambda:'g',lambda:'m'])() for _ in range(ri(1,2))]
        if len(o['sort'])==2 and json.dumps(o['sort'][0])==json.dumps(o['sort'][1]): o['sort'].pop()
        if Q.random()<.2: o['track_scores']=True
    if Q.random()<.5: o['_source']=c([False,True,[p+'.k'],[p+'.*'],p,{'excludes':[p+'.k']},{'includes':['*'],'excludes':['*.n']},['k'],[p+'.o.x'],[]])
    if Q.random()<.3: o['fields']=c([['*'],[p+'.*'],[p+'.k','m'],['_id','_index'],[{'field':p+'.d','format':'yyyy'}],[{'field':'*','include_unmapped':True}],['p.o.x']])
    if Q.random()<.3: o['docvalue_fields']=c([[p+'.n'],[p+'.k','m'],['g'],[{'field':p+'.d','format':'yyyy'}],[p+'.b',p+'.f',p+'.u'],['*.n']])
    if Q.random()<.1: o['stored_fields']=c([['_none_'],['_source'],[p+'.st'],['g']])
    if Q.random()<.1: o['version']=True
    return o
def nested():
    p=c(['p','p','p','o.q'])
    n={'path':p,'query':cond(p)}
    if Q.random()<.7: n['score_mode']=c(['avg','sum','max','min','none'])
    if Q.random()<.7: n['inner_hits']=ih(p)
    return {'nested':name(boost(n))}
def query(d=0):
    r=Q.random()
    if d>1 or r<.5: return nested()
    if r<.6: return {'match':{'title':c(['red','lamp fox'])}}
    if r<.65: return {'constant_score':{'filter':query(d+1)}}
    if r<.7: return {'dis_max':{'queries':[query(d+1),query(d+1)],'tie_breaker':c([0,.3])}}
    if r<.75: return {'function_score':{'query':query(d+1),'functions':[{'filter':query(d+1),'weight':2}]}}
    if r<.78: return {'boosting':{'positive':query(d+1),'negative':query(d+1),'negative_boost':.5}}
    b={}
    for k in ('must','filter','should','must_not'):
        if Q.random()<.45: b[k]=[query(d+1) for _ in range(ri(1,2))]
    return {'bool':b}
if __name__=='__main__':
    DOCS=[doc(i) for i in range(ri(30,150))]
    d=Diff(MAP,DOCS,{'analysis':{}})
    for _ in range(N):
        b={'query':query(),'_source':False,'size':c([3,10,200])}
        if Q.random()<.15: b['post_filter']=query(1)
        if Q.random()<.1: b['collapse']={'field':'g','inner_hits':{'name':'c','size':2,'_source':False}}
        if Q.random()<.1: b['sort']=['m']
        if Q.random()<.1: b['aggs']={'x':{'filter':nested()}}
        if Q.random()<.1 and 'sort' not in b: b['rescore']={'query':{'rescore_query':nested()}}
        if Q.random()<.05: b['stored_fields']='_none_'; b.pop('_source')
        d.search(b,cut=1500,strip=(),path='/s/_search?include_named_queries_score=true' if Q.random()<.1 else '/s/_search')
    d.done()
