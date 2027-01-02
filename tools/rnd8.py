import random,subprocess,sys,re,shutil,os
from concurrent.futures import ThreadPoolExecutor
C=os.environ.get('C','/tmp/sw/gn-core'); O='/tmp/sw/r8'; os.makedirs(O,exist_ok=True)
def one(i):
    r=random.Random(i); rest=lambda: r.choice(['','rest_after: 2s, ']); off=lambda: r.choice(['','','on_at_start: false, '])
    y=f'''format: 2
seed: {i}
network: {{plmn: 999-70, slices: ["1"]}}
radio: {{environment: urban_macro, second_gnb: {{add_above: -108, drop_below: -114}}}}
gnbs:
  a: {{id: 000001/24, tracking_area: "000001", {rest()}{off()}position: {{x: 0, y: 0}}}}
  b: {{id: 000002/24, tracking_area: "000001", {rest()}{off()}position: {{x: 400, y: 0}}, channel: 650000}}
  c: {{id: 000003/24, tracking_area: "000001", {off()}position: {{x: 200, y: 200}}, channel: 640000}}
phones: {{}}
groups:
  f: {{count: 6, first_supi: imsi-999700000000001, gnbs: [a, b, c], two_gnbs: 100%, open_session_after: 1s, mobility: {{model: random_waypoint, speed: 60km/h}}, area: {{from: {{x: 0, y: 0}}, to: {{x: 400, y: 200}}}}, traffic: {{u: {{every: {r.choice(['200ms','1s','5s'])}, uplink: {{packets: 1, octets: 100}}, downlink: {{packets: 1, octets: 300}}}}, d: {{every: 700ms, downlink: {{packets: 2, octets: 300}}}}}}}}
limits: {{links: {{{', '.join(f'{l}: {{delay: {random.Random(i*7+k).randint(1,15)}ms}}' for k,l in enumerate(['n2','n3','n6','n4','sbi','xn']) if random.Random(i*9+k).random()<.6) or 'n2: {delay: 3ms}'}}}}}
capture: {{interfaces: []}}
stop: {{at: 90s}}
timeline:
  join: {{at: 1s, who: f, do: register, over: 3s}}
'''
    for k in range(r.randint(1,6)):
        w=r.choice(['switch_off','switch_off','switch_on']); 
        d='' if r.random()<.4 else f'for: {r.randint(1,30000)}ms, '
        y+=f"  s{k}: {{at: {r.randint(1000,85000)}ms, {d}who: {r.choice(['a','b','c','[a, b]'])}, do: {w}}}\n"
    for k in range(3):
        t=r.randint(8000,80000); g=r.choice('abc'); y+=f"  h{k}: {{at: {t}ms, who: f, do: hand_over, to: {g}, over: {r.choice(['1ms','20ms'])}}}\n  q{k}: {{at: {t+r.randint(0,40)}ms, for: {r.randint(300,9000)}ms, who: {g}, do: switch_off}}\n"
    if r.random()<.3: y+=f"  rel: {{at: {r.randint(5000,80000)}ms, who: f, do: release_second_gnb}}\n"
    f=f'{O}/{i}.yaml'; open(f,'w').write(y)
    p=subprocess.run([C,'sim',f,f'{O}/{i}.d'],capture_output=True,text=True); shutil.rmtree(f'{O}/{i}.d',ignore_errors=True)
    if p.returncode==0: os.remove(f)
    return i,p.returncode,p.stderr[:350],len(re.findall('second|SN|SNode',p.stdout))
a,b=map(int,sys.argv[1:])
with ThreadPoolExecutor(3) as e: R=list(e.map(one,range(a,b)))
bad=[x for x in R if x[1]]
print(len(R),'runs',len(bad),'bad, with second',sum(x[3]>0 for x in R));[print(str(x)) for x in bad[:10]]
