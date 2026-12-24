"""more_like_this"""
import sys
SEED,N=int(sys.argv[1]),int(sys.argv[2])
import common; from common import *
Q=random.Random(SEED); c=Q.choice
V=W+[a+b for a in W[:14] for b in ('s','er','ly','ing')]
def words_(a,b): return ' '.join(c(V) for _ in range(Q.randint(a,b)))
MAPS={'properties':{'t':{'type':'text','fields':{'raw':{'type':'keyword'},'en':{'type':'text','analyzer':'english'}}},'b':{'type':'text'},'k':{'type':'keyword','ignore_above':8,'null_value':'none'},'low':{'type':'keyword','normalizer':'lowercase'},'c':{'type':'text'},'x':{'type':'keyword','copy_to':'c'},'n':{'type':'integer','ignore_malformed':True},'o':{'properties':{'a':{'type':'keyword'}}},'al':{'type':'alias','path':'b'},**({'parts':{'type':'nested','properties':{'v':{'type':'integer'}}}} if SEED%2 else {})}}
def rec():
    d={'t':words_(2,12),'b':[words_(5,60) for _ in range(Q.randint(1,2))],'k':[c(V+['a much longer one',None]) for _ in range(Q.randint(0,4))],'low':c(V).upper(),'x':words_(1,2),'n':c([1,2,'bad']),'o':[{'a':c('pqr')} for _ in range(Q.randint(0,3))],'parts':[{'v':1}]*Q.randint(0,3)}
    for k in list(d):
        if Q.random()<.15: del d[k]
    if not SEED%2: d.pop('parts',0)
    return d
if __name__=='__main__':
    d=Diff(MAPS,[rec() for _ in range(300)])
    def item():
        k=Q.random()
        if k<.35: return words_(1,40)
        o={'_id':str(Q.randint(0,310))} if k<.8 else {'doc':rec()}
        if Q.random()<.2: o['fields']=Q.sample(['t','b','k','t.*','zz','low','x','c','n'],Q.randint(1,3))
        if Q.random()<.1: o['_index']='s'
        return o
    for _ in range(N):
        q={'like':item() if Q.random()<.6 else [item() for _ in range(Q.randint(1,3))]}
        if Q.random()<.75: q['fields']=Q.sample(['t','b','k','t.raw','t.en','low','c','x','o.a','al','o.*','t*'],Q.randint(1,3))
        def may(p,k,v):
            if Q.random()<p: q[k]=v()
        may(.6,'min_term_freq',lambda:c([1,1,2,3])); may(.6,'min_doc_freq',lambda:c([1,2,10,40])); may(.3,'max_doc_freq',lambda:c([5,30,100])); may(.4,'max_query_terms',lambda:c([1,2,3,5,10,40])); may(.15,'min_word_length',lambda:c([3,4,5])); may(.15,'max_word_length',lambda:c([3,4,6])); may(.15,'stop_words',lambda:Q.sample(V,8)); may(.25,'unlike',lambda:item()); may(.3,'boost_terms',lambda:c([1,.5,3])); may(.3,'include',lambda:c([True,False])); may(.4,'minimum_should_match',lambda:c(['0%','50%','100%',1,2,5,'-20%',-1,'2<50%','1<-1 5<30%'])); may(.1,'analyzer',lambda:c(['whitespace','english'])); may(.1,'boost',lambda:2)
        d.search({'query':{'more_like_this':q}} if Q.random()<.8 else {'query':{'bool':{'must':{'more_like_this':q},'filter':{'range':{'n':{'gte':1}}}}}})
    d.done()
