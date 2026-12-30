#include <arpa/inet.h>
#include <libproc.h>
#include <stdbool.h>
#include <string.h>
#include <unistd.h>

// Keep the kernel's socket_fdinfo union and its ABI in the macOS SDK.
struct endpoint_pair {
    uint64_t generation;
    uint8_t local[16];
    uint8_t remote[16];
    uint16_t local_port;
    uint16_t remote_port;
};

bool fastway_endpoints(int pid, int fd, bool udp, bool ipv4, struct endpoint_pair *out) {
    struct socket_fdinfo info;
    if (proc_pidfdinfo(pid, fd, PROC_PIDFDSOCKETINFO, &info, sizeof info) != sizeof info)
        return false;
    const struct socket_info *socket = &info.psi;
    if (socket->soi_protocol != (udp ? IPPROTO_UDP : IPPROTO_TCP) ||
        socket->soi_kind != (udp ? SOCKINFO_IN : SOCKINFO_TCP))
        return false;
    const struct in_sockinfo *pair = udp ? &socket->soi_proto.pri_in : &socket->soi_proto.pri_tcp.tcpsi_ini;
    if (!(pair->insi_vflag & (ipv4 ? INI_IPV4 : INI_IPV6))) return false;
    out->generation = pair->insi_gencnt;
    out->local_port = ntohs(pair->insi_lport);
    out->remote_port = ntohs(pair->insi_fport);
    memcpy(out->local, &pair->insi_laddr.ina_6, 16);
    memcpy(out->remote, &pair->insi_faddr.ina_6, 16);
    return true;
}

int fastway_user_pids(int *pids, int count) {
    return proc_listpids(PROC_UID_ONLY, geteuid(), pids, count * sizeof(int)) / (int)sizeof(int);
}

int fastway_socket_fds(int pid, int *fds, int count) {
    struct proc_fdinfo list[8192];
    int len = proc_pidinfo(pid, PROC_PIDLISTFDS, 0, list, sizeof list);
    if (len >= (int)sizeof list) return -1;
    int found = 0;
    for (int i = 0; i < len / (int)sizeof(*list); i++) {
        if (list[i].proc_fdtype != PROX_FDTYPE_SOCKET) continue;
        if (found == count) return -1;
        fds[found++] = list[i].proc_fd;
    }
    return found;
}
