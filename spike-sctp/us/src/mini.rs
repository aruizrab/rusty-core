//! Throwaway subset of RFC 9260: multihoming, stateless cookie, fragmentation, fast retransmit, heartbeats, shutdown.
use crate::*;use bytes::{BufMut,BytesMut,Buf};use std::collections::{BTreeMap,BTreeSet};
const MTU:usize=1452;const RTO0:u64=1_000_000;const RMIN:u64=200_000;const RMAX:u64=60_000_000;const HB:u64=2_000_000;const PMR:u32=2;const AMR:u32=10;const RWND:u32=1<<20;
fn lt(a:u32,b:u32)->bool{(b.wrapping_sub(a) as i32)>0}
#[derive(Clone,Debug)]struct Path{addr:Ipv4Addr,srtt:u64,var:u64,rto:u64,err:u32,hb_at:u64,hb_out:Option<(u64,u64)>}
#[derive(Clone,Debug)]struct Chunk{tsn:u32,sid:u16,ssn:u16,ppid:u32,fl:u8,data:Bytes,at:u64,tx:u32,miss:u8,acked:bool}
#[derive(Clone,Copy,PartialEq,Debug)]enum St{InitSent,Echoed,Up,ShutPending,ShutSent,ShutAckSent}
#[derive(Clone,Debug)]struct Assoc{pp:u16,lp:u16,mt:u32,pt:u32,st:St,paths:Vec<Path>,pri:usize,tsn:u32,infl:VecDeque<Chunk>,q:VecDeque<Chunk>,ssn:BTreeMap<u16,u16>,cum:u32,seen:BTreeSet<u32>,frags:BTreeMap<u32,Chunk>,issn:BTreeMap<u16,u16>,ready:BTreeMap<(u16,u16),(u32,Bytes)>,t1:Option<u64>,t3:Option<u64>,tries:u32,ck:Bytes,rwnd:u32,cwnd:u32,ssth:u32,errs:u32,sack:bool,recover:u32}
pub struct Mini{la:Vec<Ipv4Addr>,lp:u16,a:BTreeMap<u32,Assoc>,rng:u64,key:[u8;16]}
fn w(tag:u32,lp:u16,pp:u16)->BytesMut{let mut b=BytesMut::with_capacity(MTU);b.put_u16(lp);b.put_u16(pp);b.put_u32(tag);b.put_u32(0);b}
fn ch(b:&mut BytesMut,t:u8,f:u8,v:&[u8]){b.put_u8(t);b.put_u8(f);b.put_u16(4+v.len() as u16);b.put_slice(v);while b.len()%4!=0{b.put_u8(0)}}
fn fin(mut b:BytesMut)->Bytes{let c=crc32c::crc32c(&b);b[8..12].copy_from_slice(&c.to_le_bytes());b.freeze()}
fn tlv(b:&mut BytesMut,t:u16,v:&[u8]){b.put_u16(t);b.put_u16(4+v.len() as u16);b.put_slice(v);while b.len()%4!=0{b.put_u8(0)}}
/// Splits type, flags, value triples; any bad length ends the walk.
fn walk(mut b:Bytes)->Vec<(u8,u8,Bytes)>{let mut r=vec![];while b.len()>=4{let l=u16::from_be_bytes([b[2],b[3]]) as usize;if l<4||l>b.len(){break}r.push((b[0],b[1],b.slice(4..l)));let p=((l+3)&!3).min(b.len());b.advance(p)}r}
fn addrs(v:&Bytes,src:Ipv4Addr)->(Vec<Ipv4Addr>,Bytes){let mut a=vec![src];let mut ck=Bytes::new();for(h,l,x) in walk(v.slice(16..)){match(h,l){(0,5) if x.len()==4=>{let i=Ipv4Addr::new(x[0],x[1],x[2],x[3]);if !a.contains(&i)&&a.len()<8{a.push(i)}}(0,7)=>ck=x,_=>{}}}(a,ck)}
impl Assoc{
 fn new(pp:u16,lp:u16,mt:u32,pt:u32,tsn:u32,cum:u32,rwnd:u32,st:St,ad:&[Ipv4Addr],now:u64)->Assoc{Assoc{pp,lp,mt,pt,st,paths:ad.iter().map(|&addr|Path{addr,srtt:0,var:0,rto:RTO0,err:0,hb_at:now+500_000,hb_out:None}).collect(),pri:0,tsn,infl:VecDeque::new(),q:VecDeque::new(),ssn:BTreeMap::new(),cum,seen:BTreeSet::new(),frags:BTreeMap::new(),issn:BTreeMap::new(),ready:BTreeMap::new(),t1:None,t3:None,tries:0,ck:Bytes::new(),rwnd,cwnd:4*MTU as u32,ssth:u32::MAX,errs:0,sack:false,recover:0}}
 fn one(&self,o:&mut Out,to:Ipv4Addr,t:u8,f:u8,v:&[u8]){let mut b=w(self.pt,self.lp,self.pp);ch(&mut b,t,f,v);o.tx.push_back((None,to,fin(b)))}
 fn init(&mut self,now:u64,la:&[Ipv4Addr],o:&mut Out){let v=initv(self.mt,self.tsn,la,None);let mut b=w(0,self.lp,self.pp);ch(&mut b,1,0,&v);let i=self.tries as usize%self.paths.len();o.tx.push_back((None,self.paths[i].addr,fin(b)));self.t1=Some(now+(RTO0<<self.tries.min(6)))}
 fn sackv(&self)->BytesMut{let mut v=BytesMut::new();v.put_u32(self.cum);v.put_u32(RWND);let mut g:Vec<(u16,u16)>=vec![];let mut s:Vec<u32>=self.seen.iter().map(|t|t.wrapping_sub(self.cum)).filter(|d|*d<=65535).collect();s.sort();for d in s{let d=d as u16;match g.last_mut(){Some(x) if x.1+1==d=>x.1=d,_=>g.push((d,d))}}g.truncate(100);v.put_u16(g.len() as u16);v.put_u16(0);for(a,b) in g{v.put_u16(a);v.put_u16(b)}v}
 fn next_path(&mut self,why:&str){let n=self.paths.len();for k in 1..n{let i=(self.pri+k)%n;if self.paths[i].err<=PMR{println!("path {} failed ({why}), switching to {}",self.paths[self.pri].addr,self.paths[i].addr);self.pri=i;return}}}
 fn flush(&mut self,now:u64,o:&mut Out){
  if self.sack{let v=self.sackv();self.one(o,self.paths[self.pri].addr,3,0,&v);self.sack=false}
  if !matches!(self.st,St::Up|St::ShutPending|St::Echoed){return}if self.st==St::Echoed{return}
  let to=self.paths[self.pri].addr;let mut b=w(self.pt,self.lp,self.pp);let mut n=0;
  let mut out:u32=self.infl.iter().filter(|c|!c.acked&&c.tx>0&&c.miss<3).map(|c|c.data.len() as u32).sum();
  // First everything marked for retransmission (miss==3), then new data, within both windows.
  let mut put=|c:&mut Chunk,o:&mut Out|{let l=(16+c.data.len()+3)&!3;if b.len()+l>MTU{o.tx.push_back((None,to,fin(std::mem::replace(&mut b,w(self.pt,self.lp,self.pp)))))}
   let mut v=BytesMut::with_capacity(l);v.put_u32(c.tsn);v.put_u16(c.sid);v.put_u16(c.ssn);v.put_u32(c.ppid);v.put_slice(&c.data);ch(&mut b,0,c.fl,&v);c.at=now;c.tx+=1;n+=1;};
  for c in self.infl.iter_mut().filter(|c|!c.acked&&c.miss==3){if out>=self.cwnd{break}out+=c.data.len() as u32;c.miss=4;put(c,o)}
  while let Some(c)=self.q.front(){let l=c.data.len() as u32;if out>0&&(out+l>self.cwnd||out+l>self.rwnd){break}let mut c=self.q.pop_front().unwrap();out+=l;put(&mut c,o);self.infl.push_back(c)}
  if b.len()>12{o.tx.push_back((None,to,fin(b)))}if n>0&&self.t3.is_none(){self.t3=Some(now+self.paths[self.pri].rto)}
  if self.st==St::ShutPending&&self.infl.is_empty()&&self.q.is_empty(){self.st=St::ShutSent;self.one(o,to,7,0,&self.cum.to_be_bytes());self.t1=Some(now+self.paths[self.pri].rto)}}
 fn rtt(&mut self,i:usize,r:u64){let p=&mut self.paths[i];if p.srtt==0{p.srtt=r;p.var=r/2}else{p.var=(3*p.var+p.srtt.abs_diff(r))/4;p.srtt=(7*p.srtt+r)/8}p.rto=(p.srtt+4*p.var).clamp(RMIN,RMAX)}
 fn on_sack(&mut self,now:u64,v:&Bytes){if v.len()<12{return}let mut r=v.clone();let cum=r.get_u32();let rw=r.get_u32();let ng=r.get_u16();r.get_u16();let g:Vec<(u32,u32)>=(0..ng).map_while(|_|(r.remaining()>=4).then(||(cum.wrapping_add(r.get_u16() as u32),cum.wrapping_add(r.get_u16() as u32)))).collect();
  if self.infl.front().is_some_and(|c|lt(cum,c.tsn.wrapping_sub(1))){return}let mut acked=0u32;let mut rt=None;let mut hi=cum;
  while self.infl.front().is_some_and(|c|!lt(cum,c.tsn)){let c=self.infl.pop_front().unwrap();if !c.acked{acked+=c.data.len() as u32;if c.tx==1{rt=Some(now-c.at)}}}
  let adv=acked>0;for c in &mut self.infl{let inn=g.iter().any(|&(a,b)|!lt(c.tsn,a)&&!lt(b,c.tsn));if inn{hi=c.tsn;if !c.acked{c.acked=true;acked+=c.data.len() as u32}}}
  let mut fast=false;for c in &mut self.infl{if !c.acked&&c.tx>0&&lt(c.tsn,hi)&&c.miss<3{c.miss+=1;if c.miss==3{fast=true}}}
  if let Some(x)=rt{let i=self.pri;self.rtt(i,x)}
  if acked>0{self.errs=0;self.paths[self.pri].err=0;if self.cwnd<self.ssth{self.cwnd+=acked.min(MTU as u32)}else{self.cwnd+=(MTU as u32*MTU as u32/self.cwnd).max(1)}}
  if fast&&!lt(cum,self.recover){self.ssth=(self.cwnd/2).max(4*MTU as u32);self.cwnd=self.ssth;self.recover=self.infl.back().unwrap().tsn}
  self.rwnd=rw;if self.infl.is_empty(){self.t3=None}else if adv{self.t3=Some(now+self.paths[self.pri].rto)}}
 fn on_data(&mut self,id:u32,fl:u8,v:&Bytes,o:&mut Out){if v.len()<13{return}let mut r=v.clone();let tsn=r.get_u32();let(sid,ssn)=(r.get_u16(),r.get_u16());let ppid=r.get_u32();self.sack=true;
  if !lt(self.cum,tsn)||self.seen.contains(&tsn)||tsn.wrapping_sub(self.cum)>4096{return}
  self.seen.insert(tsn);while self.seen.remove(&self.cum.wrapping_add(1)){self.cum=self.cum.wrapping_add(1)}
  self.frags.insert(tsn,Chunk{tsn,sid,ssn,ppid,fl,data:r,at:0,tx:0,miss:0,acked:false});
  let mut a=tsn;while self.frags[&a].fl&2==0{a=a.wrapping_sub(1);if !self.frags.contains_key(&a){return}}let mut z=tsn;while self.frags[&z].fl&1==0{z=z.wrapping_add(1);if !self.frags.contains_key(&z){return}}
  let mut d=BytesMut::new();let mut t=a;loop{let c=self.frags.remove(&t).unwrap();d.put_slice(&c.data);if t==z{break}t=t.wrapping_add(1)}
  if fl&4!=0{o.ev.push_back(Ev::Msg{a:id,sid,ppid,data:d.freeze()});return}self.ready.insert((sid,ssn),(ppid,d.freeze()));let n=self.issn.entry(sid).or_default();while let Some((ppid,data))=self.ready.remove(&(sid,*n)){*n=n.wrapping_add(1);o.ev.push_back(Ev::Msg{a:id,sid,ppid,data})}}
}
fn initv(tag:u32,tsn:u32,la:&[Ipv4Addr],ck:Option<&[u8]>)->BytesMut{let mut v=BytesMut::new();v.put_u32(tag);v.put_u32(RWND);v.put_u16(8);v.put_u16(8);v.put_u32(tsn);if let Some(c)=ck{tlv(&mut v,7,c)}if la.len()>1{for a in la{tlv(&mut v,5,&a.octets())}}v}
impl Mini{
 pub fn new(client:bool,la:Vec<Ipv4Addr>,ra:Vec<Ipv4Addr>,port:u16,o:&mut Out)->Mini{let mut s=Mini{la,lp:if client{cp()}else{port},a:BTreeMap::new(),rng:0x9E3779B97F4A7C15^std::process::id() as u64^std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos() as u64,key:[7;16]};
  if client{let(m,t)=(s.r(),s.r());let mut a=Assoc::new(port,cp(),m,0,t,0,0,St::InitSent,&ra,0);a.init(0,&s.la,o);s.a.insert(m,a);}s}
 fn r(&mut self)->u32{self.rng^=self.rng<<13;self.rng^=self.rng>>7;self.rng^=self.rng<<17;(self.rng>>16) as u32|1}
 /// Placeholder MAC: real code needs HMAC-SHA256.
 fn mac(&self,b:&[u8])->[u8;8]{use std::hash::{Hasher,DefaultHasher};let mut h=DefaultHasher::new();h.write(&self.key);h.write(b);h.finish().to_be_bytes()}}
impl Engine for Mini{
 fn input(&mut self,now:u64,src:Ipv4Addr,dst:Ipv4Addr,b:Bytes,o:&mut Out){if b.len()<16{return}let mut z=b.to_vec();let got=u32::from_le_bytes(z[8..12].try_into().unwrap());z[8..12].fill(0);if crc32c::crc32c(&z)!=got{println!("bad checksum from {src}");return}
  let pp=u16::from_be_bytes([b[0],b[1]]);let tag=u32::from_be_bytes(b[4..8].try_into().unwrap());let cs=walk(b.slice(12..));
  if tag==0{if let Some((1,_,v))=cs.first(){if v.len()<16{return}let(ad,_)=addrs(v,src);let mut r=v.clone();let pt=r.get_u32();let rw=r.get_u32();r.get_u32();let ptsn=r.get_u32();let(m,t)=(self.r(),self.r());
    let mut c=BytesMut::new();for x in [m,pt,t,ptsn,rw]{c.put_u32(x)}c.put_u64(now);c.put_u16(pp);for a in &ad{c.put_slice(&a.octets())}let k=self.mac(&c);c.put_slice(&k);
    let v=initv(m,t,&self.la,Some(&c));let mut p=w(pt,self.lp,pp);ch(&mut p,2,0,&v);o.tx.push_back(((!dst.is_unspecified()).then_some(dst),src,fin(p)))}return}
  for(t,f,v) in cs{
   if t==10{let n=v.len();if n<42||self.mac(&v[..n-8])!=v[n-8..]{continue}let mut r=v.slice(..n-8);let(m,pt,ts,ptsn,rw)=(r.get_u32(),r.get_u32(),r.get_u32(),r.get_u32(),r.get_u32());let at=r.get_u64();let pp=r.get_u16();if m!=tag||now-at>60_000_000{continue}
     let ad:Vec<Ipv4Addr>=r.chunks_exact(4).map(|x|Ipv4Addr::new(x[0],x[1],x[2],x[3])).collect();
     if !self.a.contains_key(&m){let old:Vec<u32>=self.a.iter().filter(|(_,a)|a.pp==pp&&a.paths.iter().any(|p|ad.contains(&p.addr))).map(|x|*x.0).collect();for x in old{self.a.remove(&x);o.ev.push_back(Ev::Down(x,"peer restarted".into()))}
      println!("peer addresses {ad:?}");self.a.insert(m,Assoc::new(pp,self.lp,m,pt,ts,ptsn.wrapping_sub(1),rw,St::Up,&ad,now));o.ev.push_back(Ev::Up(m))}self.a[&m].one(o,src,11,0,&[]);continue}
   let Some(a)=self.a.get_mut(&tag) else{continue};
   match t{0=>a.on_data(tag,f,&v,o),3=>a.on_sack(now,&v),
    2 if a.st==St::InitSent&&v.len()>=16=>{let(ad,ck)=addrs(&v,src);let mut r=v.clone();a.pt=r.get_u32();a.rwnd=r.get_u32();r.get_u32();a.cum=r.get_u32().wrapping_sub(1);println!("peer addresses {ad:?}");let(pt,ts)=(a.pt,a.tsn);*a=Assoc{ck,..Assoc::new(a.pp,a.lp,a.mt,pt,ts,a.cum,a.rwnd,St::Echoed,&ad,now)};a.one(o,src,10,0,&a.ck);a.t1=Some(now+RTO0)}
    11 if a.st==St::Echoed=>{a.st=St::Up;a.t1=None;o.ev.push_back(Ev::Up(tag))}
    4=>{let mut p=w(a.pt,a.lp,a.pp);ch(&mut p,5,0,&v);o.tx.push_back(((!dst.is_unspecified()).then_some(dst),src,fin(p)))}
    5 if v.len()==12=>{let n=u64::from_be_bytes(v[4..12].try_into().unwrap());if let Some(i)=a.paths.iter().position(|p|p.hb_out.is_some_and(|h|h.0==n)){let s=a.paths[i].hb_out.take().unwrap().1;if a.paths[i].err>PMR{println!("path {} is back",a.paths[i].addr)}a.paths[i].err=0;a.errs=0;a.rtt(i,now-s)}}
    6=>{o.ev.push_back(Ev::Down(tag,"peer aborted".into()));self.a.remove(&tag);}
    7=>{a.st=St::ShutAckSent;a.one(o,src,8,0,&[]);a.t1=Some(now+RTO0)}
    8=>{a.one(o,src,14,0,&[]);o.ev.push_back(Ev::Down(tag,"graceful".into()));self.a.remove(&tag);}
    14=>{o.ev.push_back(Ev::Down(tag,"graceful".into()));self.a.remove(&tag);}
    _=>{}}}
  // A peer that moved to another path is the best sign that ours works too.
  if let Some(a)=self.a.get_mut(&tag){if a.paths[a.pri].err>0{if let Some(i)=a.paths.iter().position(|p|p.addr==src&&p.err==0){if i!=a.pri{println!("following peer to {src}");a.pri=i}}}a.flush(now,o)}}
 fn timeout(&mut self,now:u64,o:&mut Out){let mut dead=vec![];let la=self.la.clone();for(id,a) in &mut self.a{
   if a.t1.is_some_and(|t|t<=now){a.tries+=1;if a.tries>8{dead.push(*id);continue}match a.st{St::InitSent=>a.init(now,&la,o),St::Echoed=>{let to=a.paths[a.tries as usize%a.paths.len()].addr;a.one(o,to,10,0,&a.ck);a.t1=Some(now+RTO0)}St::ShutSent=>{a.one(o,a.paths[a.pri].addr,7,0,&a.cum.to_be_bytes());a.t1=Some(now+RTO0)}St::ShutAckSent=>{a.one(o,a.paths[a.pri].addr,8,0,&[]);a.t1=Some(now+RTO0)}_=>a.t1=None}}
   if a.t3.is_some_and(|t|t<=now){a.errs+=1;let p=&mut a.paths[a.pri];p.err+=1;p.rto=(p.rto*2).min(RMAX);let e=p.err;for c in &mut a.infl{if !c.acked{c.miss=3}}a.ssth=(a.cwnd/2).max(4*MTU as u32);a.cwnd=MTU as u32;a.t3=None;if e>PMR{a.next_path("no acknowledgement")}}
   if matches!(a.st,St::Up|St::ShutPending){for i in 0..a.paths.len(){if a.paths[i].hb_at<=now{if a.paths[i].hb_out.take().is_some(){a.errs+=(a.paths.len()==1) as u32;a.paths[i].err+=1;if a.paths[i].err==PMR+1&&i==a.pri{a.next_path("no heartbeat answer")}}
      let n=now<<4|i as u64;let mut v=[0u8;12];v[..4].copy_from_slice(&[0,1,0,12]);v[4..].copy_from_slice(&n.to_be_bytes());let to=a.paths[i].addr;a.one(o,to,4,0,&v);a.paths[i].hb_out=Some((n,now));a.paths[i].hb_at=now+HB}}}
   a.flush(now,o);if a.errs>AMR||a.paths.iter().all(|p|p.err>PMR+3){dead.push(*id)}}
  for d in dead{self.a.remove(&d);o.ev.push_back(Ev::Down(d,"peer unreachable".into()))}}
 fn next(&self)->Option<u64>{self.a.values().flat_map(|a|[a.t1,a.t3].into_iter().flatten().chain(matches!(a.st,St::Up|St::ShutPending).then(||a.paths.iter().map(|p|p.hb_at).min().unwrap()))).min()}
 fn send(&mut self,now:u64,id:u32,sid:u16,ppid:u32,d:Bytes,o:&mut Out){let Some(a)=self.a.get_mut(&id) else{return};let s=a.ssn.entry(sid).or_default();let ssn=*s;*s=s.wrapping_add(1);let m=(MTU-28)&!3;let n=d.len().div_ceil(m);
  for i in 0..n{let fl=(if i==0{2}else{0})|(if i==n-1{1}else{0});a.q.push_back(Chunk{tsn:a.tsn,sid,ssn,ppid,fl,data:d.slice(i*m..((i+1)*m).min(d.len())),at:0,tx:0,miss:0,acked:false});a.tsn=a.tsn.wrapping_add(1)}a.flush(now,o)}
 fn close(&mut self,now:u64,id:u32,o:&mut Out){if let Some(a)=self.a.get_mut(&id){a.st=St::ShutPending;a.flush(now,o)}}}
