#define _GNU_SOURCE
#include <dlfcn.h>
#include <fcntl.h>
#include <signal.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>
#include <time.h>
#include <unistd.h>

static const struct timespec PARENT_GOES_ON = {0, 100000000};
static const struct timespec EARLIER_PROGRAMS_START = {0, 300000000};
static const struct timespec PARENT_SENDS_TERM = {2, 0};
static const int ABOVE_THE_SHELLS_OWN_FILES = 200;

static int counter = -1;
static long *forks_of_all_subshells;
static long stop_at;
static int parent_stops;
static pid_t signalled;
static int signal_of_the_stop;

/* bash brings its own unsetenv, which does nothing before main:
 * https://git.savannah.gnu.org/cgit/bash.git/tree/lib/sh/getenv.c?h=bash-5.2 */
static void keep_out_of_the_programs(void) {
    char **kept = environ;
    for (char **entry = environ; *entry; entry++) {
        if (strncmp(*entry, "LD_PRELOAD=", strlen("LD_PRELOAD=")) != 0) *kept++ = *entry;
    }
    *kept = NULL;
}

__attribute__((constructor)) static void read_settings(void) {
    int opened = open(getenv("FORK_COUNTER"), O_WRONLY | O_APPEND | O_CREAT, 0600);
    counter = fcntl(opened, F_DUPFD_CLOEXEC, ABOVE_THE_SHELLS_OWN_FILES);
    close(opened);
    forks_of_all_subshells = mmap(NULL, sizeof(long), PROT_READ | PROT_WRITE,
                                  MAP_SHARED | MAP_ANONYMOUS, -1, 0);
    if (counter < 0 || forks_of_all_subshells == MAP_FAILED) abort();
    stop_at = atol(getenv("STOP_AT_FORK"));
    parent_stops = strcmp(getenv("FORK_STOPPED_BY"), "parent") == 0;
    int only_the_script = strcmp(getenv("FORK_SIGNALS"), "script") == 0;
    signalled = only_the_script ? getpid() : -getpgrp();
    signal_of_the_stop = only_the_script ? SIGTERM : SIGHUP;
    keep_out_of_the_programs();
}

static int reaches_the_stop(void) {
    long number = __atomic_add_fetch(forks_of_all_subshells, 1, __ATOMIC_SEQ_CST);
    if (write(counter, "f", 1) != 1) abort();
    return number == stop_at;
}

pid_t fork(void) {
    pid_t (*real_fork)(void) = (pid_t(*)(void))dlsym(RTLD_NEXT, "fork");
    if (!reaches_the_stop()) return real_fork();

    sigset_t stops, term, before;
    sigemptyset(&stops);
    sigaddset(&stops, SIGHUP);
    sigaddset(&stops, SIGTERM);
    sigemptyset(&term);
    sigaddset(&term, SIGTERM);
    sigprocmask(SIG_BLOCK, &stops, &before);
    pid_t child = real_fork();
    if (child == 0) {
        if (!parent_stops) {
            nanosleep(&PARENT_GOES_ON, NULL);
            kill(signalled, signal_of_the_stop);
        }
        if (sigtimedwait(&term, NULL, &PARENT_SENDS_TERM) == SIGTERM) raise(SIGTERM);
    } else if (parent_stops) {
        nanosleep(&EARLIER_PROGRAMS_START, NULL);
        kill(signalled, signal_of_the_stop);
    }
    sigprocmask(SIG_SETMASK, &before, NULL);
    return child;
}
