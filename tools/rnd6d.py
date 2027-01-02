import random,subprocess,sys,re,shutil,os
from concurrent.futures import ThreadPoolExecutor
C='/tmp/sw/av-core'; O='/tmp/sw/r6d'; os.makedirs(O,exist_ok=True)
def one(i):
    r=random.Random(i); g=['a','b','m']
    rest=r.choice(['','rest_after: 2s, ']); lim=r.choice(['','limits: {cell: {phones: 6}}, ']); off=lambda: r.choice(['','on_at_start: false, '])
    y=f'''format: 2
seed: {i}
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: urban_macro}}
gnbs:
  a: {{id: 000001/24, tracking_area: "000001", {rest}{lim}{off()}position: {{x: 0, y: 0}}}}
  b: {{id: 000002/24, tracking_area: "000001", {rest}{off()}position: {{x: 400, y: 0}}}}
gnb_groups:
  m: {{count: 3, first_id: 000101/24, tracking_area: "000001", {rest}{off()}grid: {{from: {{x: 0, y: 300}}, spacing: 300, columns: 3}}}}
phones: {{}}
groups:
  f: {{count: 8, first_supi: imsi-999700000000001, gnbs: [a, b, m], open_session_after: 1s, mobility: {{model: random_waypoint, speed: 60km/h}}, area: {{from: {{x: 0, y: 0}}, to: {{x: 500, y: 300}}}}, traffic: {{u: {{every: 5s, uplink: {{packets: 1, octets: 100}}, downlink: {{packets: 1, octets: 300}}}}, d: {{every: 7s, downlink: {{packets: 2, octets: 300}}}}}}}}
limits: {{links: {{{', '.join(f'{l}: {{delay: {random.Random(i*7+k).randint(1,15)}ms}}' for k,l in enumerate(['n2','n3','n6','n4','sbi','xn']) if random.Random(i*9+k).random()<.6) or 'n2: {delay: 3ms}'}}}}}
capture: {{interfaces: []}}
stop: {{at: 120s}}
timeline:
  join: {{at: 1s, who: f, do: register, over: 3s}}
'''
    faults=0
    av=lambda: r.choice(['"0%"','"100%"','"30%"','"70%"','2','{from: "20%", to: "80%"}'])
    def keep(n,w,t):
        a=r.choice(['','abrupt: "50%", ','abrupt: "100%", ']); rp=r.choice(['','ramp: 10s, '])
        return f"  {n}: {{at: {t}ms, who: {w}, do: keep_online, average: {av()}, stay: {r.choice([300,2000,5000,40000])}ms, {a}{rp}}}\n".replace(', }','}')
    y=y.replace("  join: {at: 1s, who: f, do: register, over: 3s}\n", keep('p0','f',0) if r.random()<.7 else "  join: {at: 1s, who: f, do: register, over: 3s}\n")
    ph='p0' in y
    if ph and r.random()<.5: y+=keep('p1','f',r.randint(1,60000))
    y+=keep('g0','m',r.randint(0,20000))
    if r.random()<.5: y+=keep('g1','m',r.randint(30000,80000))
    for k in range(r.randint(0,4)):
        w=r.choice(['switch_off','fail','disconnect','restart','switch_off','switch_on']); who=r.choice(['a','b','m','m-2'])
        d=f'for: {r.randint(1,30000)}ms, ' if w!='restart' else ''
        if w=='switch_on' and who[0]=='m': continue
        y+=f"  s{k}: {{at: {r.randint(1000,85000)}ms, {d}who: {who}, do: {w}}}\n"
    pass
    f=f'{O}/{i}.yaml'; open(f,'w').write(y)
    p=subprocess.run([C,'sim',f,f'{O}/{i}.d'],capture_output=True,text=True); shutil.rmtree(f'{O}/{i}.d',ignore_errors=True)
    why=[l for l in (p.stderr+'\n'.join(p.stdout.splitlines()[-6:])).splitlines() if 'panick' in l or 'fail' in l or 'expect' in l or 'error' in l][:3]
    if p.returncode==0: os.remove(f)
    return i,p.returncode,why
a,b=map(int,sys.argv[1:])
with ThreadPoolExecutor(4) as e: R=list(e.map(one,range(a,b)))
bad=[x for x in R if x[1]]
print(len(R),'runs',len(bad),'bad');[print(str(x)[:400]) for x in bad[:8]]
