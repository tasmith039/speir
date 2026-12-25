#!/usr/bin/env python3
"""Points, shapes, ranges and IP addresses: searching, scoring, sorting (also by what's in nested objects), counting and
showing them.

    tests/fuzzers/places.py 1 500           seed, and how many requests
"""
from common import *
SEED,N=int(sys.argv[1]),int(sys.argv[2])
Q=random.Random(SEED); c=Q.choice; maybe=lambda p:Q.random()<p
K={'type':'keyword'}
P={'id':{'type':'long'},'name':{'type':'text'},'k':K,'n':{'type':'integer'},'at':{'type':'geo_point'},'ats':{'type':'geo_point'},'area':{'type':'geo_shape'},'left':{'type':'geo_shape','orientation':'left'},
   'ip':{'type':'ip'},'ips':{'type':'ip'},'ir':{'type':'integer_range'},'fr':{'type':'double_range'},'dr':{'type':'date_range'},'pr':{'type':'ip_range'},'raw':{'type':'geo_point','doc_values':False},
   'stops':{'type':'nested','properties':{'at':{'type':'geo_point'},'n':{'type':'integer'},'k':K,'ip':{'type':'ip'},'r':{'type':'integer_range'},'area':{'type':'geo_shape'}}}}
PLACES=[(52.37,4.9),(51.92,4.48),(48.85,2.35),(40.71,-74.0),(-33.87,151.21),(0,0),(-17.7,179.5),(65,-179.2),(89,10),(-89.5,-60)]
def near(spread=None):
    """A point: mostly around a few places, and sometimes at whole degrees or the very edges."""
    if maybe(.04): return c([(90,0),(-90,0),(0,180),(0,-180),(45,180),(45,-180),(52.5,5.0)])
    if maybe(.1): return Q.randint(-90,90),Q.randint(-180,180)
    la,lo=c(PLACES[:3] if maybe(.6) else PLACES); s=spread or c([.01,.5,5])
    la=max(-90,min(90,la+Q.uniform(-s,s))); lo=lo+Q.uniform(-s,s); lo=lo-360 if lo>180 else lo+360 if lo<-180 else lo
    return round(la,c([1,4,12])),round(lo,c([1,4,12]))
HASH='0123456789bcdefghjkmnpqrstuvwxyz'
def written(p):
    la,lo=p; return c([lambda:{'lat':la,'lon':lo}]*3+[lambda:[lo,la],lambda:f'{la},{lo}',lambda:f'POINT ({lo} {la})',lambda:{'type':'Point','coordinates':[lo,la]},lambda:''.join(c(HASH) for _ in range(Q.randint(1,9)))])()
def ring(la,lo,r,n,turn=None):
    """A ring around a point that never crosses itself."""
    a=sorted(Q.uniform(0,2*math.pi) for _ in range(n)); a=[2*math.pi*i/n+(x%.5)/n for i,x in enumerate(a)]
    p=[[round(lo+math.cos(x)*r*Q.uniform(.6,1),5),round(la+math.sin(x)*r*Q.uniform(.6,1),5)] for x in a]
    if turn if turn is not None else maybe(.3): p.reverse()
    return p+[p[0]]
def polygon(la,lo,s):
    r=[ring(la,lo,s,Q.randint(3,9))]
    if maybe(.25): r.append(ring(la,lo,s*.25,Q.randint(3,5)))
    return r
def wkt(g):
    t=g['type']; p=lambda x:f'{x[0]} {x[1]}'; l=lambda x:'('+', '.join(map(p,x))+')'; y=lambda x:'('+', '.join(map(l,x))+')'
    f={'Point':lambda x:f'({p(x)})','LineString':l,'Polygon':y,'MultiPoint':l,'MultiLineString':y,'MultiPolygon':lambda x:'('+', '.join(map(y,x))+')'}.get(t)
    return t.upper()+' '+f(g['coordinates'])
def shape(big=False,asked=False):
    la,lo=c(PLACES[:6]); la+=Q.uniform(-2,2); lo+=Q.uniform(-2,2); s=c([.05,.5,2,8] if big else [.05,.5,2])
    pt=lambda:[round(lo+Q.uniform(-s,s),4),round(la+Q.uniform(-s,s),4)]
    g=c([lambda:{'type':'Point','coordinates':pt()},lambda:{'type':'LineString','coordinates':[pt() for _ in range(Q.randint(2,6))]}]+[lambda:{'type':'Polygon','coordinates':polygon(la,lo,s)}]*4+[lambda:{'type':'MultiPoint','coordinates':[pt() for _ in range(Q.randint(1,4))]},
        lambda:{'type':'MultiLineString','coordinates':[[pt(),pt()] for _ in range(Q.randint(1,3))]},lambda:{'type':'MultiPolygon','coordinates':[polygon(la,lo,s),polygon(la+3*s if la<50 else la-3*s,lo,s)]},
        lambda:{'type':'envelope','coordinates':[[round(lo-s,3),round(la+s,3)],[round(lo+s,3),round(la-s,3)]]}])()
    if g['type']!='envelope' and maybe(.3): return wkt(g)
    if g['type'] in('Polygon','MultiPolygon') and maybe(.15): g['orientation']=c(['left','right','cw','ccw'])
    if maybe(.08) and not asked: return {'type':'GeometryCollection','geometries':[x for x in (shape(big,True),shape(big,True)) if isinstance(x,dict)] or [{'type':'Point','coordinates':pt()}]}
    return g
def ip(): return c([lambda:f'10.0.{Q.randint(0,3)}.{Q.randint(0,255)}']*4+[lambda:f'192.168.1.{Q.randint(0,9)}',lambda:f'2001:db8::{Q.randint(0,9):x}',lambda:'::1',lambda:f'{Q.randint(1,255)}.1.2.3'])()
def span(low,high,step,text=lambda x:x,rounded=0,closed=False):
    a=low+(high-low)*Q.random(); b=a+c([0,step,step*3,step*20])*Q.random()
    if rounded is not None: a,b=round(a,rounded) if rounded else int(a),round(b,rounded) if rounded else int(b)
    o={c(['gte','gte','gt']):text(a),c(['lte','lte','lt']):text(b)}
    if not closed and maybe(.12): o.pop(c(list(o)))
    if 'gt' in o or 'lt' in o:
        if a==b: return {'gte':text(a),'lte':text(b)}
        if not rounded and 'gt' in o and 'lt' in o and b-a<2: return {'gte':text(a),'lte':text(b)}
    return o
def date(x): x=min(x,335); return f'2024-{1+int(x)//28:02}-{1+int(x)%28:02}'
def dates(closed=False):
    o=span(0,300,5,date,closed=closed); return {'gte':o.get('gte',o.get('gt')),'lte':o.get('lte',o.get('lt'))} if 'gt' in o and 'lt' in o else o
def ips():
    if maybe(.5): return c([lambda:f'10.0.{Q.randint(0,3)}.0/{Q.randint(22,30)}',lambda:'10.0.0.0/8',lambda:'2001:db8::/32'])()
    a,b=sorted(Q.sample(range(256),2)); return {c(['gte','gt']):f'10.0.1.{a}','lte':f'10.0.{c([1,2])}.{b}'}
def some(f,most=3): return [f() for _ in range(Q.randint(0,most))]
def doc(i):
    d={'id':i,'name':' '.join(c(W) for _ in range(Q.randint(1,6))),'k':c(['a','b','c']),'n':Q.randint(0,20),'at':written(near()),'ats':[c([lambda p:{'lat':p[0],'lon':p[1]},lambda p:f'{p[0]},{p[1]}'])(near()) for _ in range(Q.randint(0,4))],'area':shape(),'ip':ip(),'ips':some(ip),'ir':span(-20,80,5),'fr':some(lambda:span(-5,30,2,rounded=2)),'dr':dates(),'pr':ips(),'raw':written(near()),
       'stops':[{'at':written(near()),'n':Q.randint(0,9),'k':c('xyz'),'ip':ip(),'r':span(0,50,5),**({'area':shape()} if maybe(.4) else {})} for _ in range(Q.randint(0,4))]}
    if maybe(.3): d['left']=shape()
    if maybe(.3): d['ir']=[d['ir'],span(-20,80,5)]
    for s in d['stops']:
        for k in list(s):
            if maybe(.08): s.pop(k)
    for k in list(d):
        if k!='id' and maybe(.08): d.pop(k)
    return d
class Placing(Diff):
    def setup(s,mapping,docs,settings=None):
        s.both('DELETE','/s',quiet=True); s.both('PUT','/s',{'mappings':{'properties':P},'settings':{'number_of_replicas':0,'number_of_shards':1}})
        n=Q.randint(100,400); kept=0
        # One at a time where they disagree about taking it.
        docs=[doc(i) for i in range(n)]; line=lambda d:json.dumps({'index':{'_id':str(d['id'])}})+'\n'+json.dumps(d)+'\n'
        a,b=s.both('POST','/s/_bulk',''.join(map(line,docs)),ct='application/x-ndjson',quiet=True); odd={}
        for d,x,y in zip(docs,a[1]['items'],b[1]['items']):
            x,y=x['index'],y['index']
            if (x['status']<300)!=(y['status']<300):
                why=(x if x['status']>=300 else y)['error']; why=(why.get('caused_by') or why)['reason'][:110]
                odd.setdefault(('es' if x['status']>=300 else 'speir')+' only refuses: '+why,[]).append(d)
                for h in (ES,s.sp): call(h,'DELETE','/s/_doc/'+str(d['id']))
            elif x['status']<300: kept+=1
        for h in (ES,s.sp): call(h,'POST','/s/_refresh')
        for w,l in odd.items():
            print('RECORD' if 'Speir doesn' not in w else 'refused',len(l),w)
        print(f'{kept} of {n} records')
def around(): p=near(); return c([written_plain(p),written_plain(p),f'POINT ({p[1]} {p[0]})',c(['u173','u','dr5rs','s0000'])])
def far(): return c(['1km','25km','300km','2000km','9000km','100mi','500000','3nmi','30000yd','19000km'])
def box(crossing=True):
    a,b=near(8),near(8); top,bottom=max(a[0],b[0]),min(a[0],b[0]); l,r=a[1],b[1]
    if l>r and not (crossing and maybe(.15)): l,r=r,l
    if top==bottom: top=min(90,top+1); bottom=max(-90,bottom-1)
    return top,l,bottom,r
def boxed(b): t,l,bo,r=b; return c([lambda:{'top_left':{'lat':t,'lon':l},'bottom_right':{'lat':bo,'lon':r}},lambda:{'top':t,'left':l,'bottom':bo,'right':r},lambda:{'top_right':[r,t],'bottom_left':[l,bo]},lambda:{'wkt':f'BBOX ({l}, {r}, {t}, {bo})'} if l<=r else {'top':t,'left':l,'bottom':bo,'right':r}])()
POINT=['at','at','ats','raw']; REL=['intersects','disjoint','within','contains']
def place(f,point):
    """A query for where a field is."""
    how=[lambda:{'geo_shape':{f:{'shape':shape(True,True),**({'relation':c(REL)} if maybe(.7) else {})},**({'boost':2} if maybe(.1) else {})}}]*(1 if point else 4)
    how+=[lambda:{'geo_distance':{'distance':far(),f:around(),**({'distance_type':'plane'} if maybe(.2) else {})}},lambda:{'geo_bounding_box':{f:boxed(box())}}]*(3 if point else 1)
    if point and f!='raw': how+=[lambda:{'geo_grid':{f:c([lambda:{'geotile':f'{z}/{Q.randint(0,2**z-1)}/{Q.randint(0,2**z-1)}'} if (z:=Q.randint(0,3)) is not None else 0,lambda:{'geohash':c(['u','u1','u173','s','r','dr5'])}])()}}]
    return c(how)()
def relation(): return {'relation':c(['intersects','within','contains','INTERSECTS'])} if maybe(.6) else {}
def ends(f): return {k:v for k,v in f.items() if v is not None}
def ranged(f):
    """A query for a field with ranges."""
    if f=='stops.r': g='ir'
    else: g=f
    if maybe(.3): return {'term':{f:{'ir':lambda:Q.randint(-20,80),'fr':lambda:round(Q.uniform(-5,30),2),'dr':lambda:date(Q.uniform(0,300)),'pr':ip}[g]()}}
    if maybe(.1): return {'exists':{'field':f}}
    return {'range':{f:{**ends({'ir':lambda:span(-20,80,20),'fr':lambda:span(-5,30,9,rounded=2),'dr':lambda:dates(),'pr':lambda:(lambda a:{'gte':a[0],'lte':a[1]})(sorted((f'10.0.{Q.randint(0,3)}.{Q.randint(100,255)}' for _ in range(2))))}[g]()),**relation()}}}
def address(f): return c([lambda:{'term':{f:c([ip(),'10.0.0.0/24','10.0.1.0/27','2001:db8::/32'])}},lambda:{'terms':{f:[ip(),'10.0.2.0/25',ip()]}},lambda:{'range':{f:{c(['gte','gt']):'10.0.1.20',c(['lte','lt']):c(['10.0.3.4','192.168.1.5','::ffff:10.0.2.0'])}}},lambda:{'exists':{'field':f}}])()
def leaf():
    return c([lambda:place(c(POINT),True)]*4+[lambda:place(c(['area','area','left']),False)]*3+[lambda:ranged(c(['ir','fr','dr','pr']))]*3+[lambda:address(c(['ip','ips'])),lambda:{'match':{'name':' '.join(c(W) for _ in range(2))}},lambda:{'term':{'k':c('abc')}},lambda:{'exists':{'field':c(['at','ats','area','ip','stops.at','stops.r','pr'])}},
        lambda:{'nested':{'path':'stops','query':inside(),**({'score_mode':c(['avg','sum','max','min','none'])} if maybe(.5) else {})}}])()
def inside(): return c([lambda:place('stops.at',True)]*2+[lambda:place('stops.area',False),lambda:ranged('stops.r'),lambda:address('stops.ip'),lambda:{'range':{'stops.n':{'gte':Q.randint(0,9)}}},lambda:{'term':{'stops.k':c('xyz')}},lambda:{'bool':{'filter':[place('stops.at',True),{'range':{'stops.n':{'lte':Q.randint(3,9)}}}]}}])()
def scored():
    f=c(['at','ats'])
    return c([lambda:{'distance_feature':{'field':f,'origin':around(),'pivot':far()}},
        lambda:{'function_score':{'query':leaf(),'functions':[{c(['gauss','exp','linear']):{f:{'origin':around(),'scale':far(),**({'offset':c(['0km','10km','1mi'])} if maybe(.4) else {}),**({'decay':c([.3,.5,.9])} if maybe(.4) else {})},**({'multi_value_mode':c(['min','max','avg','sum'])} if maybe(.4) else {})},**({'weight':2} if maybe(.2) else {})}],**({'boost_mode':c(['replace','sum','multiply'])} if maybe(.5) else {})}}])()
def query():
    if maybe(.15): return scored()
    if maybe(.6): return leaf()
    return {'bool':{k:[leaf() for _ in range(Q.randint(1,2))] for k in Q.sample(['must','should','filter','must_not'],Q.randint(1,3))}}
def sort():
    order=lambda:{'order':c(['asc','desc'])} if maybe(.7) else {}
    mode=lambda all_:{'mode':c(all_)} if maybe(.5) else {}
    missing=lambda:{'missing':c(['_first','_last'])} if maybe(.3) else {}
    nested=lambda:{'nested':{'path':'stops',**({'filter':inside()} if maybe(.6) else {})}}
    unit=lambda:{'unit':c(['m','km','mi','ft'])} if maybe(.5) else {}
    more=lambda:{'distance_type':c(['arc','plane'])} if maybe(.4) else {}
    from_=lambda:[written_plain(near()) for _ in range(Q.randint(2,3))] if maybe(.25) else written_plain(near())
    one=c([lambda:{'_geo_distance':{c(['at','ats']):from_(),**order(),**unit(),**more(),**mode(['min','max','avg','median'])}}]*3+[lambda:{'_geo_distance':{'stops.at':from_(),**order(),**unit(),**more(),**mode(['min','max','avg']),**nested()}}]*2+[lambda:{'stops.n':{**order(),**mode(['min','max','avg','sum']),**missing(),**nested()}},lambda:{'stops.k':{**order(),**mode(['min','max']),**missing(),**nested()}},
        lambda:{'stops.ip':{**order(),**mode(['min','max']),**missing(),**nested()}},lambda:{'ip':{**order(),**missing()}},lambda:{'ips':{**order(),**mode(['min','max'])}}])()
    return [one,{'id':'asc'}]
def written_plain(p): return c([{'lat':p[0],'lon':p[1]},f'{p[0]},{p[1]}',[p[1],p[0]]])
def bounds(): return {'bounds':boxed(box())} if maybe(.35) else {}
def spot(nest): return 'stops.at' if nest else c(['at','ats'])
def agg(depth=2,nest=False,parent=''):
    ps=lambda:c([0,1,3,5,8,12]); f=spot(nest); size=lambda:{'size':c([1,5,100])} if maybe(.3) else {}
    metric=[lambda:{'geo_bounds':{'field':f,**({'wrap_longitude':False} if maybe(.3) else {})}},lambda:{'geo_centroid':{'field':f}},lambda:{'value_count':{'field':c([f,'stops.r' if nest else c(['ir','fr','dr','pr'])])}},lambda:{'cardinality':{'field':'stops.ip' if nest else c(['ip','ips','ir','dr','at'])}},lambda:{'geo_bounds':{'field':'stops.area' if nest else 'area'}}]
    if not depth: return c(metric)()
    # (`ip_prefix` with the length of an IPv4 address counts a record with several IPv6 ones more than once, so there's one.)
    kinds=[lambda:{'geohash_grid':{'field':f,'precision':c([1,2,3,5,9,12]),**size(),**bounds()}},lambda:{'geotile_grid':{'field':f,'precision':c([0,2,5,9,17,29]),**size(),**bounds()}},
        lambda:{'geo_distance':{'field':f,'origin':written_plain(near()),**({'unit':c(['km','mi'])} if maybe(.6) else {}),**({'distance_type':'plane'} if maybe(.3) else {}),'ranges':c([[{'to':100},{'from':100,'to':2000},{'from':2000}],[{'to':5000,'key':'near'},{'from':300}]]),**({'keyed':True} if maybe(.3) else {})}},
        lambda:{'terms':{'field':'stops.ip' if nest else c(['ip','ips','k']),**size(),**({'order':{'_key':c(['asc','desc'])}} if maybe(.4) else {})}},
        lambda:{'ip_range':{'field':'stops.ip' if nest else c(['ip','ips']),'ranges':[{'to':'10.0.1.0'},{'mask':'10.0.2.0/23'},{'from':'10.0.3.0','to':'192.168.1.4','key':'x'}],**({'keyed':True} if maybe(.3) else {})}},
        lambda:{'ip_prefix':{'field':'stops.ip' if nest else 'ip','prefix_length':c([8,24,30]),**({'min_doc_count':2} if maybe(.3) else {}),**({'keyed':True} if maybe(.2) else {})}},
        lambda:{'missing':{'field':c([f,'stops.r','stops.ip'] if nest else [f,'ir','pr','area'])}},
        lambda:{'histogram':{'field':'stops.r' if nest else c(['ir','fr']),'interval':c([5,10,2.5]),'hard_bounds':c([{'min':-10,'max':40},{'min':0,'max':25}]),**({'offset':c([1,3])} if maybe(.3) else {}),**({'min_doc_count':c([1,2])} if maybe(.3) else {})}},
        lambda:{'filter':inside() if nest else leaf()}]
    if not nest: kinds+=[lambda:{'nested':{'path':'stops'}}]*2+[lambda:{'date_histogram':{'field':'dr',**c([{'calendar_interval':'month'},{'fixed_interval':'10d'},{'calendar_interval':'week'}]),'hard_bounds':{'min':'2024-02-01','max':'2024-09-15'},**({'time_zone':c(['Europe/Amsterdam','-05:00'])} if maybe(.3) else {})}}]
    if not nest and not parent: kinds+=[lambda:{'composite':{'size':c([3,10,100]),'sources':[{'t':{'geotile_grid':{'field':c(['at','ats']),'precision':c([1,4,8]),**bounds(),**({'order':'desc'} if maybe(.3) else {}),**({'missing_bucket':True} if maybe(.2) else {})}}}]+([{'k':{'terms':{'field':c(['k','ip'])}}}] if maybe(.5) else [])}}]*2
    if nest: kinds+=[lambda:{'reverse_nested':{}}]
    a=c(kinds)(); kind=next(iter(a))
    if maybe(.6) or kind in('nested','reverse_nested','filter'):
        a['aggs']={'v':agg(depth-1 if maybe(.5) else 0,kind=='nested' or nest and kind!='reverse_nested',kind)}
        if kind=='terms' and 'geo_centroid' in a['aggs']['v'] and maybe(.4): a['aggs']['s']={'bucket_sort':{'sort':[{'v.lat':{'order':'desc'}}]}}
    return a
def fetch():
    b={'_source':False,'fields':Q.sample([*P,'stops.at','*',{'field':'at','format':'wkt'},{'field':'ats','format':'geojson'},{'field':'area','format':'wkt'},{'field':'dr','format':'yyyy/MM'}],3),'sort':'id','query':leaf()}
    if maybe(.4): b['docvalue_fields']=Q.sample(['at','ats','ip','ips','ir','fr','dr'],2)
    if maybe(.3): b['query']={'nested':{'path':'stops','query':inside(),'inner_hits':{'size':10,'_source':False,'fields':['stops.*'],'sort':{'stops.n':'asc'}} if maybe(.7) else {'size':10}}}
    return b
D=Placing()
def reason(r):
    e=r[1]['error']; e=(e.get('failed_shards') or [{'reason':e}])[0]['reason']; x=e.get('caused_by') or r[1]['error'].get('caused_by') or {}
    return f"{e['type']}: {e['reason']} | {x.get('reason') or ''}"[:330]
def exact(a,b):
    """Sort values and what's counted have to be right to the last few digits."""
    if isinstance(a,dict) and isinstance(b,dict): return a.keys()==b.keys() and all(exact(a[k],b[k]) for k in a)
    if isinstance(a,list) and isinstance(b,list): return len(a)==len(b) and all(map(exact,a,b))
    if isinstance(a,float) or isinstance(b,float): return a==b or not isinstance(a,(str,type(None))) and not isinstance(b,(str,type(None))) and math.isclose(a,b,rel_tol=1e-11,abs_tol=1e-9)
    return a==b
errors={}; kinds={}
for _ in range(N):
    kind=c(['query']*5+['sort']*3+['aggs']*5+['fields']*2)
    b={'query':lambda:{'query':query()},'sort':lambda:{'sort':sort(),**({'query':leaf()} if maybe(.4) else {}),**({'size':c([3,10])} if maybe(.4) else {})},'aggs':lambda:{'size':0,'aggs':{'x':agg()},**({'query':leaf()} if maybe(.4) else {})},'fields':fetch}[kind]()
    b={'size':1000,'track_total_hits':True,'_source':False,**b}
    for page in range(3):
        D.n+=1; a,s=call(ES,'POST','/s/_search',b),call(D.sp,'POST','/s/_search',b)
        if a[0]==200 and s[0]==200:
            x,y=[{'t':r[1]['hits']['total'],'f':len(r[1]['_shards'].get('failures',[])),'a':r[1].get('aggregations'),'h':[{k:v for k,v in h.items() if k!='_score'} for h in r[1]['hits']['hits']]} for r in (a,s)]
            same=[{h['_id']:h['_score'] for h in r[1]['hits']['hits']} for r in (a,s)]
            if 'sort' not in b: x['h'].sort(key=lambda h:int(h['_id'])); y['h'].sort(key=lambda h:int(h['_id']))
            if exact(x,y) and D.close(*same):
                kinds[kind]=kinds.get(kind,0)+1
                if kind=='sort' and 'size' in b and b['size']<1000 and x['h']: b={**b,'search_after':x['h'][-1]['sort']}; continue
                if kind=='aggs' and 'composite' in b['aggs']['x'] and 'after_key' in x['a']['x']: b=json.loads(json.dumps(b)); b['aggs']['x']['composite']['after']=x['a']['x']['after_key']; continue
                break
            D.bad+=1; print('DIFF',D.bad,json.dumps({k:v for k,v in b.items() if k not in('size','track_total_hits','_source') or v not in(1000,True,False)}))
            def find(p,q,at=''):
                if isinstance(p,dict) and isinstance(q,dict) and p.keys()==q.keys():
                    for k in sorted(p,key=lambda k:k!='buckets'):
                        if not exact(p[k],q[k]): return find(p[k],q[k],f'{at}/{k}')
                if isinstance(p,list) and isinstance(q,list):
                    if at=='/h' and [h['_id'] for h in p]!=[h['_id'] for h in q]:
                        l,m=[[h['_id'] for h in z] for z in (p,q)]
                        return '/h',{'only':[i for i in l if i not in m][:9],'first':[(h['_id'],h.get('sort')) for h in p][:4]},{'only':[i for i in m if i not in l][:9],'first':[(h['_id'],h.get('sort')) for h in q][:4]}
                    if at.endswith('/buckets') and all(isinstance(b,dict) and 'key' in b for b in p+q):
                        l,m=[{json.dumps(b['key']):b for b in z} for z in (p,q)]; odd=[k for k in {**l,**m} if not exact(l.get(k),m.get(k))][:3]
                        if odd: return at,[l.get(k) for k in odd],[m.get(k) for k in odd]
                    if len(p)==len(q):
                        for i,(m,n) in enumerate(zip(p,q)):
                            if not exact(m,n): return find(m,n,f'{at}/{i}')
                return at,p,q
            at,p,q=find(x,y) if not exact(x,y) else ('score',{k:v for k,v in same[0].items() if not D.close(v,same[1].get(k))},{k:v for k,v in same[1].items() if not D.close(v,same[0].get(k))})
            print('    at',at,'\n    es   ',json.dumps(p)[:500],'\n    speir',json.dumps(q)[:500]); break
        if a[0]!=200 and s[0]!=200: errors.setdefault((reason(a)[:110],reason(s)[:110]),[0,b])[0]+=1; break
        if 'Speir doesn' in str(s[1]): D.refused+=1; print('refused',reason(s)[:200]); break
        if a[0]==500 and 'out of bounds for length' in reason(a): break # It crashes on boxes around shapes in buckets that share records.
        D.bad+=1; print('STATUS',json.dumps(b),'\n    es',a[0],reason(a) if a[0]!=200 else '','\n    speir',s[0],reason(s) if s[0]!=200 else ''); break
for (x,y),(n,b) in errors.items(): print(f'both refuse {n}x\n    es    {x}\n    speir {y}\n    {json.dumps(b)[:300] if x[:20]!=y[:20] else ""}')
print('the same:',kinds); D.done()
