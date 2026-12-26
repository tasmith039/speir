"""text in nested objects, and nested objects inside others"""
import sys
SEED,N=int(sys.argv[1]),int(sys.argv[2])
import common; from common import *
Q=random.Random(SEED); c=Q.choice; ri=Q.randint
V='red green blue bright brighter quick quickly fox foxes cat cats dog the of and lamp lampshade tv television set run running ran'.split()
T={'t':{'type':'text','fields':{'k':{'type':'keyword'}}},'e':{'type':'text','analyzer':'english'},'s':{'type':'text','analyzer':'same'},'m':{'type':'match_only_text'},'k':{'type':'keyword'},'n':{'type':'integer'},'b':{'type':'boolean'}}
MAP={'properties':{'title':{'type':'text'},'g':{'type':'keyword'},'id':{'type':'integer'},'a':{'type':'nested','properties':{**T,'p':{'type':'nested','properties':{'t':{'type':'text'},'k':{'type':'keyword'},'n':{'type':'integer'},'z':{'type':'nested','properties':{'k':{'type':'keyword'},'n':{'type':'integer'}}}}},'o':{'properties':{'q':{'type':'nested','properties':{'t':{'type':'text'},'n':{'type':'integer'}}}}}}}}}
SET={'analysis':{'analyzer':{'same':{'tokenizer':'standard','filter':['lowercase','same']}},'filter':{'same':{'type':'synonym','synonyms':['tv, television','red, crimson']}}}}
LEVELS={'a':['t','e','s','m','k','n','b','t.k'],'a.p':['t','k','n'],'a.p.z':['k','n'],'a.o.q':['t','n']}
INSIDE={None:['a','a.p','a.p.z','a.o.q'],'a':['a.p','a.p.z','a.o.q'],'a.p':['a.p.z'],'a.p.z':[],'a.o.q':[]}
text=lambda n:' '.join(c(V) for _ in range(ri(0,n)))
def some(f,most=4): return f() if Q.random()<.15 else [f() for _ in range(ri(0,most))]
def make(**fs): return {k:f() for k,f in fs.items() if Q.random()<.8}
z=lambda:make(k=lambda:c(V[:4]),n=lambda:ri(0,9))
p=lambda:make(t=lambda:text(8),k=lambda:c(V[:6]),n=lambda:ri(0,9),z=lambda:some(z,3))
a=lambda:make(t=lambda:text(12),e=lambda:text(10),s=lambda:[text(5),text(5)] if Q.random()<.3 else text(8),m=lambda:text(8),k=lambda:Q.sample(V[:8],2) if Q.random()<.3 else c(V[:8]),n=lambda:ri(0,9),b=lambda:Q.random()<.5,p=lambda:some(p),o=lambda:{'q':some(lambda:make(t=lambda:text(5),n=lambda:ri(0,9)),2)})
def doc(i): return {'id':i,'title':text(5),'g':c('xyz'),**make(a=lambda:some(a,5))}
def leaf(at):
    f=c(LEVELS[at]); full=f'{at}.{f}'; b={'boost':c([.5,2])} if Q.random()<.15 else {}
    if f=='n': return c([{'term':{full:ri(0,9)}},{'range':{full:{'gte':ri(0,5),'lt':ri(4,11),**b}}},{'exists':{'field':full}}])
    if f=='b': return {'term':{full:Q.random()<.5}}
    if f in ('k','t.k'): return c([{'term':{full:{'value':c(V[:8]),**b}}},{'prefix':{full:c(['r','b','qu'])}},{'match':{full:{'query':'Red fox','analyzer':'standard'}}},{'exists':{'field':full}},{'wildcard':{full:c(['*e*','r?d'])}}])
    w,two=c(V),f'{c(V)} {c(V)}'
    return c([{'match':{full:{'query':text(3) or w,'operator':c(['or','and']),**b}}},{'match':{full:w}},{'match_phrase':{full:{'query':two,'slop':c([0,0,1,2]) if len(set(two.split()))>1 else 0}}},{'match_phrase_prefix':{full:f'{w} {c(["b","l","ru"])}'}},{'match_bool_prefix':{full:two}},{'prefix':{full:w[:2]}},{'fuzzy':{full:w}},
        {'match':{full:{'query':two,'fuzziness':'AUTO'}}},{'term':{full:w}},{'wildcard':{full:w[:2]+'*'}},{'multi_match':{'query':two,'fields':[f'{at}.t',f'{at}.n' if False else f'{at}.{c([x for x in LEVELS[at] if x in "tesm"])}^2'],'type':c(['best_fields','most_fields'])}},{'query_string':{'query':f'{w} AND NOT {c(V)}','default_field':full}},{'simple_query_string':{'query':f'{w} | "{two}"','fields':[full]}},{'exists':{'field':full}}])
def cond(at,d=0):
    if d>1 or Q.random()<.5: return leaf(at)
    if INSIDE[at] and Q.random()<.35: return nest(c(INSIDE[at]),d+1)
    b={k:[cond(at,d+1) for _ in range(ri(1,2))] for k in ('must','filter','should','must_not') if Q.random()<.4}
    return {'bool':b} if b else {'match_all':{}}
NM=0
def nest(at,d=0):
    global NM
    o={'path':at,'query':cond(at,d)}
    if Q.random()<.7: o['score_mode']=c(['avg','sum','max','min','none'])
    if Q.random()<.45:
        NM+=1; ih=o['inner_hits']={'name':f'i{NM}','size':c([1,3,20])}; own=[f for f in LEVELS[at] if f not in ('b',)]
        if Q.random()<.3: ih['sort']=[{f'{at}.n':c(['asc','desc'])}]
        if Q.random()<.3: ih['docvalue_fields']=[f'{at}.n',f'{at}.k'] if 'k' in own else [f'{at}.n']
        if Q.random()<.5 and 't' in own: ih['highlight']={'fields':{f'{at}.{f}':{} for f in own if f in 'tes'}}
        if Q.random()<.2: ih['_source']=c([False,[f'{at}.n']])
    return {'nested':o}
def agg(at,d=0):
    below=[x for x in INSIDE[at]]; o={}
    if at:
        o['n']={c(['sum','max','value_count','avg']):{'field':f'{at}.n'}}
        if 'k' in LEVELS[at]: o['k']={'terms':{'field':f'{at}.k','size':20},**({'aggs':{'up':{'reverse_nested':{},'aggs':{'g':{'terms':{'field':'g'}}}}}} if Q.random()<.4 else {})}
        if Q.random()<.3: o['f']={'filter':cond(at,1)}
        if at=='a.p.z' and Q.random()<.5: o['r']={'reverse_nested':{'path':c(['a','a.p'])},'aggs':{'n':{'sum':{'field':'a.n'}}}}
    if below and (not at or Q.random()<.6): x=c(below); o['in']={'nested':{'path':x},'aggs':agg(x,d+1)}
    return o
def query():
    if Q.random()<.6: return nest(c(INSIDE[None]))
    return {'bool':{k:[nest(c(INSIDE[None])) if Q.random()<.7 else {'match':{'title':c(V)}} for _ in range(ri(1,2))] for k in ('must','should','must_not') if Q.random()<.6} or {'filter':[nest('a')]}}
if __name__=='__main__':
    d=Diff(MAP,[doc(i) for i in range(ri(30,120))],SET)
    for _ in range(N):
        b={'query':query(),'_source':False,'size':c([5,200])}
        if Q.random()<.3: b['aggs']=agg(None)
        if Q.random()<.15: at=c(INSIDE[None]); b['sort']=[{f'{at}.n':{'order':c(['asc','desc']),'mode':c(['min','max','sum','avg']),'nested':{'path':'a',**({'filter':cond('a',1)} if Q.random()<.4 else {}),**({'nested':{'path':at}} if at!='a' else {})}}},'id']
        if Q.random()<.15: b['fields']=c([['a.*'],['*'],['a.p.n','g'],['a.p.*']])
        d.search(b,cut=900,strip=())
    d.done()
