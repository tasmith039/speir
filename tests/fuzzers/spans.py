"""span queries"""
import sys
SEED,N=int(sys.argv[1]),int(sys.argv[2])
import common; from common import *
Q=random.Random(SEED); c=Q.choice
V='red fox lamp desk oak foxes rod of'.split()
def words_(a,b): return ' '.join(c(V) for _ in range(Q.randint(a,b)))
MAPS={'properties':{'t':{'type':'text','fields':{'en':{'type':'text','analyzer':'english'}}},'k':{'type':'keyword'},'n':{'type':'integer'},'al':{'type':'alias','path':'t'}}}
def multi(f):
    return {'span_multi':{'match':c([lambda:{'prefix':{f:c(['fo','r','of','z'])}},lambda:{'wildcard':{f:{'value':c(['f*','r?d','*o*','Fo*']),**({'case_insensitive':True} if Q.random()<.4 else {})}}},lambda:{'regexp':{f:c(['fo.*','[ro].*'])}},lambda:{'fuzzy':{f:{'value':c(['rad','fax','okk']),**({'fuzziness':2,'max_expansions':c([1,2,50])} if Q.random()<.5 else {})}}},lambda:{'range':{f:{'gte':'fa','lt':c(['fp','oz','red'])}}}])()}}
def span(depth,f):
    if depth==0 or Q.random()<.3:
        return {'span_term':{f:c(V)}} if Q.random()<.8 else multi(f)
    s=lambda:span(depth-1,f); k=Q.random()
    if k<.4:
        cl=[s() for _ in range(c([1,2,2,2,3,3,4]))]; o=Q.random()<.55
        if o and len(cl)>1 and Q.random()<.15: cl.insert(Q.randint(0,len(cl)),{'span_gap':{f:c([0,1,2])}})
        return {'span_near':{'clauses':cl,'slop':c([0,0,1,2,3,5,10]),**({} if o and Q.random()<.3 else {'in_order':o})}}
    if k<.55: return {'span_or':{'clauses':[s() for _ in range(Q.randint(1,3))]}}
    if k<.7: return {'span_not':{'include':s(),'exclude':s(),**c([{},{},{'dist':1},{'pre':c([0,1,2])},{'post':c([1,2])},{'pre':1,'post':3}])}}
    if k<.8: return {'span_first':{'match':s(),'end':c([0,1,2,3,5,10])}}
    if k<.95: return {c(['span_containing','span_within']):{'big':s(),'little':s()}}
    return {'span_field_masking':{'query':span(depth-1,'t.en' if f=='t' else 't'),'field':f}}
if __name__=='__main__':
    d=Diff(MAPS,[{'t':[words_(1,9) for _ in range(c([1,1,1,2]))] if Q.random()<.95 else None,'k':c(V),'n':Q.randint(0,5)} for _ in range(300)])
    for _ in range(N):
        q=span(c([1,2,2,3,3]),c(['t','t','t.en','al']))
        body=next(iter(q.values()))
        if Q.random()<.1 and 'span_term' not in q: body['boost']=2
        if Q.random()<.1 and 'span_term' not in q: body['_name']='it'
        k=Q.random()
        d.search({'query':q if k<.8 else {'bool':{'must':[{'match':{'t':'fox'}}],'filter':[q]}} if k<.9 else {'bool':{'should':[q,{'term':{'k':'red'}}],'must_not':[span(1,'t')]}}})
    d.done()
