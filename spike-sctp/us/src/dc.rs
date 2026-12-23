use crate::*;use dcsctp::api::*;use std::time::Duration;
/// One dcSCTP socket. Replies go to whichever address the peer last used, because dcSCTP knows no addresses.
pub struct Dc{s:Box<dyn DcSctpSocket>,peer:Ipv4Addr,mine:Option<Ipv4Addr>,client:bool,port:u16,up:bool}
fn t(n:u64)->SocketTime{SocketTime::zero()+Duration::from_micros(n)}
fn mk(client:bool,port:u16,rp:u16)->Box<dyn DcSctpSocket>{dcsctp::new_socket("n2",&Options{local_port:if client{cp()}else{port},remote_port:rp,announced_maximum_incoming_streams:8,announced_maximum_outgoing_streams:8,..Default::default()})}
impl Dc{pub fn new(client:bool,r:Ipv4Addr,port:u16,o:&mut Out)->Dc{let mut d=Dc{s:mk(client,port,if client{port}else{0}),peer:r,mine:None,client,port,up:false};if client{d.s.connect();d.pump(o)}d}
 fn pump(&mut self,o:&mut Out){while let Some(e)=self.s.poll_event(){match e{SocketEvent::SendPacket(b)=>o.tx.push_back((self.mine,self.peer,b)),SocketEvent::OnConnected()=>{self.up=true;o.ev.push_back(Ev::Up(0))}SocketEvent::OnClosed()=>{self.up=false;o.ev.push_back(Ev::Down(0,"closed".into()))}SocketEvent::OnAborted(k,s)=>{self.up=false;o.ev.push_back(Ev::Down(0,format!("{k:?} {s}")))}SocketEvent::OnError(k,s)=>println!("error {k:?} {s}"),SocketEvent::OnConnectionRestarted()=>println!("peer restarted"),_=>{}}}
  while let Some(m)=self.s.get_next_message(){o.ev.push_back(Ev::Msg{a:0,sid:m.stream_id.0,ppid:m.ppid.0,data:m.payload})}}}
impl Engine for Dc{
 fn input(&mut self,now:u64,src:Ipv4Addr,dst:Ipv4Addr,b:Bytes,o:&mut Out){self.peer=src;self.mine=Some(dst);if !self.client&&!self.up&&b.len()>12&&b[12]==1{self.s=mk(false,self.port,u16::from_be_bytes([b[0],b[1]]));}self.s.advance_time(t(now));self.s.handle_input(b);self.pump(o)}
 fn timeout(&mut self,now:u64,o:&mut Out){self.s.advance_time(t(now));self.pump(o)}
 fn next(&self)->Option<u64>{let x=self.s.poll_timeout();(x!=SocketTime::infinite_future()).then(||(x-SocketTime::zero()).as_micros() as u64)}
 fn send(&mut self,now:u64,_:u32,sid:u16,ppid:u32,d:Bytes,o:&mut Out){self.s.advance_time(t(now));if let Err(e)=self.s.send(Message::new(StreamId(sid),PpId(ppid),d),&SendOptions::default()){println!("send: {e}")}self.pump(o)}
 fn close(&mut self,now:u64,_:u32,o:&mut Out){self.s.advance_time(t(now));self.s.shutdown();self.pump(o)}}
