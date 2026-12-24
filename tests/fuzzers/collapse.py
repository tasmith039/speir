"""collapse, inner_hits, rescore"""
import sys
SEED,N=int(sys.argv[1]),int(sys.argv[2])
import common; from common import *
Q=random.Random(SEED); w=lambda n=1:' '.join(Q.choice(W) for _ in range(n)); c=Q.choice
def leaf(): return c([lambda:{'match':{'title':w(2)}},lambda:{'match':{'body':w(3)}},lambda:{'match_all':{}},lambda:{'term':{'tags':c('abc')}},lambda:{'range':{'n':{'gte':Q.randint(0,20)}}},lambda:{'multi_match':{'query':w(2),'fields':['title^2','body']}},lambda:{'match_phrase':{'body':w(2)}},lambda:{'bool':{'must':[{'match':{'body':w(3)}}],'filter':[{'range':{'price':{'gte':1.5}}}]}},lambda:{'function_score':{'query':{'match':{'body':w(2)}},'field_value_factor':{'field':'n','missing':1,'modifier':'log1p'}}}])()
def sort(): return c([['n'],[{'n':'desc'}],['price',{'n':'desc'}],[{'_score':'desc'},'n'],['brand'],[{'day':{'order':'desc','missing':'_first'}},'_score'],[{'brand':{'order':'desc','missing':'_first'}},'n'],['low','title.raw']])
def coll(inner=True):
    o={'field':c(['brand','low','n','price','nd','title.raw','al'])}
    if inner and Q.random()<.5:
        def one(k):
            i={'name':'h%d'%k,'_source':c([False,['n','title'],True])}
            if Q.random()<.5: i['size']=Q.randint(0,4)
            if Q.random()<.3: i['from']=Q.randint(0,3)
            if Q.random()<.4: i['sort']=sort()
            if Q.random()<.3: i['highlight']={'fields':{'title':{},'body':{}}}
            if Q.random()<.3: i['fields']=['n','day']
            if Q.random()<.2: i['collapse']={'field':c(['brand','n','price'])}
            if Q.random()<.2: i['version']=True
            if Q.random()<.2: i['track_scores']=True
            return i
        o['inner_hits']=one(0) if Q.random()<.7 else [one(0),one(1)]
    return o
def resc():
    o={'query':{'rescore_query':leaf()}}
    if Q.random()<.8: o['window_size']=c([1,3,5,20,50,500])
    if Q.random()<.5: o['query']['query_weight']=c([0,.5,2,1.2])
    if Q.random()<.5: o['query']['rescore_query_weight']=c([0,.5,3,1.1])
    if Q.random()<.6: o['query']['score_mode']=c(['total','multiply','avg','max','min','Total'])
    return o
if __name__=='__main__':
    d=Diff()
    for _ in range(N):
        b={'query':leaf(),'size':c([0,1,3,10,30]),'_source':False}
        k=Q.random()
        if k<.65: b['collapse']=coll()
        if k>.5: b['rescore']=resc() if Q.random()<.7 else [resc(),resc()]
        elif Q.random()<.6: b['sort']=sort()
        if Q.random()<.3: b['from']=Q.randint(1,8)
        if Q.random()<.2: b['post_filter']={'term':{'ok':True}}
        if Q.random()<.2: b['aggs']={'x':{'terms':{'field':'brand'}}}
        if Q.random()<.1: b['track_scores']=True
        if Q.random()<.1: b['min_score']=c([.5,1,2])
        if Q.random()<.15: b['fields']=['brand','n']
        if Q.random()<.1: b['track_total_hits']=c([False,5])
        d.search(b,cut=700,strip=())
    d.done()
