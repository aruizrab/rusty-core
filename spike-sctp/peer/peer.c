#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <errno.h>
#include <time.h>
#include <arpa/inet.h>
#include <netinet/in.h>
#include <sys/socket.h>
#include <linux/sctp.h>
static double now(){struct timespec t;clock_gettime(CLOCK_MONOTONIC,&t);return t.tv_sec+t.tv_nsec/1e9;}
static int addrs(char*s,int port,struct sockaddr_in*a){int n=0;for(char*p=strtok(s,",");p;p=strtok(0,",")){a[n]=(struct sockaddr_in){.sin_family=AF_INET,.sin_port=htons(port)};inet_pton(AF_INET,p,&a[n].sin_addr);n++;}return n;}
static void die(const char*m){printf("FAIL %s: %s\n",m,strerror(errno));exit(1);}
static int snd(int fd,int sid,unsigned ppid,const void*b,size_t n){char c[CMSG_SPACE(sizeof(struct sctp_sndinfo))]={0};struct iovec v={(void*)b,n};struct msghdr m={.msg_iov=&v,.msg_iovlen=1,.msg_control=c,.msg_controllen=sizeof c};struct cmsghdr*h=CMSG_FIRSTHDR(&m);h->cmsg_level=IPPROTO_SCTP;h->cmsg_type=SCTP_SNDINFO;h->cmsg_len=CMSG_LEN(sizeof(struct sctp_sndinfo));struct sctp_sndinfo*i=(void*)CMSG_DATA(h);i->snd_sid=sid;i->snd_ppid=htonl(ppid);return sendmsg(fd,&m,MSG_NOSIGNAL);}
static int rcv(int fd,int*sid,unsigned*ppid,char*b,size_t cap){size_t n=0;for(;;){char c[256];struct iovec v={b+n,cap-n};struct msghdr m={.msg_iov=&v,.msg_iovlen=1,.msg_control=c,.msg_controllen=sizeof c};int r=recvmsg(fd,&m,0);if(r<=0)return r;for(struct cmsghdr*h=CMSG_FIRSTHDR(&m);h;h=CMSG_NXTHDR(&m,h))if(h->cmsg_type==SCTP_RCVINFO){struct sctp_rcvinfo*i=(void*)CMSG_DATA(h);*sid=i->rcv_sid;*ppid=ntohl(i->rcv_ppid);}n+=r;if(m.msg_flags&MSG_EOR)return n;}}
static int hex(const char*s,char*o){int n=strlen(s)/2;for(int i=0;i<n;i++){unsigned x;sscanf(s+2*i,"%2x",&x);o[i]=x;}return n;}
static char buf[1<<20],pat[1<<20],req[512],resp[512];
int main(int c,char**v){setvbuf(stdout,0,_IOLBF,0);int nq=hex(REQ,req),np=hex(RESP,resp),one=1;struct sockaddr_in a[8],r[8];
 int fd=socket(AF_INET,SOCK_STREAM,IPPROTO_SCTP);if(fd<0)die("socket");setsockopt(fd,SOL_SOCKET,SO_REUSEADDR,&one,4);setsockopt(fd,IPPROTO_SCTP,SCTP_RECVRCVINFO,&one,4);setsockopt(fd,IPPROTO_SCTP,SCTP_NODELAY,&one,4);
 struct sctp_initmsg im={.sinit_num_ostreams=8,.sinit_max_instreams=8};setsockopt(fd,IPPROTO_SCTP,SCTP_INITMSG,&im,sizeof im);
 if(!strcmp(v[1],"server")){int n=addrs(v[2],atoi(v[3]),a);if(setsockopt(fd,IPPROTO_SCTP,SCTP_SOCKOPT_BINDX_ADD,a,n*sizeof*a))die("bindx");listen(fd,5);puts("kernel listening");
  for(;;){int s=accept(fd,0,0);if(s<0)die("accept");if(fork()){close(s);continue;}puts("kernel accepted");long k=0;int sid=0,l;unsigned pp=0;while((l=rcv(s,&sid,&pp,buf,sizeof buf))>0){k++;if(pp!=60)printf("bad ppid %u\n",pp);if(l==nq&&!memcmp(buf,req,nq)){puts("kernel got NGSetupRequest intact");snd(s,sid,60,resp,np);}else snd(s,sid,pp,buf,l);}printf("kernel assoc ended msgs=%ld %s\n",k,l<0?strerror(errno):"graceful");exit(0);}}
 /* client LADDRS RADDRS PORT N SIZE GAPMS */
 int n=addrs(v[2],0,a),m=addrs(v[3],atoi(v[4]),r);long N=atol(v[5]);int size=atoi(v[6]),gap=atoi(v[7]);
 if(setsockopt(fd,IPPROTO_SCTP,SCTP_SOCKOPT_BINDX_ADD,a,1*sizeof*a))die("bindx");
 if(n>1){/* later addresses need the assigned port */socklen_t z=sizeof a[0];struct sockaddr_in q;getsockname(fd,(void*)&q,&z);for(int i=1;i<n;i++){a[i].sin_port=q.sin_port;if(setsockopt(fd,IPPROTO_SCTP,SCTP_SOCKOPT_BINDX_ADD,a+i,sizeof*a))die("bindx2");}}
 double t0=now();if(setsockopt(fd,IPPROTO_SCTP,SCTP_SOCKOPT_CONNECTX,r,m*sizeof*r)<0)die("connectx");
 printf("kernel connected %.1f ms\n",(now()-t0)*1e3);int sid;unsigned pp;
 snd(fd,0,60,req,nq);int l=rcv(fd,&sid,&pp,buf,sizeof buf);if(l!=np||memcmp(buf,resp,np)||pp!=60){printf("FAIL NGSetupResponse len=%d %s\n",l,l<0?strerror(errno):"");return 1;}
 puts("kernel got NGSetupResponse intact, ppid 60");
 for(int i=0;i<size;i++)pat[i]=i*31+7;double mx=0;t0=now();
 long win=gap?1:16,sent=0,got=0;double st=now();while(got<N){while(sent<N&&sent-got<win){pat[0]=sent;st=now();if(snd(fd,1+sent%7,60,pat,size)<0)die("send");sent++;}
  l=rcv(fd,&sid,&pp,buf,sizeof buf);if(l<=0){printf("FAIL after %ld: %s\n",got,l<0?strerror(errno):"closed");return 1;}if(l!=size||memcmp(buf+1,pat+1,size-1)){printf("FAIL corrupt len=%d\n",l);return 1;}got++;double d=now()-st;if(gap&&d>mx)mx=d;if(gap)usleep(gap*1000);}
 printf("OK %ld echoes of %d bytes in %.2f s, worst round trip %.0f ms\n",N,size,now()-t0,mx*1e3);
 shutdown(fd,SHUT_WR);l=rcv(fd,&sid,&pp,buf,sizeof buf);printf("shutdown: %s\n",l==0?"graceful":strerror(errno));return 0;}
