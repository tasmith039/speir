"""Every way to write a `buckets_path`, in every aggregation that takes one. Always the same requests."""
from common import *
sums={'v':{'sum':{'field':'v'}}}
I={'terms':{'field':'g'},'aggs':sums}
INSIDE={'i':I,'v':sums['v'],'st':{'stats':{'field':'v'}},'f':{'filter':{'term':{'g':'a'}},'aggs':sums},'fs':{'filters':{'filters':{'x':{'term':{'g':'a'}},'y':{'term':{'g':'b'}}}},'aggs':sums},
    'r':{'range':{'field':'v','ranges':[{'key':'lo','to':3},{'key':'hi','from':3}]},'aggs':sums},'n':{'terms':{'field':'g'},'aggs':{'i':I}},'fn':{'filter':{'match_all':{}},'aggs':{'i':I}},
    'bc':{'value_count':{'field':'g'}},'mx':{'max':{'field':'v'}},'p':{'percentiles':{'field':'v','percents':[50,90]}}}
PATHS="""i i>_count i._count i.v i>v i>v.value i>v>value i['a'] i[a] i['a']._count i['a']>_count i['a'].v i['a'].v.value i['a']>v i['a']>v.value i['zz'] i['zz']._count i['zz']>v i['zz'].v i[a]>v i[a].v
i._bucket_count i>_bucket_count i['a']._bucket_count v v.value v.nope v>value st st.max st>max st['max'] f f._count f>_count f.v f>v f>v.value f['v'] f._bucket_count fs['x'] fs['x']._count fs['x']>v fs['x'].v
fs['q']>v fs>v fs.v r['lo']>v r['lo'].v _count _key _count.x i['a i[] i[''] i. i> .i >i i['a']x i['a']. i['b.c']>v i['b.c'].v i['a'].v>x p p.50 p[50] p['50'] p.50.0 p[50.0] nope i>nope i.nope i['a']>nope i['a'].nope
i>i i['a']>v['value'] i['a']>v[value] n>i>v n['a']>i>v n[a]>i>v n['a']>i.v n['a']>i['a']>v n['a']>i['a'] n['zz']>i>v n['a'].i n>i.v n>i._count n>i._bucket_count n['a']>i._bucket_count n>i['a'] n>i['a'].v
fn>i>v fn>i.v fn>v fn.i fn>i['a'].v fn>i._count i>_key n['a']>i>_count n['a']>i>_key bc bc.v mx mx.value vc""".split()+['']
def days(**more): return {'date_histogram':{'field':'day','fixed_interval':'1d','min_doc_count':0},'aggs':{**INSIDE,**more}}
def sort(gap): return lambda p:{'t':days(z={'bucket_sort':{'sort':[{p:'desc'}],'gap_policy':gap}})}
def within(kind): return lambda p:{'t':days(z={kind:{'buckets_path':p}})}
KINDS={'sort, skip':sort('skip'),'sort, zeros':sort('insert_zeros'),'sort, keep':sort('keep_values'),'cumulative_sum':within('cumulative_sum'),'derivative':within('derivative'),
    'avg_bucket':lambda p:{**INSIDE,'z':{'avg_bucket':{'buckets_path':p}}},'sum_bucket, zeros':lambda p:{**INSIDE,'z':{'sum_bucket':{'buckets_path':p,'gap_policy':'insert_zeros'}}},
    'avg_bucket of days':lambda p:{'t':days(),'z':{'avg_bucket':{'buckets_path':'t>'+p}}},'of days, zeros':lambda p:{'t':days(),'z':{'avg_bucket':{'buckets_path':'t>'+p,'gap_policy':'insert_zeros'}}},
    'order':lambda p:{'t':{'terms':{'field':'g','order':{p:'desc'}},'aggs':INSIDE}}}
if __name__=='__main__':
    d=Diff({'properties':{'day':{'type':'date'},'v':{'type':'integer'},'g':{'type':'keyword'}}},[{'day':x,'v':v,'g':g} for x,v,g in [('2020-03-01',1,'a'),('2020-03-01',5,'b.c'),('2020-03-02',2,'b'),('2020-03-08',3,'a'),('2020-03-09',4,'c')]])
    for name,make in KINDS.items():
        for p in PATHS:
            (es,a),(s,b)=(call(h,'POST','/s/_search',{'size':0,'aggs':make(p)}) for h in (ES,d.sp)); d.n+=1
            if es!=s or es==200 and a['aggregations']!=b['aggregations']:
                d.bad+=1; print(name,repr(p),es,s,json.dumps(a.get('error',a))[:300],json.dumps(b.get('error',b))[:300])
    print(f'{d.n} requests: {d.bad} differ')
    d.server.stop()
