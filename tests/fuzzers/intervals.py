#!/usr/bin/env python3
"""Interval rules inside each other, with filters and scripts. Texts of few words, so that the same ones come up often."""
from common import *
S,N=int(sys.argv[1]),int(sys.argv[2]); R.seed(S)
W='a b c d e'.split()
text=lambda a,b:' '.join(R.choice(W) for _ in range(R.randint(a,b)))
D=Diff({'properties':{'t':{'type':'text','analyzer':'whitespace'},'u':{'type':'text','analyzer':'whitespace'},'n':{'type':'integer'}}},[{'t':text(1,12),'u':text(1,12),'n':i} for i in range(300)],{'number_of_shards':1})
SCRIPTS=['interval.gaps == 0','interval.gaps < 2','interval.gaps > 1','interval.start > 1','interval.end < 6','interval.start % 2 == 0','interval.end - interval.start < 4','interval.end - interval.start - interval.gaps > 1','interval.getGaps() != 1']
def rule(deep=0):
    r=R.random()
    if deep>1 or r<.5:
        b={'query':text(1,3)}
        if R.random()<.4: b['ordered']=True
        if R.random()<.35: b['max_gaps']=R.choice([0,0,1,2,5,-1])
        if R.random()<.07: b['use_field']='u'
        k='match'
    elif r<.75: k,b='any_of',{'intervals':[rule(deep+1) for _ in range(R.randint(1,3))]}
    else:
        k,b='all_of',{'intervals':[rule(deep+1) for _ in range(R.randint(1,3))]}
        if R.random()<.5: b['ordered']=True
        if R.random()<.3: b['max_gaps']=R.choice([0,1,2,5])
    if R.random()<(.55 if deep==0 else .2):
        if R.random()<.35: b['filter']={'script':{'source':R.choice(SCRIPTS)}}
        else: b['filter']={R.choice(['containing','not_containing','contained_by','not_contained_by','overlapping','not_overlapping','before','after']):rule(deep+1)}
    return {k:b}
for _ in range(N):
    q={'intervals':{'t':{**rule(),**({'boost':2} if R.random()<.1 else {})}}}
    if R.random()<.2: q={'bool':{'filter':q}}
    elif R.random()<.2: q={'bool':{'must':[q,{'range':{'n':{'lt':200}}}]}}
    D.search({'query':q,'sort':[{'_score':'desc'},{'n':'asc'}]})
D.done()
