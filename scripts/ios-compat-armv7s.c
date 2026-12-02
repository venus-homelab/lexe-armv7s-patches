/* ios-compat-armv7s.c — armv7s link-time stubs for lexe
 *
 * Reduced variant of the ios-armv7-builder compat source:
 * curses-dependent stubs (setupterm, tigetflag, tigetnum, tigetstr, tputs,
 * cur_term) are dropped because the device ncurses headers are unavailable
 * in this checkout and the devhdr copy conflicts with the stub prototypes.
 * Everything lexe needs (utimensat, futimens, recvmmsg, sendmmsg, ...) stays.
 */
#include <sys/socket.h>
#include <time.h>
#include <errno.h>
#include <math.h>
#include <utime.h>
#include <sys/time.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

ssize_t recvmmsg(int fd, void *msgvec, unsigned int vlen,
                 int flags, void *timeout)
{
    (void)fd; (void)msgvec; (void)vlen; (void)flags; (void)timeout;
    errno = ENOSYS;
    return -1;
}

ssize_t sendmmsg(int fd, const void *msgvec, unsigned int vlen,
                 int flags)
{
    (void)fd; (void)msgvec; (void)vlen; (void)flags;
    errno = ENOSYS;
    return -1;
}

int utimensat(int dirfd, const char *path, const struct timespec times[2],
              int flags)
{
    struct timeval tv[2];
    (void)dirfd; (void)flags;
    if (times == NULL) {
        tv[0].tv_sec = 0; tv[0].tv_usec = 0;
        tv[1] = tv[0];
    } else {
        tv[0].tv_sec = times[0].tv_sec; tv[0].tv_usec = times[0].tv_nsec / 1000;
        tv[1].tv_sec = times[1].tv_sec; tv[1].tv_usec = times[1].tv_nsec / 1000;
    }
    return utimes(path, tv);
}

int futimens(int fd, const struct timespec times[2])
{
    struct timeval tv[2];
    if (times == NULL) {
        tv[0].tv_sec = 0; tv[0].tv_usec = 0;
        tv[1] = tv[0];
    } else {
        tv[0].tv_sec = times[0].tv_sec; tv[0].tv_usec = times[0].tv_nsec / 1000;
        tv[1].tv_sec = times[1].tv_sec; tv[1].tv_usec = times[1].tv_nsec / 1000;
    }
    return futimes(fd, tv);
}

int pipe2(int *fds, int flags)
{
    (void)fds; (void)flags;
    errno = ENOSYS;
    return -1;
}

int sysinfo(void *info)
{
    (void)info;
    errno = ENOSYS;
    return -1;
}

void *mremap(void *old_address, size_t old_size, size_t new_size, int flags,
             void *new_address)
{
    (void)old_address; (void)old_size; (void)new_size; (void)flags; (void)new_address;
    errno = ENOSYS;
    return (void *)-1;
}

int _NSGetExecutablePath(char *buf, uint32_t *buflen);