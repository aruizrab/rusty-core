// A peer that uses the SCTP of the Linux kernel. scripts/check-sctp.sh puts it into a
// virtual machine.
//
// peer listen PORT ADDRESS...
//   Returns every message to its sender.
// peer connect PORT ADDRESS... to PORT ADDRESS... send COUNT LONGEST close|abort|stay
//   Sends that many messages of up to LONGEST octets, and checks that each one comes back.
//
// Prints a line for whatever happens. Killing it ends its associations without a goodbye
// to anyone but the kernel, which sends ABORT.
#include <arpa/inet.h>
#include <err.h>
#include <linux/sctp.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <unistd.h>

enum { NGAP = 60, LONGEST = 1 << 20 };

struct list {
  int length;
  char octets[8 * sizeof(struct sockaddr_in6)];
};

static unsigned char buffer[LONGEST];
static int is_v6;

static void add(struct list *list, const char *text, int port) {
  struct sockaddr_in v4 = {.sin_family = AF_INET, .sin_port = htons(port)};
  struct sockaddr_in6 v6 = {.sin6_family = AF_INET6, .sin6_port = htons(port)};
  const void *address = &v4;
  int length = sizeof v4;
  if (strchr(text, ':')) {
    address = &v6;
    length = sizeof v6;
    is_v6 = 1;
  }
  if (inet_pton(is_v6 ? AF_INET6 : AF_INET, text,
                is_v6 ? (void *)&v6.sin6_addr : (void *)&v4.sin_addr) != 1)
    errx(1, "not an address: %s", text);
  if (list->length + length > (int)sizeof list->octets) errx(1, "too many addresses");
  memcpy(list->octets + list->length, address, length);
  list->length += length;
}

static void set(int fd, int level, int name, const void *value, socklen_t length) {
  if (setsockopt(fd, level, name, value, length)) err(1, "option %d", name);
}

static int open_socket(const struct list *own) {
  int fd = socket(is_v6 ? AF_INET6 : AF_INET, SOCK_SEQPACKET, IPPROTO_SCTP);
  if (fd < 0) err(1, "socket");
  int size = 4 * LONGEST;
  set(fd, SOL_SOCKET, SO_RCVBUFFORCE, &size, sizeof size);
  set(fd, SOL_SOCKET, SO_SNDBUFFORCE, &size, sizeof size);
  // ABORT when the program ends, so that the next one can have the port.
  struct linger linger = {.l_onoff = 1};
  set(fd, SOL_SOCKET, SO_LINGER, &linger, sizeof linger);
  struct sctp_event_subscribe events = {
      .sctp_data_io_event = 1, .sctp_association_event = 1, .sctp_address_event = 1};
  set(fd, IPPROTO_SCTP, SCTP_EVENTS, &events, sizeof events);
  set(fd, IPPROTO_SCTP, SCTP_SOCKOPT_BINDX_ADD, own->octets, own->length);
  return fd;
}

static void send_message(int fd, const struct sctp_sndrcvinfo *info, size_t length) {
  char control[CMSG_SPACE(sizeof *info)] = {0};
  struct iovec part = {.iov_base = buffer, .iov_len = length};
  struct msghdr message = {.msg_iov = &part,
                           .msg_iovlen = 1,
                           .msg_control = control,
                           .msg_controllen = sizeof control};
  struct cmsghdr *header = CMSG_FIRSTHDR(&message);
  header->cmsg_level = IPPROTO_SCTP;
  header->cmsg_type = SCTP_SNDRCV;
  header->cmsg_len = CMSG_LEN(sizeof *info);
  memcpy(CMSG_DATA(header), info, sizeof *info);
  if (sendmsg(fd, &message, 0) < 0) err(1, "send");
}

static void print_event(const union sctp_notification *event) {
  static const char *const changes[] = {"up", "lost", "restarted", "finished", "refused"};
  static const char *const states[] = {"available",    "unreachable",       "removed",
                                       "added", "made primary", "confirmed"};
  if (event->sn_header.sn_type == SCTP_ASSOC_CHANGE) {
    printf("association %s\n", changes[event->sn_assoc_change.sac_state]);
  } else if (event->sn_header.sn_type == SCTP_PEER_ADDR_CHANGE) {
    const struct sctp_paddr_change *change = &event->sn_paddr_change;
    const struct sockaddr *address = (const struct sockaddr *)&change->spc_aaddr;
    char text[INET6_ADDRSTRLEN];
    inet_ntop(address->sa_family,
              address->sa_family == AF_INET
                  ? (const void *)&((const struct sockaddr_in *)address)->sin_addr
                  : (const void *)&((const struct sockaddr_in6 *)address)->sin6_addr,
              text, sizeof text);
    printf("path %s %s\n", text, states[change->spc_state]);
  }
}

// Reads the next message into the buffer, or prints an event and returns its type as a
// negative number.
static int next(int fd, struct sctp_sndrcvinfo *info, int *change) {
  size_t length = 0;
  for (;;) {
    char control[256];
    struct iovec part = {.iov_base = buffer + length, .iov_len = sizeof buffer - length};
    struct msghdr message = {.msg_iov = &part,
                             .msg_iovlen = 1,
                             .msg_control = control,
                             .msg_controllen = sizeof control};
    ssize_t got = recvmsg(fd, &message, 0);
    if (got < 0) err(1, "receive");
    length += got;
    if (!(message.msg_flags & MSG_EOR)) {
      if (length == sizeof buffer) errx(1, "too long");
      continue;
    }
    if (message.msg_flags & MSG_NOTIFICATION) {
      const union sctp_notification *event = (const void *)buffer;
      print_event(event);
      *change = event->sn_header.sn_type == SCTP_ASSOC_CHANGE
                    ? event->sn_assoc_change.sac_state
                    : -1;
      if (*change == SCTP_COMM_UP) info->sinfo_assoc_id = event->sn_assoc_change.sac_assoc_id;
      return -1;
    }
    struct cmsghdr *header = CMSG_FIRSTHDR(&message);
    if (!header) errx(1, "a message without its stream");
    memcpy(info, CMSG_DATA(header), sizeof *info);
    return length;
  }
}

static void echo(int fd) {
  for (;;) {
    struct sctp_sndrcvinfo info;
    int change;
    int length = next(fd, &info, &change);
    if (length < 0) continue;
    struct sctp_sndrcvinfo answer = {.sinfo_stream = info.sinfo_stream,
                                     .sinfo_ppid = info.sinfo_ppid,
                                     .sinfo_flags = info.sinfo_flags & SCTP_UNORDERED,
                                     .sinfo_assoc_id = info.sinfo_assoc_id};
    send_message(fd, &answer, length);
  }
}

// Fills the buffer with message i, and returns its length.
static int fill(int i, int longest) {
  int length = 4 + (i * 7919) % (longest - 3);
  for (int at = 0; at < length; at++) buffer[at] = i + at / 7;
  memcpy(buffer, &i, sizeof i);
  return length;
}

static void check(int count, int longest, int length, const struct sctp_sndrcvinfo *info) {
  static unsigned char got[LONGEST];
  static int last[8];
  int i;
  memcpy(got, buffer, length);
  memcpy(&i, got, sizeof i);
  if (i < 0 || i >= count || fill(i, longest) != length || memcmp(got, buffer, length))
    errx(1, "a message has changed");
  if (info->sinfo_stream != i % 8 || ntohl(info->sinfo_ppid) != NGAP)
    errx(1, "wrong stream or protocol");
  if (i < last[i % 8]) errx(1, "wrong order");
  last[i % 8] = i + 1;
}

int main(int count, char **arguments) {
  setvbuf(stdout, NULL, _IOLBF, 0);
  dup2(STDOUT_FILENO, STDERR_FILENO);
  if (count < 4) errx(1, "see the source for how to use this");
  struct list own = {0}, peer = {0};
  int at = 3;
  for (; at < count && strcmp(arguments[at], "to"); at++)
    add(&own, arguments[at], atoi(arguments[2]));
  if (!strcmp(arguments[1], "listen")) {
    int fd = open_socket(&own);
    if (listen(fd, 5)) err(1, "listen");
    puts("listening");
    echo(fd);
  }
  int port = atoi(arguments[++at]);
  for (at++; strcmp(arguments[at], "send"); at++) add(&peer, arguments[at], port);
  int messages = atoi(arguments[at + 1]);
  int longest = atoi(arguments[at + 2]);
  const char *end = arguments[at + 3];

  int fd = open_socket(&own);
  // Returns the number of the association.
  if (setsockopt(fd, IPPROTO_SCTP, SCTP_SOCKOPT_CONNECTX, peer.octets, peer.length) < 0)
    err(1, "connect");
  struct sctp_sndrcvinfo info = {0};
  int change;
  while (next(fd, &info, &change) >= 0 || change != SCTP_COMM_UP)
    if (change == SCTP_CANT_STR_ASSOC) return 1;
  struct sctp_sndrcvinfo out = {.sinfo_ppid = htonl(NGAP),
                                .sinfo_assoc_id = info.sinfo_assoc_id};
  // Everything goes out first. The peer has to be able to keep the answers.
  for (int i = 0; i < messages; i++) {
    out.sinfo_stream = i % 8;
    send_message(fd, &out, fill(i, longest));
  }
  for (int i = 0; i < messages;) {
    int length = next(fd, &info, &change);
    if (length < 0) {
      if (change == SCTP_COMM_LOST) return 1;
      continue;
    }
    check(messages, longest, length, &info);
    i++;
  }
  printf("all %d came back\n", messages);
  if (!strcmp(end, "stay")) echo(fd);
  out.sinfo_flags = strcmp(end, "abort") ? SCTP_EOF : SCTP_ABORT;
  send_message(fd, &out, 0);
  while (next(fd, &info, &change) >= 0 ||
         (change != SCTP_SHUTDOWN_COMP && change != SCTP_COMM_LOST)) {
  }
  puts("done");
}
