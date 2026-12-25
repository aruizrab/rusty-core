// Runs a program as a normal user, as a container does. scripts/check-sctp.sh puts it into
// a virtual machine.
//
// user mark FILE
//   Does what "setcap cap_net_raw+p FILE" does.
// user with|without PROGRAM ARGUMENT...
//   Runs the program where the capability NET_RAW is allowed, or not.
#include <err.h>
#include <linux/capability.h>
#include <string.h>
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
  if (!strcmp(arguments[1], "without") && prctl(PR_CAPBSET_DROP, CAP_NET_RAW)) err(1, "drop");
  if (setgid(1000) || setuid(1000)) err(1, "user");
  execv(arguments[2], arguments + 2);
  err(1, "%s", arguments[2]);
}
