"""match_only_text, token_count, fielddata, fields that a script fills in, and an analyzer for a keyword"""
import sys
SEED,N=int(sys.argv[1]),int(sys.argv[2])
import common; from common import *
Q=random.Random(SEED); c=Q.choice; ri=Q.randint
V=['Red','fox','lamp','desk','the','of','running','foxes','Blue','quick','box','a']
MAP={'_source':{'excludes':['hid*']},'properties':{'m':{'type':'match_only_text','fields':{'k':{'type':'keyword'},'c':{'type':'token_count','analyzer':'standard'}}},'t':{'type':'text','fielddata':True,'fields':{'c':{'type':'token_count','analyzer':'english'}}},
 'f':{'type':'text','analyzer':'english','fielddata':True},
 'id':{'type':'integer'},'c':{'type':'token_count','analyzer':'standard','enable_position_increments':False},'n':{'type':'long','store':True},'k':{'type':'keyword'},'low':{'type':'keyword','normalizer':'lowercase'},'d':{'type':'date'},'hide':{'type':'keyword'},'bin':{'type':'binary','doc_values':True},
 'twice':{'type':'long','script':"for (def n : doc['n']) { emit(n * 2) }"},'half':{'type':'double','script':"for (def n : doc['twice']) { emit(n / 4.0) }"},'words':{'type':'keyword','script':"if (params._source.t != null) { for (String w : params._source.t.splitOnToken(' ')) { emit(w) } }"},
 'lw':{'type':'keyword','normalizer':'lowercase','script':"for (def k : doc['k']) { emit(k) }"},'big':{'type':'boolean','script':"for (def n : doc['n']) { emit(n > 10) }"},'later':{'type':'date','format':'yyyy-MM-dd','script':"for (def d : doc['d']) { emit(d.toInstant().toEpochMilli() + 86400000L) }"},
 'net':{'type':'ip','script':"for (def n : doc['n']) { emit('10.0.0.' + n) }"},'spot':{'type':'geo_point','script':"if (doc['n'].size() > 0) { emit(doc['n'].value, -doc['n'].value) }"},'first':{'type':'keyword','on_script_error':'continue','script':"emit(doc['k'].value.substring(0, 3))"},'st':{'type':'long','script':"long s = 0; for (def n : params._fields.n.values) { s += n } emit(s)"}}}
TEXT=['m','t','f']; KEY=['k','low','words','lw','first','m.k']; NUM=['m.c','t.c','c','n','twice','half','st']
text=lambda a,b:' '.join(c(V) for _ in range(ri(a,b)))
def doc(i):
    d={'id':i}
    for k,f in {'m':lambda:text(0,9),'t':lambda:text(1,9),'f':lambda:text(1,9),'c':lambda:text(0,6),'n':lambda:[ri(0,30) for _ in range(ri(1,3))],'k':lambda:c(V),'low':lambda:c(V),'d':lambda:f'2024-0{ri(1,9)}-1{ri(0,9)}','hide':lambda:c(V),'bin':lambda:c(['aGk=','eW8=','AAEC'])}.items():
        if Q.random()<.8: d[k]=f()
    return d
def leaf():
    r=Q.random(); w=c(V)
    if r<.4:
        f=c(TEXT); two=f'{w} {c([v for v in V if v!=w])}'
        return c([{'match':{f:{'query':text(1,3),'operator':c(['or','and'])}}},{'match_phrase':{f:{'query':two,'slop':c([0,0,1,3])}}},{'match_phrase_prefix':{f:two[:-1]}},{'match_bool_prefix':{f:two[:-1]}},{'prefix':{f:w.lower()[:2]}},{'wildcard':{f:'*o*'}},{'fuzzy':{f:w.lower()}},{'term':{f:w.lower()}},{'exists':{'field':f}},{'multi_match':{'query':two,'fields':TEXT,'type':c(['best_fields','most_fields','phrase'])}},{'query_string':{'query':f'{w} AND "{two}"','fields':['m','t^2']}},{'intervals':{f:{'match':{'query':two,'ordered':True}}}},{'span_near':{'clauses':[{'span_term':{f:x.lower()}} for x in two.split()],'slop':2,'in_order':False}},{'regexp':{f:'[fq].*'}}])
    if r<.75:
        f=c(KEY); an=c(['standard','whitespace','english','keyword','simple'])
        return c([{'term':{f:w}},{'prefix':{f:w[:2]}},{'match':{f:{'query':text(1,3),'analyzer':an,'operator':c(['or','and'])}}},{'match':{f:{'query':w,'analyzer':an,'fuzziness':1}}},{'match_phrase':{f:{'query':text(1,2),'analyzer':an}}},{'multi_match':{'query':text(1,2),'fields':[f,c(TEXT)],'analyzer':an,'type':c(['best_fields','most_fields'])}},{'query_string':{'query':text(1,2),'default_field':f,'analyzer':an}},{'query_string':{'query':w[:2]+'*','default_field':f,'analyzer':an}},{'simple_query_string':{'query':text(1,2),'fields':[f],'analyzer':an}},{'exists':{'field':f}},{'range':{f:{'gte':w}}}])
    f=c(NUM); n=ri(0,20)
    return c([{'term':{f:n}},{'range':{f:{'gte':n,'lt':n+9}}},{'exists':{'field':f}},{'match':{f:{'query':f'{n}','analyzer':'standard'}}},{'term':{'big':True}},{'range':{'later':{'gte':'2024-05-15'}}},{'term':{'net':f'10.0.0.{n}/30'}},{'geo_distance':{'distance':f'{ri(100,3000)}km','spot':{'lat':n,'lon':-n}}},{'exists':{'field':c(['bin','hide','spot','net','_ignored'])}},{'term':{'_ignored':'first'}},{'range':{f:{'gt':n}}}])
def query(d=0):
    if d>1 or Q.random()<.5: return leaf()
    return {'bool':{k:[query(d+1) for _ in range(ri(1,2))] for k in ('must','should','must_not','filter') if Q.random()<.4}}
def agg():
    f=c([*KEY,*NUM,'t','f','big','later','net','n'])
    r=Q.random()
    if r<.5 or f in ('t','f'): return {'terms':{'field':f,'size':40,**({'include':'[a-m].*'} if f in ('t','f') and Q.random()<.3 else {}),**({'missing':'zz'} if f in KEY and Q.random()<.2 else {})},**({'aggs':{'s':{'sum':{'field':c(NUM)}}}} if Q.random()<.4 else {})}
    if f in NUM: return c([{'stats':{'field':f}},{'histogram':{'field':f,'interval':5}},{'percentiles':{'field':f,'percents':[50]}},{'cardinality':{'field':f}}])
    return c([{'cardinality':{'field':f}},{'value_count':{'field':c([f,'bin'])}},{'missing':{'field':f}}])
if __name__=='__main__':
    d=Diff(MAP,[doc(i) for i in range(ri(40,150))])
    for _ in range(N):
        b={'query':query(),'size':c([5,200]),'_source':c([True,False])}
        if Q.random()<.3: b['aggs']={'x':agg()}
        if Q.random()<.25: b['sort']=[{c([*KEY,*NUM,'t','f','later','net','big']):c(['asc','desc',{'order':'asc','missing':'_first'}])},'id']
        if Q.random()<.2: b['fields']=c([['*'],['twice','words','first','spot','later','big'],['m','m.*','t.c','c'],[{'field':'later','format':'yyyy'}]])
        if Q.random()<.2: b['docvalue_fields']=c([['twice','words','lw','big','net'],['t','f'],['bin','m.c','c'],['spot','later']])
        if Q.random()<.1: b['stored_fields']=['n']; b.pop('_source')
        if Q.random()<.15: b['highlight']={'fields':{c(['m','t','f','words','lw']):{}}}
        if Q.random()<.1: b['script_fields']={'x':{'script':c(["doc['t'].size()","doc['words'].size() + doc['twice'].size()","params._fields.n.values.size()","doc['later'].size() > 0 ? doc['later'].value.toString() : 'none'"])}}
        d.search(b,cut=900,strip=())
    d.done()
