mod raw;mod sp;mod dc;mod mini;
use bytes::Bytes;use std::{net::Ipv4Addr,time::Instant,collections::VecDeque};
#[derive(Debug)] pub enum Ev{Up(u32),Msg{a:u32,sid:u16,ppid:u32,data:Bytes},Down(u32,String)}
#[derive(Default)] pub struct Out{pub tx:VecDeque<(Option<Ipv4Addr>,Ipv4Addr,Bytes)>,pub ev:VecDeque<Ev>}
/// All times are microseconds since start.
pub trait Engine{fn input(&mut self,now:u64,src:Ipv4Addr,dst:Ipv4Addr,b:Bytes,o:&mut Out);fn timeout(&mut self,now:u64,o:&mut Out);fn next(&self)->Option<u64>;fn send(&mut self,now:u64,a:u32,sid:u16,ppid:u32,d:Bytes,o:&mut Out);fn close(&mut self,now:u64,a:u32,o:&mut Out);}
fn hex(s:&str)->Bytes{(0..s.len()/2).map(|i|u8::from_str_radix(&s[2*i..2*i+2],16).unwrap()).collect::<Vec<_>>().into()}
fn main(){
 let v:Vec<String>=std::env::args().collect();let mut it=include_str!("../../ngap.hex").split_whitespace();let(req,resp)=(hex(it.next().unwrap()),hex(it.next().unwrap()));
 if v[1]=="raw"{unsafe{let h=[0x20080522u32,0];let d=[1u32<<13,1<<13,0,0,0,0];println!("raise NET_RAW: {}",libc::syscall(libc::SYS_capset,h.as_ptr(),d.as_ptr())==0);}for l in std::fs::read_to_string("/proc/self/status").unwrap().lines().filter(|l|l.starts_with("CapEff")||l.starts_with("Uid")){println!("{l}")}println!("raw socket: {}",raw::Raw::open().map(|_|"ok".into()).unwrap_or_else(|e|e.to_string()));return}
 if v[1]=="caps"{let s=std::fs::read_to_string("/proc/self/status").unwrap();for l in s.lines().filter(|l|l.starts_with("CapEff")||l.starts_with("Uid")||l.starts_with("NoNew")){println!("{l}")}
  println!("kernel sctp socket: {}",unsafe{if libc::socket(2,1,132)<0{std::io::Error::last_os_error().to_string()}else{"available".into()}});println!("raw socket: {}",raw::Raw::open().map(|_|"ok".into()).unwrap_or_else(|e|e.to_string()));return}
 let client=v[2]=="client";let ads=|s:&str|s.split(',').map(|x|x.parse().unwrap()).collect::<Vec<Ipv4Addr>>();let(la,ra)=(ads(&v[3]),ads(&v[4]));let port:u16=v[5].parse().unwrap();
 let n:u64=v.get(6).map_or(0,|x|x.parse().unwrap());let size:usize=v.get(7).map_or(100,|x|x.parse().unwrap());let gap:u64=v.get(8).map_or(0,|x|x.parse().unwrap());
 let r=raw::Raw::open().unwrap_or_else(|e|{println!("FAIL raw socket: {e}");std::process::exit(2)});let t0=Instant::now();let now=||t0.elapsed().as_micros() as u64;let mut o=Out::default();
 let mut e:Box<dyn Engine>=match &*v[1]{"sctp-proto"=>Box::new(sp::Sp::new(client,ra[0],port,&mut o)),"dcsctp"=>Box::new(dc::Dc::new(client,ra[0],port,&mut o)),"mini"=>Box::new(mini::Mini::new(client,la.clone(),ra.clone(),port,&mut o)),_=>panic!()};
 println!("user-space {} {}",v[1],v[2]);let mut buf=vec![0u8;70000];let pat:Vec<u8>=(0..size).map(|i|(i*31+7) as u8).collect();
 let(mut sent,mut got,mut last,mut worst,mut begin,mut nextsend,mut cnt)=(0u64,0u64,0u64,0u64,0u64,u64::MAX,0u64);let win=if gap>0{1}else{16};let mut up=None;let mut lasttick=0;
 loop{
  while let Some((s,d,h,l))=r.recv(&mut buf){if u16::from_be_bytes([buf[h+2],buf[h+3]])==if client{cp()}else{port}{e.input(now(),s,d,Bytes::copy_from_slice(&buf[h..l]),&mut o);}}
  let t=now();if e.next().is_some_and(|x|x<=t){e.timeout(t,&mut o)}
  while let Some(x)=o.ev.pop_front(){match x{
   Ev::Up(a)=>{println!("{:.1} ms: association up",now() as f64/1e3);if client{up=Some(a);e.send(now(),a,0,60,req.clone(),&mut o)}}
   Ev::Down(a,why)=>{println!("association {a} down after {cnt} messages: {why}");if client{if got<n{println!("FAIL")};return}}
   Ev::Msg{a,sid,ppid,data}=>{cnt+=1;if ppid!=60&&cnt<3{println!("note: ppid reported as {ppid}")}
    if client{if data==resp{println!("got NGSetupResponse intact, ppid {ppid}");begin=now();nextsend=begin}else{if data.len()!=size||data[1..]!=pat[1..]{println!("FAIL corrupt {}",data.len());return}got+=1;if gap>0{worst=worst.max(now()-last);nextsend=now()+gap*1000}
      if got==n{println!("OK {n} echoes of {size} bytes in {:.2} s, worst round trip {} ms",(now()-begin) as f64/1e6,worst/1000);e.close(now(),a,&mut o)}}}
    else if data==req{println!("got NGSetupRequest intact on stream {sid}, ppid {ppid}");e.send(now(),a,sid,60,resp.clone(),&mut o)}else{e.send(now(),a,sid,ppid,data,&mut o)}}}}
  if let Some(a)=up{while sent<n&&sent-got<win&&now()>=nextsend{let mut p=pat.clone();p[0]=sent as u8;last=now();e.send(last,a,(1+sent%7) as u16,60,p.into(),&mut o);sent+=1;}}
  let empty=o.ev.is_empty();while let Some((s,d,b))=o.tx.pop_front(){if let Err(x)=r.send(s,d,&b){let t=now();if t-lasttick>1_000_000{lasttick=t;println!("send to {d}: {x}")}}}
  if empty{let t=now();let mut w=e.next().map_or(1000,|x|x.saturating_sub(t)/1000+1).min(1000);if nextsend!=u64::MAX&&nextsend>t&&sent<n{w=w.min((nextsend-t)/1000+1)}r.wait(w as i32)}
 }}
fn cp()->u16{static P:std::sync::OnceLock<u16>=std::sync::OnceLock::new();*P.get_or_init(||20000+(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis()%10000) as u16)}
