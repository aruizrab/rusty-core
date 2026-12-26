// Runs a program as a normal user, as a container does. scripts/check-sctp.sh puts it into
// a virtual machine.
//
// user mark FILE
//   Does what "setcap cap_net_raw+p FILE" does.
// user tun NAME
//   Does what "ip tuntap add NAME mode tun user 1000" does.
// user with|without PROGRAM ARGUMENT...
//   Runs the program where the capability NET_RAW is allowed, or not.
#include <err.h>
#include <fcntl.h>
#include <linux/capability.h>
#include <linux/if.h>
#include <linux/if_tun.h>
#include <string.h>
#include <sys/ioctl.h>
#include <sys/prctl.h>
#include <sys/xattr.h>
#include <unistd.h>

int main(int count, char **arguments) {
  if (count < 3) errx(1, "see the source for how to use this");
  if (!strcmp(arguments[1], "mark")) {
    struct vfs_cap_data data = {.magic_etc = VFS_CAP_REVISION_2,
                                .data[0].permitted = 1 << CAP_NET_RAW};
    if (setxattr(arguments[2], "security.capability", &data, sizeof data, 0)) err(1, "mark");
    return 0;
  }
  if (!strcmp(arguments[1], "tun")) {
    struct ifreq device = {.ifr_flags = IFF_TUN | IFF_NO_PI};
    strncpy(device.ifr_name, arguments[2], IFNAMSIZ - 1);
    int tun = open("/dev/net/tun", O_RDWR);
    if (tun < 0 || ioctl(tun, TUNSETIFF, &device) || ioctl(tun, TUNSETOWNER, 1000) ||
        ioctl(tun, TUNSETPERSIST, 1))
      err(1, "tun");
    return 0;
  }
  if (!strcmp(arguments[1], "without") && prctl(PR_CAPBSET_DROP, CAP_NET_RAW)) err(1, "drop");
  if (setgid(1000) || setuid(1000)) err(1, "user");
  execv(arguments[2], arguments + 2);
  err(1, "%s", arguments[2]);
}
