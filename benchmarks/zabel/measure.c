// Exclude the benchmark driver and its Python heap from Linux maxrss.
#define _GNU_SOURCE
#include <errno.h>
#include <stdio.h>
#include <stdlib.h>
#include <sys/resource.h>
#include <sys/wait.h>
#include <time.h>
#include <unistd.h>
static double seconds(struct timeval t) { return t.tv_sec+t.tv_usec/1e6; }
int main(int argc, char **argv) {
    if (argc < 3) return 2;
    struct timespec begin,end;
    struct rusage r;
    int status;
    if (clock_gettime(CLOCK_MONOTONIC,&begin)) return 3;
    pid_t p=fork();
    if (p<0) return 4;
    if (!p) {execvp(argv[2],argv+2); perror(argv[2]); _exit(127);}
    while (wait4(p,&status,0,&r)<0) if (errno!=EINTR) return 5;
    if (clock_gettime(CLOCK_MONOTONIC,&end)) return 6;
    if (!WIFEXITED(status)) return 7;
    FILE *f=fopen(argv[1],"w");
    if (!f) return 8;
    fprintf(f,"%.9f %.6f %ld\n",end.tv_sec-begin.tv_sec+(end.tv_nsec-begin.tv_nsec)/1e9,
        seconds(r.ru_utime)+seconds(r.ru_stime),r.ru_maxrss);
    if (fclose(f)) return 9;
    return WEXITSTATUS(status);
}
