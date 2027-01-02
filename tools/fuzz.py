"""Random networks with orders close to the switching of gNBs. fuzz.py PROGRAM FIRST COUNT [show]"""
import random,subprocess,sys,re,os,collections
from concurrent.futures import ThreadPoolExecutor
C=sys.argv[1]; M=os.environ.get('M',''); O='/tmp/rebuild/f'; os.makedirs(O,exist_ok=True)
ORD=["open_session, session: 2","open_session, session: 2","close_session","close_session","network_close_session","deregister","switch_off","network_deregister","register","register","ping","ping","vanish, for: 300ms","vanish"]
if M=='meet': ORD=["open_session, session: 2"]*3+["close_session, session: 2"]*3+["network_close_session, session: 2"]*2+["ping, session: 2","ping","close_session","network_close_session","network_deregister","register","open_session"]
def make(i):
    r=random.Random(i)
    two=r.random()<.55 or M in('weak','ho'); moves=two and (r.random()<.7 or M in('weak','ho'))
    d=lambda: r.choice(['1ms','2ms','4ms','8ms','8ms','20ms'])
    L=['format: 2',f'seed: {i}','network: {plmn: 999-70, slices: ["1"]}','phones: {}','capture: {interfaces: []}']
    if moves: L.append('radio: {environment: urban_macro}')
    quiet=r.choice(['','','inactivity_timer: 1s, ','inactivity_timer: 2s, ','rest_after: 1s, '])
    xn=r.choice(['','','xn: [], ']) if moves else ''
    L.append('gnbs:')
    names=['west','east'] if two else ['west']
    for k,n in enumerate(names):
        pos=f', position: {{x: {k*400}, y: 0}}' if moves else ''
        L.append(f'  {n}: {{id: 00000{k+1}/24, {quiet}{xn}tracking_area: "00000{r.choice([1,1,1,k+1])}"{pos}}}')
    g=f'count: {r.choice([1,1,1,2])}, first_supi: imsi-999700000000001, gnbs: [{", ".join(names)}]'
    auto=r.random()<.5
    if auto: g+=f', open_session_after: {r.choice(["1s","1s","500ms"])}'
    if auto and r.random()<.3: g+=f', traffic: {{data: {{every: {r.choice(["300ms","1s","3s"])}, {r.choice(["uplink","downlink"])}: {{size: 300B}}}}}}'
    if moves:
        x=r.choice([(50,350),(150,250),(240,241)]); g+=f', points: [{{x: {x[0]}, y: 30}}, {{x: {x[1]}, y: 30}}], mobility: {{model: path, speed: {r.choice(["1km/h","50km/h","120km/h"])}}}'
    L+=['groups:',f'  g: {{{g}}}']
    lim=[]
    if r.random()<.75: lim.append(f'cell: {{delay: {d()}}}')
    links=[n for n in ['n2','n3','n4','sbi']+(['xn'] if moves else []) if r.random()<.5]
    if links: lim.append('links: {'+', '.join(f'{n}: {{delay: {d()}}}' for n in links)+'}')
    if lim and r.random()<.9: L.append('limits: {'+', '.join(lim)+'}')
    T=['r: {at: 1s, who: g, do: register}']
    if not auto: T.append('op: {at: 2s, who: g, do: open_session}')
    S=[]; near=[]; t=10000
    for k in range((r.choice([3,4,5,6]) if M=='many' else r.choice([1,1,1,2,3]))):
        f=r.choice([20,50,100,120,300,1000,2000,5000,12000,None]); w=r.choice(names+(['[west, east]'] if two else []))
        if M=='weak': S.append(f'w{k}: {{at: {t}ms, '+(f'for: {f}ms, ' if f else '')+f'who: {w}, do: weaken, by: {r.choice([60,80,100])}}}')
        else: S.append(f'w{k}: {{at: {t}ms, '+(f'for: {f}ms, ' if f else '')+f'who: {w}, do: {r.choice(["switch_off"]*5+(["switch_on"] if M!="fail" else ["fail"]*7))}}}')
        near+=[t,t]+([t+f] if f else [])+[t+100]
        t+=r.choice([60,110,500,3000,9000,20000] if M!='many' else [110,2000,5000,10000,12000,16000])
    if moves and r.random()<(1 if M=='ho' else .4): T.append(f'h: {{at: {r.choice(near)+r.randint(-20,20)}ms, who: g, do: hand_over, to: {r.choice(names)}}}')
    last=max(near)
    for k in range(r.choice([0,1,1,1,2,2,3] if M not in('orders','meet') else [3,4,5,6])):
        a=r.choice(near)+r.choice([r.randint(-30,30),r.randint(-150,150),r.randint(0,12000)])
        last=max(last,a); T.append(f'o{k}: {{at: {a}ms, who: g, do: {r.choice(ORD)}}}')
    end=last+r.randint(0,400) if M=='end' else r.choice([last+r.randint(300,3000),last+r.randint(1000,25000),last+r.randint(1000,25000),last+60000])
    L.append(f'stop: {{at: {end}ms}}')
    return L,T,S
def run(y,tag):
    f=f'{O}/{tag}.yaml'; open(f,'w').write(y)
    try: p=subprocess.run([C,'sim',f],capture_output=True,text=True,timeout=60)
    except subprocess.TimeoutExpired: return 99,'hang',''
    finally: os.remove(f)
    m=re.search(r'(?:should: |panicked).*',p.stderr+p.stdout)
    return p.returncode,(m[0] if m else p.stderr.strip()[-200:]),p.stdout
def text(L,T,S): return '\n'.join(L+['timeline:']+['  '+s for s in T+S])+'\n'
def one(i):
    L,T,S=make(i); rc,why,_=run(text(L,T,S),f'{i}a')
    if rc==0: return i,0,'',0
    if rc==2: return i,2,why,0
    return i,rc,why,run(text(L,T,[]),f'{i}b')[0]
if __name__=='__main__':
    a,n=int(sys.argv[2]),int(sys.argv[3])
    if len(sys.argv)>4:
        print(text(*make(a))); print('\n'.join(l for l in run(text(*make(a)),'s')[2].splitlines())); sys.exit()
    with ThreadPoolExecutor(4) as e: R=list(e.map(one,range(a,a+n)))
    c=collections.Counter(x[1] for x in R); print('codes',dict(c))
    new=[x for x in R if x[1] not in (0,2) and x[3]==0]; old=[x for x in R if x[1] not in (0,2) and x[3]!=0]
    print(len(new),'fail only with the switching;',len(old),'also without:',[x[0] for x in old][:12])
    k=collections.defaultdict(list)
    for x in new: k[re.sub(r'\d+','#',x[2])].append(x[0])
    for w,ids in sorted(k.items(),key=lambda x:-len(x[1])): print(len(ids),w,ids[:8])
