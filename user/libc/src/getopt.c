/* getopt.c - command line options ("-w 800", "--width=800") the POSIX/GNU way */
#include <getopt.h>
#include <stdio.h>
#include <string.h>

char *optarg;
int optind = 1, opterr = 1, optopt;
static int nextchar; /* position inside a group like -abc */

int getopt_long(int argc, char *const argv[], const char *opts, const struct option *longopts, int *index) {
    optarg = 0;
    if (optind >= argc || !argv[optind]) return -1;
    const char *arg = argv[optind];
    if (!nextchar) {
        if (arg[0] != '-' || !arg[1]) return -1;        /* first non-option: stop */
        if (!strcmp(arg, "--")) { optind++; return -1; }
        if (arg[1] == '-' && longopts) {
            const char *name = arg + 2, *eq = strchr(name, '=');
            size_t len = eq ? (size_t)(eq - name) : strlen(name);
            for (int i = 0; longopts[i].name; i++) {
                if (strlen(longopts[i].name) != len || strncmp(longopts[i].name, name, len)) continue;
                optind++;
                if (longopts[i].has_arg != no_argument) {
                    if (eq) optarg = (char *)eq + 1;
                    else if (longopts[i].has_arg == required_argument && optind < argc) optarg = argv[optind++];
                    else if (longopts[i].has_arg == required_argument) return '?';
                }
                if (index) *index = i;
                if (longopts[i].flag) { *longopts[i].flag = longopts[i].val; return 0; }
                return longopts[i].val;
            }
            optind++;
            return '?';
        }
        nextchar = 1;
    }
    char c = arg[nextchar++];
    const char *spec = strchr(opts, c);
    if (!spec || c == ':') {
        optopt = c;
        if (!arg[nextchar]) { nextchar = 0; optind++; }
        return '?';
    }
    if (spec[1] == ':') {
        if (arg[nextchar]) optarg = (char *)arg + nextchar;
        else if (optind + 1 < argc) optarg = argv[++optind];
        else { nextchar = 0; optind++; optopt = c; return opts[0] == ':' ? ':' : '?'; }
        nextchar = 0;
        optind++;
    } else if (!arg[nextchar]) {
        nextchar = 0;
        optind++;
    }
    return c;
}

int getopt(int argc, char *const argv[], const char *opts) { return getopt_long(argc, argv, opts, 0, 0); }
