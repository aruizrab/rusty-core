use std::{io,mem,net::Ipv4Addr};
pub struct Raw(pub i32);
fn lost()->bool{use std::sync::atomic::*;static R:AtomicU32=AtomicU32::new(12345);static L:std::sync::OnceLock<u32>=std::sync::OnceLock::new();let l=*L.get_or_init(||std::env::var("LOSS").ok().and_then(|x|x.parse().ok()).unwrap_or(0));let r=R.load(Ordering::Relaxed).wrapping_mul(1664525).wrapping_add(1013904223);R.store(r,Ordering::Relaxed);(r>>16)%100<l}
fn sa(a:Ipv4Addr)->libc::sockaddr_in{let mut s:libc::sockaddr_in=unsafe{mem::zeroed()};s.sin_family=2;s.sin_addr.s_addr=u32::from(a).to_be();s}
impl Raw{
 pub fn open()->io::Result<Raw>{unsafe{let fd=libc::socket(libc::AF_INET,libc::SOCK_RAW|libc::SOCK_NONBLOCK,132);if fd<0{return Err(io::Error::last_os_error())}
  let big:i32=4<<20;libc::setsockopt(fd,libc::SOL_SOCKET,libc::SO_RCVBUF,&big as *const _ as _,4);Ok(Raw(fd))}}
 pub fn send(&self,src:Option<Ipv4Addr>,dst:Ipv4Addr,b:&[u8])->io::Result<()>{if lost(){return Ok(())}unsafe{let mut to=sa(dst);let mut iov=libc::iovec{iov_base:b.as_ptr() as _,iov_len:b.len()};
  let mut c=[0u64;8];let mut m:libc::msghdr=mem::zeroed();m.msg_name=&mut to as *mut _ as _;m.msg_namelen=16;m.msg_iov=&mut iov;m.msg_iovlen=1;
  if let Some(s)=src{m.msg_control=c.as_mut_ptr() as _;m.msg_controllen=libc::CMSG_SPACE(12) as _;let h=libc::CMSG_FIRSTHDR(&m);(*h).cmsg_level=libc::IPPROTO_IP;(*h).cmsg_type=libc::IP_PKTINFO;(*h).cmsg_len=libc::CMSG_LEN(12) as _;
   let mut p:libc::in_pktinfo=mem::zeroed();p.ipi_spec_dst.s_addr=u32::from(s).to_be();std::ptr::copy_nonoverlapping(&p as *const _ as *const u8,libc::CMSG_DATA(h),12);}
  if libc::sendmsg(self.0,&m,0)<0{return Err(io::Error::last_os_error())}Ok(())}}
 pub fn recv(&self,b:&mut [u8])->Option<(Ipv4Addr,Ipv4Addr,usize,usize)>{let n=unsafe{libc::recv(self.0,b.as_mut_ptr() as _,b.len(),0)};if n<32{return None}if lost(){return self.recv(b)}let n=n as usize;let h=((b[0]&15)*4) as usize;
  Some((Ipv4Addr::new(b[12],b[13],b[14],b[15]),Ipv4Addr::new(b[16],b[17],b[18],b[19]),h,n))}
 pub fn wait(&self,ms:i32){let mut p=libc::pollfd{fd:self.0,events:1,revents:0};unsafe{libc::poll(&mut p,1,ms);}}
}
