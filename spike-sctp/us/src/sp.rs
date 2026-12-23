use crate::*;use sctp_proto::*;use std::{sync::Arc,time::Duration,net::SocketAddr,collections::BTreeMap};
pub struct Sp{e:Endpoint,a:BTreeMap<u32,(AssociationHandle,Association)>,base:Instant}
impl Sp{pub fn new(client:bool,r:Ipv4Addr,port:u16,o:&mut Out)->Sp{let base=Instant::now();let tc=|l,p|Arc::new(TransportConfig::default().with_local_port(l).with_remote_port(p).with_max_num_inbound_streams(8).with_max_num_outbound_streams(8));
  let mut sc=ServerConfig::new();sc.transport=tc(port,1);let mut s=Sp{e:Endpoint::new(Arc::new(EndpointConfig::new()),Some(Arc::new(sc))),a:BTreeMap::new(),base};
  if client{let mut c=ClientConfig::new();c.transport=tc(cp(),port);let(h,a)=s.e.connect(base,c,SocketAddr::from((r,port))).unwrap();s.a.insert(h.0 as u32,(h,a));s.pump(0,o)}s}
 fn pump(&mut self,now:u64,o:&mut Out){let t=self.base+Duration::from_micros(now);let mut dead=vec![];for(id,(h,a)) in &mut self.a{
   while let Some(e)=a.poll(){match e{Event::Connected=>o.ev.push_back(Ev::Up(*id)),Event::HandshakeFailed{reason}|Event::AssociationLost{reason}=>o.ev.push_back(Ev::Down(*id,format!("{reason:?}"))),
     Event::Stream(StreamEvent::Readable{id:sid})=>{while let Ok(Some(c))=a.stream(sid).and_then(|mut s|s.read_sctp()){let mut b=vec![0;c.len()];c.read(&mut b).unwrap();o.ev.push_back(Ev::Msg{a:*id,sid,ppid:c.ppi as u32,data:b.into()})}}_=>{}}}
   while let Some(x)=a.poll_transmit(t){if let (Payload::RawEncode(v),SocketAddr::V4(d))=(x.payload,x.remote){for b in v{o.tx.push_back((None,*d.ip(),b))}}}
   while let Some(ev)=a.poll_endpoint_event(){self.e.handle_event(*h,ev);dead.push(*id)}}for d in dead{self.a.remove(&d);}}}
impl Engine for Sp{
 fn input(&mut self,now:u64,src:Ipv4Addr,dst:Ipv4Addr,b:Bytes,o:&mut Out){let p=u16::from_be_bytes([b[0],b[1]]);let t=self.base+Duration::from_micros(now);
  match self.e.handle(t,(src,p).into(),Some(dst.into()),None,b){Some((h,DatagramEvent::NewAssociation(a)))=>{self.a.insert(h.0 as u32,(h,a));}Some((h,DatagramEvent::AssociationEvent(v)))=>{if let Some(a)=self.a.get_mut(&(h.0 as u32)){a.1.handle_event(v)}}None=>{}}self.pump(now,o)}
 fn timeout(&mut self,now:u64,o:&mut Out){let t=self.base+Duration::from_micros(now);for a in self.a.values_mut(){a.1.handle_timeout(t)}self.pump(now,o)}
 fn next(&self)->Option<u64>{self.a.values().filter_map(|a|a.1.poll_timeout()).min().map(|t|t.saturating_duration_since(self.base).as_micros() as u64)}
 fn send(&mut self,now:u64,a:u32,sid:u16,_:u32,d:Bytes,o:&mut Out){let x=PayloadProtocolIdentifier::from(60);if let Some(a)=self.a.get_mut(&a){if a.1.stream(sid).is_err(){a.1.open_stream(sid,x).unwrap();}if let Err(e)=a.1.stream(sid).unwrap().write_sctp(&d,x){println!("write: {e}")}}self.pump(now,o)}
 fn close(&mut self,now:u64,a:u32,o:&mut Out){if let Some(a)=self.a.get_mut(&a){let _=a.1.shutdown();}self.pump(now,o)}}
