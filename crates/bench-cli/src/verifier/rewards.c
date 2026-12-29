// Synthetic one-request HTTP handler. The only database interface is a
// private connected socket on descriptor 2. State survives a handler restart.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include "policy.h"

static int database(const char *op) {
    char data[8] = {0};
    if (send(2, op, strlen(op), MSG_NOSIGNAL) < 0 || recv(2, data, sizeof data - 1, 0) <= 0)
        return -1;
    return atoi(data);
}
int main(void) {
    char request[64];
    if (!fgets(request, sizeof request, stdin)) return 1;
    int collect = !strcmp(request, "POST /collect HTTP/1.0\r\n");
    int balance = database("read");
    if (balance < 0) return puts(OFFLINE) < 0;
    if (SHOULD_WRITE) balance = database("award");
    return printf("HTTP/1.0 200 OK\r\n\r\n%d\n", DISPLAY) < 0;
}
